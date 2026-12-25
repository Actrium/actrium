//! Trusted Host support for the Realm's HTTPS Verifier.
use crate::{ActrRef, actr_ref::ActrRefShared, issuer_client::ActrKeySigner};
use actr_protocol::{IdentityClaims, prost::Message, verifier::*};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

mod facts;
mod rpc_gate;
#[cfg(all(
    feature = "external-oci",
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(crate) use rpc_gate::measured_inbound;
pub(crate) use rpc_gate::{
    InboundPermit, LiveChannelResolver, OutboundPermit, RpcAuthContext, RpcAuthority, dispatch,
};
mod possession;
mod view;
pub use facts::{
    CATALOG_FILE, keel_host_manifest, keel_windows_host_manifest, oci_catalog, oci_host_manifest,
    wasm_catalog, wasm_host_manifest,
};
pub(crate) use facts::{Snapshot, keel_components};
pub use possession::ComputeProof;
pub use view::{ActrAssuranceDetail, AssuranceReview};

const UNAVAILABLE: &str = "VERIFIER_UNAVAILABLE";
const TRANSPORT_INTERRUPTED: &str = "TRANSPORT_INTERRUPTED";
const INVALID: &str = "ASSURANCE_INVALID";
const CHANGED: &str = "STATE_CHANGED";
const NOT_CONFIGURED: &str = "VERIFIER_NOT_CONFIGURED";
const TRUST_INVALID: &str = "VERIFIER_TRUST_INVALID";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug)]
pub struct VerifierError(&'static str);

impl std::fmt::Display for VerifierError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for VerifierError {}

impl VerifierError {
    pub fn code(&self) -> &'static str {
        if self.is_transport_interrupted() {
            UNAVAILABLE
        } else {
            self.0
        }
    }

    fn is_transport_interrupted(&self) -> bool {
        self.0 == TRANSPORT_INTERRUPTED
    }
}

pub(crate) struct Client {
    binding: VerifierBinding,
    http: reqwest::Client,
    latest_proof_expiry: AtomicU64,
    last_report: Mutex<Option<(String, u64, u64)>>,
    high_water: Mutex<BTreeMap<String, (u64, u64, bytes::Bytes)>>,
}

fn request_error(error: reqwest::Error) -> VerifierError {
    classify_transport_error(&error)
}

fn classify_transport_error(error: &(dyn std::error::Error + 'static)) -> VerifierError {
    let mut causes = vec![error];
    let mut visited = Vec::new();
    let mut interrupted = false;
    while let Some(current) = causes.pop() {
        let address = current as *const dyn std::error::Error as *const ();
        if visited.contains(&address) {
            continue;
        }
        // An unusually deep or cyclic chain is not an affirmative diagnosis
        // of an interrupted transport.
        if visited.len() >= 64 {
            return VerifierError(UNAVAILABLE);
        }
        visited.push(address);
        if current.downcast_ref::<rustls::Error>().is_some() {
            return VerifierError(TRUST_INVALID);
        }
        if let Some(error) = current.downcast_ref::<std::io::Error>() {
            use std::io::ErrorKind;
            interrupted |= matches!(
                error.kind(),
                ErrorKind::ConnectionRefused
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::NetworkUnreachable
                    | ErrorKind::HostUnreachable
                    | ErrorKind::BrokenPipe
            );
            // `io::Error::source` may skip the wrapped error itself. Inspect
            // the inner value as well before classifying its I/O kind.
            if let Some(inner) = error.get_ref() {
                causes.push(inner);
            }
        }
        if let Some(cause) = current.source() {
            causes.push(cause);
        }
    }
    if interrupted {
        VerifierError(TRANSPORT_INTERRUPTED)
    } else {
        VerifierError(UNAVAILABLE)
    }
}

fn validate_response_headers(
    path: &str,
    status: reqwest::StatusCode,
    content: Option<&str>,
) -> Result<(), VerifierError> {
    if status.is_redirection() {
        return Err(VerifierError(TRUST_INVALID));
    }
    // A received denial must terminate an active RPC immediately, even if the
    // peer withholds its body. Other endpoints keep their detailed wire codes.
    if path == rpc::PATH && status != reqwest::StatusCode::OK {
        return Err(VerifierError(INVALID));
    }
    if status == reqwest::StatusCode::OK && content != Some(CONTENT_TYPE) {
        return Err(VerifierError(INVALID));
    }
    Ok(())
}

struct Identity {
    id: String,
    credential: Vec<u8>,
    claims: IdentityClaims,
    generation: u64,
}

async fn identity_with(
    session_state: Option<&crate::lifecycle::session_state::SessionState>,
    actr_signer: &crate::issuer_client::FileActrKeySigner,
) -> Result<Identity, VerifierError> {
    let session = session_state.ok_or(VerifierError(UNAVAILABLE))?;
    if session.phase().await != crate::lifecycle::SessionPhase::Active {
        return Err(VerifierError(CHANGED));
    }
    let snapshot = session.snapshot().await;
    let claims = IdentityClaims::decode(snapshot.credential.claims.clone())
        .map_err(|_| VerifierError(UNAVAILABLE))?;
    let id = snapshot.actr_id.to_string_repr();
    if session.phase().await != crate::lifecycle::SessionPhase::Active {
        return Err(VerifierError(CHANGED));
    }
    if id != claims.actr_id || claims.actr_public_key.as_deref() != Some(&actr_signer.public_key())
    {
        return Err(VerifierError(TRUST_INVALID));
    }
    Ok(Identity {
        id,
        generation: snapshot.generation,
        credential: snapshot.credential.encode_to_vec(),
        claims,
    })
}

async fn identity(shared: &ActrRefShared) -> Result<Identity, VerifierError> {
    identity_with(shared.session_state.as_ref(), shared.actr_signer.as_ref()).await
}

fn next_proof_expiry(
    latest_proof_expiry: &AtomicU64,
    now: u64,
    credential_expiry: u64,
) -> Result<u64, VerifierError> {
    let last = credential_expiry.min(now.saturating_add(MAX_PROOF_TTL_MS));
    let mut previous = latest_proof_expiry.load(Ordering::Relaxed);
    loop {
        let Some(next) = previous.checked_add(1) else {
            return Err(VerifierError("UNAUTHENTICATED"));
        };
        let expiry = now.saturating_add(30_000).min(last).max(next);
        if !(now < expiry && expiry <= last) {
            return Err(VerifierError("UNAUTHENTICATED"));
        }
        match latest_proof_expiry.compare_exchange_weak(
            previous,
            expiry,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return Ok(expiry),
            Err(actual) => previous = actual,
        }
    }
}

fn report_expiry(assurance_expiry: u64, credential_expiry: u64, now: u64) -> Option<u64> {
    let deadline = assurance_expiry.min(credential_expiry.saturating_mul(1000));
    (deadline > now).then_some(deadline)
}

impl Client {
    pub(crate) fn new(binding: VerifierBinding) -> Result<Self, VerifierError> {
        binding
            .config
            .validate()
            .map_err(|_| VerifierError(TRUST_INVALID))?;
        if binding.profile_sequence == 0 {
            return Err(VerifierError(TRUST_INVALID));
        }
        crate::timer::register_external(
            crate::timer::ids::EXTERNAL_VERIFIER_HTTP_REQUEST,
            REQUEST_TIMEOUT,
        );
        let http = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|_| VerifierError(UNAVAILABLE))?;
        Ok(Self {
            binding,
            http,
            latest_proof_expiry: AtomicU64::new(0),
            last_report: Mutex::new(None),
            high_water: Mutex::default(),
        })
    }

    pub(crate) fn requires_rpc_authorization(&self) -> bool {
        self.binding.requires_rpc_authorization()
    }

    fn policy(&self) -> Result<bytes::Bytes, VerifierError> {
        Ok(self
            .binding
            .config
            .policy_bytes()
            .map_err(|_| VerifierError(TRUST_INVALID))?
            .to_vec()
            .into())
    }

    fn proof_expiry(&self, now: u64, credential_expiry: u64) -> Result<u64, VerifierError> {
        next_proof_expiry(&self.latest_proof_expiry, now, credential_expiry)
    }

    async fn send_with<M: Message + Default>(
        &self,
        session_state: Option<&crate::lifecycle::session_state::SessionState>,
        actr_signer: &crate::issuer_client::FileActrKeySigner,
        identity_before: &Identity,
        path: &'static str,
        payload: impl Message,
    ) -> Result<M, VerifierError> {
        let url = self.binding.config.endpoint(path);
        let endpoint = reqwest::Url::parse(&url).map_err(|_| VerifierError(TRUST_INVALID))?;
        if endpoint.as_str() != url {
            return Err(VerifierError(TRUST_INVALID));
        }
        let payload = payload.encode_to_vec();
        let expiry = self.proof_expiry(
            now_ms(),
            identity_before.claims.expires_at.saturating_mul(1000),
        )?;
        let signature = actr_signer
            .sign_payload(&proof_input(
                &url,
                &identity_before.credential,
                &payload,
                expiry,
            ))
            .map_err(|_| VerifierError(UNAVAILABLE))?;
        let body = VerifierHttpsRequest {
            actr_credential: identity_before.credential.clone().into(),
            payload: payload.into(),
            expires_at_ms: expiry,
            signature: signature.to_vec().into(),
        };
        let mut response = self
            .http
            .post(endpoint)
            .header(reqwest::header::CONTENT_TYPE, CONTENT_TYPE)
            .body(body.encode_to_vec())
            .send()
            .await
            .map_err(request_error)?;
        let status = response.status();
        let content = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok());
        validate_response_headers(path, status, content)?;
        let mut raw = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| VerifierError(UNAVAILABLE))?
        {
            if raw.len() + chunk.len() > MAX_BODY_BYTES {
                return Err(VerifierError(INVALID));
            }
            raw.extend_from_slice(&chunk);
        }
        if status != 200 {
            let code = serde_json::from_slice::<serde_json::Value>(&raw).ok();
            return Err(VerifierError(view::wire_code(
                code.as_ref().and_then(|v| v["code"].as_str()),
            )));
        }
        let after = identity_with(session_state, actr_signer).await?;
        if identity_before.id != after.id
            || identity_before.generation != after.generation
            || identity_before.credential != after.credential
        {
            return Err(VerifierError(CHANGED));
        }
        M::decode(raw.as_slice()).map_err(|_| VerifierError(INVALID))
    }

    async fn send<M: Message + Default>(
        &self,
        shared: &ActrRefShared,
        identity_before: &Identity,
        path: &'static str,
        payload: impl Message,
    ) -> Result<M, VerifierError> {
        self.send_with(
            shared.session_state.as_ref(),
            shared.actr_signer.as_ref(),
            identity_before,
            path,
            payload,
        )
        .await
    }

    async fn report(
        &self,
        shared: &ActrRefShared,
        facts: &Snapshot,
        directory: &Path,
    ) -> Result<u64, VerifierError> {
        let identity = identity(shared).await?;
        let facts_copy = facts.clone();
        let dir = directory.to_owned();
        let id = identity.id.clone();
        let principal = principal_id(&identity.claims.realm, &identity.claims.member);
        let state =
            tokio::task::spawn_blocking(move || persisted_state(&dir, id, principal, &facts_copy))
                .await
                .map_err(|_| VerifierError(UNAVAILABLE))?
                .map_err(|error| {
                    tracing::warn!(%error, "Cannot restore the Actr evidence revision");
                    VerifierError(CHANGED)
                })?;
        let response: SubmitActrStateEvidenceResponse = self
            .send(
                shared,
                &identity,
                STATE_PATH,
                SubmitActrStateEvidenceRequest {
                    state: Some(state.clone()),
                    policy_digest: self.policy()?,
                    layout_version: LAYOUT_VERSION,
                    workload: Some(facts.workload.clone()),
                    capabilities: Some(facts.capabilities.clone()),
                    host: Some(facts.host.clone()),
                },
            )
            .await?;
        let assurance = response.assurance.ok_or(VerifierError(INVALID))?;
        let now = now_ms();
        let claims = verify_actr_assurance(&self.binding.config, &assurance, &identity.id, now)
            .map_err(|_| VerifierError(INVALID))?;
        if claims.subject.as_ref() != Some(&state) {
            return Err(VerifierError(CHANGED));
        }
        let deadline = report_expiry(claims.not_after_ms, identity.claims.expires_at, now)
            .ok_or(VerifierError("UNAUTHENTICATED"))?;
        let mut last = self
            .last_report
            .lock()
            .map_err(|_| VerifierError(UNAVAILABLE))?;
        // Runtime admission requires a nondecreasing report deadline. Keep an
        // already verified live report until a newer report can advance it.
        if last.as_ref().is_some_and(|(id, previous, generation)| {
            id == &identity.id
                && *generation == identity.generation
                && *previous > deadline
                && *previous > now
        }) {
            return Ok(1_000);
        }
        *last = Some((identity.id, deadline, identity.generation));
        let remaining = deadline - now;
        let renew = (claims.not_after_ms - claims.issued_at_ms)
            .div_ceil(3)
            .min(60_000);
        Ok(remaining.saturating_sub(renew).max(100))
    }

    #[cfg(all(feature = "external-oci", target_os = "linux", target_arch = "x86_64"))]
    pub(crate) fn report_state(
        &self,
        actor: &str,
        generation: u64,
    ) -> crate::actr_ref::VerifierState {
        let Ok(report) = self.last_report.lock() else {
            return crate::actr_ref::VerifierState::Invalid;
        };
        let Some((id, expires, issued_generation)) = report.as_ref() else {
            return crate::actr_ref::VerifierState::Transient;
        };
        let now = now_ms();
        if id != actor || now >= *expires || generation < *issued_generation {
            return crate::actr_ref::VerifierState::Invalid;
        }
        if generation > *issued_generation {
            return crate::actr_ref::VerifierState::Transient;
        }
        crate::actr_ref::VerifierState::Active(*expires)
    }

    #[cfg(all(feature = "external-oci", target_os = "linux", target_arch = "x86_64"))]
    pub(crate) fn report_deadline(&self, actor: &str, generation: u64) -> Option<u64> {
        match self.report_state(actor, generation) {
            crate::actr_ref::VerifierState::Active(expires) => Some(expires),
            crate::actr_ref::VerifierState::Transient | crate::actr_ref::VerifierState::Invalid => {
                None
            }
        }
    }

    fn check_current(&self, state: &ActrStateRef, issued: u64) -> Result<(), VerifierError> {
        let mut high_water = self
            .high_water
            .lock()
            .map_err(|_| VerifierError(UNAVAILABLE))?;
        if let Some((last_revision, last_issued, last_digest)) = high_water.get(&state.actr_id)
            && (state.revision < *last_revision
                || (state.revision == *last_revision
                    && (issued < *last_issued || state.actr_state_digest != *last_digest)))
        {
            return Err(VerifierError(CHANGED));
        }
        high_water.insert(
            state.actr_id.clone(),
            (state.revision, issued, state.actr_state_digest.clone()),
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Revision {
    principal: String,
    revision: u64,
    facts: [[u8; 32]; 4],
}

fn persisted_state(
    directory: &Path,
    id: String,
    principal: String,
    facts: &Snapshot,
) -> anyhow::Result<ActrStateRef> {
    let fingerprints = facts_fingerprints(&facts.workload, &facts.capabilities, &facts.host)
        .map_err(anyhow::Error::msg)?;
    fs::create_dir_all(directory)?;
    let stem = hex::encode(hash_bytes(id.as_bytes()));
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(format!("{stem}.lock")))?;
    lock.lock()?;
    let path = directory.join(format!("{stem}.json"));
    let previous: Option<Revision> = match fs::read(&path) {
        Ok(bytes) => Some(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let revision = match &previous {
        Some(previous) if previous.principal != principal || previous.revision == 0 => {
            anyhow::bail!("retained revision belongs to a different Actr principal");
        }
        Some(previous) if previous.facts == fingerprints => previous.revision,
        Some(previous) => previous
            .revision
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("Actr revision exhausted"))?,
        None => 1,
    };
    if previous
        .as_ref()
        .is_none_or(|previous| previous.revision != revision)
    {
        let mut staged = tempfile::NamedTempFile::new_in(directory)?;
        staged.write_all(&serde_json::to_vec(&Revision {
            principal: principal.clone(),
            revision,
            facts: fingerprints,
        })?)?;
        staged.as_file().sync_all()?;
        staged.persist(&path)?;
        #[cfg(unix)]
        fs::File::open(directory)?.sync_all()?;
    }
    let mut state = ActrStateRef {
        actr_id: id,
        principal_id: principal,
        revision,
        ..Default::default()
    };
    state.actr_state_digest = state_digest(
        LAYOUT_VERSION,
        &state,
        &facts.workload,
        &facts.capabilities,
        &facts.host,
    )
    .map_err(anyhow::Error::msg)?
    .to_vec()
    .into();
    Ok(state)
}

pub(crate) fn start(
    reference: &ActrRef,
    binding: VerifierBinding,
    facts: Option<Snapshot>,
    storage: PathBuf,
) {
    let client = match reference.shared.verifier.get().cloned() {
        Some(client) => client,
        None => {
            let client = match Client::new(binding) {
                Ok(client) => Arc::new(client),
                Err(error) => {
                    tracing::warn!(%error, "Could not configure the Realm Verifier");
                    return;
                }
            };
            if reference.shared.verifier.set(client.clone()).is_err() {
                match reference.shared.verifier.get().cloned() {
                    Some(existing) => existing,
                    None => return,
                }
            } else {
                client
            }
        }
    };
    let Some(facts) = facts else { return };
    let shared = Arc::downgrade(&reference.shared);
    let stop: CancellationToken = reference.shared.shutdown_token.clone();
    let directory = storage.join("verifier-revisions");
    let session = reference.shared.session_state.clone();
    tokio::spawn(async move {
        let mut readiness = session
            .as_ref()
            .map(|session| session.subscribe_readiness());
        let mut credentials = session
            .as_ref()
            .map(|session| session.subscribe_credentials());
        loop {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            let (timer, delay) = tokio::select! {
                _ = stop.cancelled() => return,
                report = client.report(&shared, &facts, &directory) => match report {
                    Ok(renew_after_ms) => (crate::timer::ids::VERIFIER_EVIDENCE_RENEWAL, renew_after_ms),
                    Err(error) => {
                        tracing::debug!(code = error.code(), "Verifier evidence has not been signed");
                        (crate::timer::ids::VERIFIER_EVIDENCE_RETRY, 2_000)
                    }
                }
            };
            drop(shared);
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = crate::timer::sleep(timer, Duration::from_millis(delay)) => {}
                changed = async {
                    match &mut readiness {
                        Some(readiness) => readiness.changed().await,
                        None => std::future::pending().await,
                    }
                } => if changed.is_err() { return },
                changed = async {
                    match &mut credentials {
                        Some(credentials) => credentials.changed().await,
                        None => std::future::pending().await,
                    }
                } => if changed.is_err() { return },
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifier_report_never_outlives_its_signed_identity() {
        assert_eq!(report_expiry(50_000, 30, 20_000), Some(30_000));
        assert_eq!(report_expiry(25_000, 30, 20_000), Some(25_000));
        assert_eq!(report_expiry(50_000, 20, 20_000), None);
    }

    #[test]
    fn verifier_retries_only_classified_transport_interruptions() {
        use std::io::{Error, ErrorKind};
        let fault = classify_transport_error(&Error::from(ErrorKind::ConnectionReset));
        assert!(fault.is_transport_interrupted());
        assert_eq!(fault.code(), UNAVAILABLE);
        assert_eq!(fault.to_string(), UNAVAILABLE);
        let tls = Error::other(rustls::Error::General("handshake refused".into()));
        let fault = classify_transport_error(&tls);
        assert!(!fault.is_transport_interrupted());
        assert_eq!(fault.code(), TRUST_INVALID);
        let reset_with_tls = Error::new(
            ErrorKind::ConnectionReset,
            rustls::Error::General("handshake refused".into()),
        );
        let fault = classify_transport_error(&reset_with_tls);
        assert!(!fault.is_transport_interrupted());
        assert_eq!(fault.code(), TRUST_INVALID);
        assert!(
            !classify_transport_error(&Error::from(ErrorKind::TimedOut)).is_transport_interrupted()
        );
        assert!(!VerifierError(UNAVAILABLE).is_transport_interrupted());
    }

    #[test]
    fn rpc_rejection_is_decided_from_headers_without_waiting_for_a_body() {
        use reqwest::StatusCode;
        for status in [
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::INTERNAL_SERVER_ERROR,
        ] {
            let error = validate_response_headers(rpc::PATH, status, None).unwrap_err();
            assert!(!error.is_transport_interrupted());
            assert_eq!(error.code(), INVALID);
            assert!(validate_response_headers(STATE_PATH, status, None).is_ok());
        }
        assert!(validate_response_headers(rpc::PATH, StatusCode::OK, Some(CONTENT_TYPE)).is_ok());
        assert!(validate_response_headers(rpc::PATH, StatusCode::OK, None).is_err());
        assert_eq!(
            validate_response_headers(rpc::PATH, StatusCode::FOUND, None)
                .unwrap_err()
                .code(),
            TRUST_INVALID
        );
    }

    #[test]
    fn restoring_the_same_actr_reuses_its_revision_and_changes_increment_it() {
        let directory = tempfile::tempdir().unwrap();
        let mut facts = Snapshot {
            workload: WorkloadFacts {
                profile: WASM_PROFILE.into(),
                artifact_digest: vec![5; 32].into(),
                ..Default::default()
            },
            capabilities: CapabilityFacts::default(),
            host: HostFacts {
                isolation_profile: "wasm".into(),
                ..Default::default()
            },
        };
        let id = "1.precheck@example.test";
        let principal = principal_id("precheck@example.test", "member");
        let snapshot = |facts: &Snapshot| {
            persisted_state(directory.path(), id.into(), principal.clone(), facts).unwrap()
        };
        let first = snapshot(&facts);
        assert_eq!(first.revision, 1);
        assert_eq!(snapshot(&facts), first);
        facts
            .capabilities
            .requested_capabilities
            .push(RequestedCapability {
                capability_id: "net.https".into(),
                optional_request: false,
            });
        let next = snapshot(&facts);
        assert_eq!(next.revision, 2);
        assert_ne!(next.actr_state_digest, first.actr_state_digest);
        assert_eq!(snapshot(&facts), next);
        facts.workload.artifact_digest = vec![10; 32].into();
        assert_eq!(snapshot(&facts).revision, 3);
        assert!(persisted_state(directory.path(), id.into(), "ab".repeat(32), &facts).is_err());
        let another = persisted_state(
            directory.path(),
            "2.precheck@example.test".into(),
            principal,
            &facts,
        )
        .unwrap();
        assert_eq!(another.revision, 1);
    }

    #[test]
    fn wasm_catalog_and_snapshots_include_effective_implicit_capabilities() {
        let catalog = wasm_catalog();
        for name in [
            actr_pack::egress::HTTP_CAPABILITY,
            WASM_DATA_STREAM_CAPABILITY,
            WASM_LEGACY_RPC_CAPABILITY,
            WASM_GUEST_LOG_CAPABILITY,
        ] {
            assert_eq!(
                catalog.capabilities.get(name),
                Some(&cfg!(feature = "wasm-engine")),
                "missing implicit WASM capability {name} in wasm_catalog()"
            );
        }

        let mut manifest = actr_pack::ActrPackageManifest::from_toml(include_str!(
            "../../../actr-pack/tests/fixtures/registration-v2.toml"
        ))
        .unwrap();
        manifest.host.required_capabilities = vec!["actr.receive".into()];

        let scoped = Snapshot::package(&manifest, [1; 32], None, true);
        let scoped_caps: Vec<(&str, bool)> = scoped
            .capabilities
            .requested_capabilities
            .iter()
            .map(|c| (c.capability_id.as_str(), c.optional_request))
            .collect();
        assert_eq!(
            scoped_caps,
            vec![
                ("actr.receive", false),
                (WASM_DATA_STREAM_CAPABILITY, false),
            ]
        );

        let unscoped = Snapshot::package(&manifest, [1; 32], None, false);
        let unscoped_caps: Vec<(&str, bool)> = unscoped
            .capabilities
            .requested_capabilities
            .iter()
            .map(|c| (c.capability_id.as_str(), c.optional_request))
            .collect();
        assert_eq!(
            unscoped_caps,
            vec![
                ("actr.receive", false),
                (WASM_DATA_STREAM_CAPABILITY, false),
                (WASM_GUEST_LOG_CAPABILITY, false),
                (WASM_LEGACY_RPC_CAPABILITY, false),
            ]
        );

        let mut keel_manifest = manifest;
        keel_manifest.workload.profile = KEEL_PROFILE.into();
        keel_manifest.host.required_capabilities = vec!["service.call".into()];
        let keel = Snapshot::package(&keel_manifest, [2; 32], Some(vec![]), false);
        let keel_caps: Vec<&str> = keel
            .capabilities
            .requested_capabilities
            .iter()
            .map(|c| c.capability_id.as_str())
            .collect();
        assert_eq!(keel_caps, vec!["service.call"]);
    }

    #[test]
    fn proof_expiry_advances_monotonically_within_ttl_and_rejects_exhausted_bounds() {
        let latest = AtomicU64::new(0);
        let now = 1_000_000;
        let cred_expiry = now + MAX_PROOF_TTL_MS + 10_000;

        let first = next_proof_expiry(&latest, now, cred_expiry).unwrap();
        let second = next_proof_expiry(&latest, now, cred_expiry).unwrap();
        assert_eq!(first, now + 30_000);
        assert_eq!(second, first + 1);

        // Credential expiry tighter than MAX_PROOF_TTL_MS caps the proof expiry.
        let tight = AtomicU64::new(0);
        let capped = next_proof_expiry(&tight, now, now + 5_000).unwrap();
        assert_eq!(capped, now + 5_000);
        assert_eq!(
            next_proof_expiry(&tight, now, now + 5_000)
                .unwrap_err()
                .code(),
            "UNAUTHENTICATED"
        );

        // Expired credentials or saturated atomics are rejected cleanly.
        assert_eq!(
            next_proof_expiry(&AtomicU64::new(0), now, now)
                .unwrap_err()
                .code(),
            "UNAUTHENTICATED"
        );
        assert_eq!(
            next_proof_expiry(&AtomicU64::new(u64::MAX), now, cred_expiry)
                .unwrap_err()
                .code(),
            "UNAUTHENTICATED"
        );
    }

    #[cfg(all(feature = "external-oci", target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn report_state_classifies_pending_active_rebound_and_invalid_states() {
        use crate::actr_ref::VerifierState;

        let key = ed25519_dalek::SigningKey::from_bytes(&[17; 32]).verifying_key();
        let binding = VerifierBinding {
            config: RealmVerifier {
                url: "https://example.test/verifier".into(),
                public_key: hex::encode(key.as_bytes()),
                policy_digest: hex::encode([3; 32]),
            },
            profile_sequence: 1,
            allow_unbound_streams: false,
        };
        let client = Client::new(binding).unwrap();
        let actor = "1.service@example.test";
        let now = now_ms();

        // No report yet -> Transient.
        assert_eq!(client.report_state(actor, 1), VerifierState::Transient);

        // Fresh report matching actor and generation -> Active(expires).
        let expires = now + 60_000;
        *client.last_report.lock().unwrap() = Some((actor.to_owned(), expires, 2));
        assert_eq!(
            client.report_state(actor, 2),
            VerifierState::Active(expires)
        );

        // Advanced generation while previous report is still unexpired -> Transient.
        assert_eq!(client.report_state(actor, 3), VerifierState::Transient);

        // Regressed generation or mismatched actor -> Invalid.
        assert_eq!(client.report_state(actor, 1), VerifierState::Invalid);
        assert_eq!(
            client.report_state("2.other@example.test", 2),
            VerifierState::Invalid
        );

        // Expired report -> Invalid (even if generation advanced).
        *client.last_report.lock().unwrap() = Some((actor.to_owned(), now, 2));
        assert_eq!(client.report_state(actor, 2), VerifierState::Invalid);
        assert_eq!(client.report_state(actor, 3), VerifierState::Invalid);
    }
}
