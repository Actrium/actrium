//! Operator-approved, pool-local OCI releases. No filesystem locator or
//! download instruction is accepted in a release. The signed Profile URL
//! participates in the identity check only.
use crate::{Artifact, Deployment, Package, Resources, artifact::validate_digest};
use actr_pack::{
    ActrPackageManifest, MAX_ARCHIVE_BYTES, MAX_REGISTRATION_MANIFEST_BYTES, PackError,
    compute_key_id,
    egress::{ACTR_CALL_CAPABILITY, PRIVACY_CONTRACT_PATH},
    oci::{ACTR_RECEIVE, CONTAINER_PROFILE, DATA_READ_ONLY, GPU_CUDA, OCI_GUEST_LOG_CAPABILITY},
};
use actr_protocol::{
    ActrType, KeyStatus, RealmSigningKeys,
    app_profile::{
        APP_PROFILE_SCHEMA, AppPackageSelection, AppProfile, AppStatus, MAX_APP_PROFILE_BYTES,
        MembershipMode, jcs,
    },
    signed_json,
    uri::{ActrUri, is_realm_id, parse_realm_name},
    verifier::{
        canonical_actr_id, compute::execution::Deployment as ComputeDeployment, hash_bytes,
    },
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::json;
use std::collections::BTreeMap;
use uuid::Uuid;

const DOMAIN: &str = "actrium/asp-local-release/5";
#[cfg(test)]
const MODEL_INDEX: &str = "resources/model-files.sha256";

// Ordinary ASP structures tolerate extensions. A signed placement must
// bind the exact fields understood by both issuer and relying party.
fn strict<'de, D: Deserializer<'de>, T: DeserializeOwned + Serialize>(d: D) -> Result<T, D::Error> {
    use serde::de::Error;
    let value = signed_json::deserialize(d)?;
    let parsed: T = serde_json::from_value(value.clone()).map_err(D::Error::custom)?;
    if serde_json::to_value(&parsed).map_err(D::Error::custom)? != value {
        return Err(D::Error::custom("unexpected local release fields"));
    }
    Ok(parsed)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub audience: String,
    pub pool_id: Uuid,
    pub service_id: Uuid,
    /// The exact non-Front reference selected by the deployment's signed Profile.
    pub package_ref: String,
    pub issued_ms: u64,
    pub generation: u64,
    pub policy: String,
    pub public_only: bool,
    /// Operator authorization to capture stdout/stderr when the signed Guest requests it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guest_log: bool,
    #[serde(deserialize_with = "strict")]
    pub package: Package,
    pub size: u64,
    #[serde(deserialize_with = "strict")]
    pub resources: Resources,
    pub manifest_sha256: String,
    pub oci_sha256: String,
    pub rpc_sha256: String,
    pub model_sha256: String,
    pub hardware_profile_sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedRelease {
    pub release: Release,
    pub signature: String,
}

/// Borrow the authenticated selection so it cannot be edited between checks.
pub struct VerifiedRelease<'a> {
    release: &'a Release,
    operator: VerifyingKey,
}

/// A Profile bound to an operator-signed deployment, but not yet authenticated
/// by the Realm. It must not be used to grant workload or session access.
pub struct CommittedProfile<'a> {
    release: &'a Release,
    profile: AppProfile,
    raw: Vec<u8>,
    deployment: ComputeDeployment,
}

/// A committed Profile additionally verified with trusted Realm signing keys.
pub struct VerifiedProfile<'a>(CommittedProfile<'a>);

fn digest(value: &str) -> Result<()> {
    validate_digest(value)?;
    ensure!(value.bytes().any(|v| v != b'0'), "missing release digest");
    Ok(())
}

fn publisher(artifact: &Artifact) -> Result<VerifyingKey> {
    digest(&artifact.sha256)?;
    let ty = ActrType::from_string_repr(&artifact.actor_type)?;
    ty.validate()?;
    ensure!(
        ty.to_string_repr() == artifact.actor_type,
        "noncanonical Actor type"
    );
    ensure!(
        artifact.public_key.len() == 44,
        "invalid Publisher key length"
    );
    let bytes: [u8; 32] = STANDARD
        .decode(&artifact.public_key)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid Publisher key"))?;
    let key = VerifyingKey::from_bytes(&bytes)?;
    ensure!(
        !key.is_weak() && compute_key_id(&bytes) == artifact.key_id,
        "invalid Publisher identity"
    );
    Ok(key)
}

/// Authenticate detached lock bytes against an already verified manifest.
/// This does not verify the complete archive or authorize any egress.
pub fn checked_lock(
    manifest: &ActrPackageManifest,
    raw: Option<&str>,
) -> Result<actr_config::LockFile> {
    let entries: Vec<_> = manifest
        .files
        .iter()
        .filter(|file| file.role == "lock" || file.path == "manifest.lock.toml")
        .collect();
    if entries.is_empty() && manifest.dependencies.is_empty() && raw.is_none() {
        return Ok(actr_config::LockFile::default());
    }
    let [entry] = entries.as_slice() else {
        anyhow::bail!("a single signed dependency lock is required");
    };
    let raw = raw.context("missing dependency lock")?;
    ensure!(
        entry.role == "lock"
            && entry.path == "manifest.lock.toml"
            && raw.len() <= MAX_REGISTRATION_MANIFEST_BYTES
            && entry.size == raw.len() as u64
            && entry.sha256 == hex::encode(hash_bytes(raw.as_bytes())),
        "dependency lock does not match the signed manifest"
    );
    let lock: actr_config::LockFile = raw.parse()?;
    lock.validate_aliases()?;
    ensure!(
        lock.dependencies
            .iter()
            .all(|entry| manifest.dependencies.contains_key(&entry.alias)),
        "dependency lock contains an undeclared alias"
    );
    for (alias, dependency) in &manifest.dependencies {
        ensure!(
            !dependency.required || lock.dependencies.iter().any(|entry| &entry.alias == alias),
            "required dependency is absent from lock"
        );
    }
    Ok(lock)
}

/// Match each selected direct dependency to its authenticated lock entry.
/// Callers must also verify the source manifest, Privacy Contract and live ACL.
pub fn locked_types(
    lock: &actr_config::LockFile,
    selection: &AppPackageSelection,
    source: &str,
) -> Result<BTreeMap<String, String>> {
    selection.check().map_err(anyhow::Error::msg)?;
    let selected = selection
        .packages
        .get(source)
        .context("unknown source package")?;
    let mut types = BTreeMap::new();
    for (alias, target) in &selected.dependencies {
        let entry = lock
            .dependencies
            .iter()
            .find(|entry| &entry.alias == alias)
            .context("selected dependency has no signed lock entry")?;
        let target = selection
            .packages
            .get(target)
            .context("unknown dependency target")?;
        ensure!(
            target.fixed_digest().is_some()
                && entry.package_sha256.as_deref() == target.fixed_digest(),
            "dependency digest does not match the signed lock"
        );
        types.insert(alias.clone(), entry.actr_type.clone());
    }
    Ok(types)
}

impl Release {
    pub fn signing_input(&self) -> Result<Vec<u8>> {
        ensure!(
            self.public_only
                && !self.pool_id.is_nil()
                && !self.service_id.is_nil()
                && is_realm_id(&self.package_ref)
                && ActrUri::from_domain(&self.audience)?.domain() == self.audience
                && self.issued_ms > 0
                && self.issued_ms < 1 << 53,
            "invalid local release scope or validity"
        );
        for tag in [&self.package.name, &self.policy] {
            ensure!(
                (1..=128).contains(&tag.len())
                    && tag.as_bytes()[0].is_ascii_alphanumeric()
                    && tag
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
                "invalid local package or policy name"
            );
        }
        let r = self.resources;
        // JCS encodes numbers as doubles. All signed integer fields must
        // be exactly representable and remain distinct under serialization.
        ensure!(
            (1..=MAX_ARCHIVE_BYTES).contains(&self.size)
                && self.size <= r.storage_bytes
                && [
                    self.generation,
                    r.cpu_millis,
                    r.memory_bytes,
                    r.storage_bytes
                ]
                .into_iter()
                .all(|n| n > 0 && n < 1 << 53),
            "invalid local release budget"
        );
        for d in [
            &self.manifest_sha256,
            &self.oci_sha256,
            &self.rpc_sha256,
            &self.model_sha256,
            &self.hardware_profile_sha256,
        ] {
            digest(d)?;
        }
        let service = &self.package.service;
        ensure!(
            self.package.profile == CONTAINER_PROFILE
                && self.package.publisher_id.is_none()
                && self.package.front.is_none(),
            "invalid pool-local package selection"
        );
        publisher(service)?;
        ensure!(
            !service.actor_type.contains('*'),
            "invalid Service identity"
        );
        Ok(jcs(&json!([DOMAIN, self])).into_bytes())
    }

    /// Compare a previously authenticated selection with the approved Service.
    /// The caller must authenticate the entire Profile and its deployment binding.
    pub fn verify_selection(&self, selection: &AppPackageSelection) -> Result<()> {
        selection.check().map_err(anyhow::Error::msg)?;
        let service = selection
            .packages
            .get(&self.package_ref)
            .context("missing approved Service reference")?;
        ensure!(
            self.package_ref != selection.front_package
                && service.local_path.is_none()
                && service.r#type == self.package.service.actor_type
                && service.fixed_digest() == Some(self.package.service.sha256.as_str())
                && selection
                    .packages
                    .values()
                    .filter(|entry| entry.r#type == service.r#type)
                    .count()
                    == 1,
            "unapproved or ambiguous Profile Service selection"
        );
        Ok(())
    }

    pub fn digest(&self) -> Result<[u8; 32]> {
        Ok(hash_bytes(&self.signing_input()?))
    }

    pub fn sign(self, operator: &SigningKey) -> Result<SignedRelease> {
        let signature = hex::encode(operator.sign(&self.signing_input()?).to_bytes());
        Ok(SignedRelease {
            release: self,
            signature,
        })
    }
}

impl SignedRelease {
    /// The operator key, pool and audience come from local trust settings.
    /// Select the authorized policy and hardware profile independently.
    pub fn verify(
        &self,
        operator: &VerifyingKey,
        expected_pool: Uuid,
        audience: &str,
        now_ms: u64,
    ) -> Result<VerifiedRelease<'_>> {
        let r = &self.release;
        ensure!(
            !operator.is_weak()
                && r.pool_id == expected_pool
                && r.audience == audience
                && r.issued_ms <= now_ms,
            "untrusted, future or unrelated local release"
        );
        ensure!(
            self.signature.len() == 128
                && self
                    .signature
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "noncanonical operator signature"
        );
        operator.verify_strict(
            &r.signing_input()?,
            &Signature::from_slice(&hex::decode(&self.signature)?)?,
        )?;
        Ok(VerifiedRelease {
            release: r,
            operator: *operator,
        })
    }
}

impl Release {
    /// Use the digest and length measured from the same handle used for launch.
    pub fn verify_archive(&self, sha256: [u8; 32], size: u64) -> Result<()> {
        ensure!(
            self.size == size && self.package.service.sha256 == hex::encode(sha256),
            "wrong local archive"
        );
        Ok(())
    }

    /// Verify detached Service metadata. The worker verifies all archive resources.
    pub fn verify_metadata(
        &self,
        raw_manifest: &[u8],
        manifest_sig: &[u8],
    ) -> Result<ActrPackageManifest> {
        let r = self;
        let service = &r.package.service;
        ensure!(
            raw_manifest.len() <= MAX_REGISTRATION_MANIFEST_BYTES
                && hex::encode(hash_bytes(raw_manifest)) == r.manifest_sha256,
            "local metadata digest mismatch"
        );
        publisher(service)?.verify_strict(raw_manifest, &Signature::from_slice(manifest_sig)?)?;
        let m = ActrPackageManifest::from_toml(std::str::from_utf8(raw_manifest)?)?;
        m.validate()?;
        let oci = m.workload.oci.as_ref().context("missing OCI descriptor")?;
        let rpc = m.rpc_contract()?.context("missing RPC contract")?;
        ensure!(
            m.files.iter().any(|f| f.path == rpc
                && f.role == "contract"
                && f.size > 0
                && f.sha256 == r.rpc_sha256),
            "unexpected Service RPC contract"
        );
        let mut caps = m.host.required_capabilities.clone();
        if r.guest_log
            && let Some(position) = caps.iter().position(|cap| cap == OCI_GUEST_LOG_CAPABILITY)
        {
            caps.remove(position);
        }
        caps.sort_unstable();
        let mut allowed = vec![ACTR_RECEIVE, DATA_READ_ONLY, GPU_CUDA];
        allowed.sort_unstable();
        let mut with_calls = allowed.clone();
        with_calls.push(ACTR_CALL_CAPABILITY);
        with_calls.sort_unstable();
        ensure!(
            m.actr_type() == service.actor_type
                && m.signature.key_id == service.key_id
                && m.workload.profile == CONTAINER_PROFILE
                && oci.digest.strip_prefix("sha256:") == Some(r.oci_sha256.as_str())
                && oci.env.is_empty()
                && m.host.optional_capabilities.is_empty()
                && m.workload.config.is_empty()
                && m.workload.http.is_empty()
                && (caps == allowed || (!m.dependencies.is_empty() && caps == with_calls)),
            "different Service identity, OCI descriptor or grants"
        );
        let declared = m
            .files
            .iter()
            .try_fold(raw_manifest.len() as u64 + 64, |total, f| {
                total.checked_add(f.size).context("size overflow")
            })?;
        ensure!(
            declared < r.size
                && m.files
                    .iter()
                    .any(|f| f.role == "contract" && f.path == PRIVACY_CONTRACT_PATH)
                && m.files
                    .iter()
                    .filter(|f| f.role == "resource"
                        && f.media_type == "application/octet-stream"
                        && f.sha256 == r.model_sha256
                        && (1..=1_048_576).contains(&f.size))
                    .count()
                    == 1
                && m.files.iter().any(|f| f.role == "resource"
                    && f.sha256 != r.model_sha256
                    && f.media_type == "application/octet-stream"
                    && f.size > 0),
            "missing or inconsistent resource inventory"
        );
        Ok(m)
    }
    /// Check the signed Service manifest against the authenticated selection.
    /// This detached check is not a substitute for verifying the dependency
    /// lock and Privacy Contract from the stable, authenticated archive.
    pub fn verify_manifest_selection(
        &self,
        selection: &AppPackageSelection,
        raw_manifest: &[u8],
        manifest_sig: &[u8],
    ) -> Result<ActrPackageManifest> {
        self.verify_selection(selection)?;
        let manifest = self.verify_metadata(raw_manifest, manifest_sig)?;
        let selected = &selection.packages[&self.package_ref];
        for (alias, dependency) in &manifest.dependencies {
            ensure!(
                !dependency.required || selected.dependencies.contains_key(alias),
                "required Service dependency is not selected"
            );
        }
        actr_pack::realm::check_realm_package_dependencies(
            selection,
            &self.package_ref,
            &manifest,
            &Default::default(),
        )?;
        Ok(manifest)
    }

    /// Verify detached signed metadata and its selected dependency lock. Full
    /// archive and Privacy Contract verification remains a launch prerequisite.
    pub fn verify_manifest_lock(
        &self,
        selection: &AppPackageSelection,
        raw_manifest: &[u8],
        manifest_sig: &[u8],
        raw_lock: Option<&str>,
    ) -> Result<ActrPackageManifest> {
        let manifest = self.verify_manifest_selection(selection, raw_manifest, manifest_sig)?;
        let lock = checked_lock(&manifest, raw_lock)?;
        let types = locked_types(&lock, selection, &self.package_ref)?;
        actr_pack::realm::check_realm_package_dependencies(
            selection,
            &self.package_ref,
            &manifest,
            &types,
        )?;
        Ok(manifest)
    }
}

impl<'a> VerifiedRelease<'a> {
    pub fn release(&self) -> &'a Release {
        self.release
    }

    pub fn verify_archive(&self, sha256: [u8; 32], size: u64) -> Result<()> {
        self.release.verify_archive(sha256, size)
    }

    pub fn verify_metadata(
        &self,
        raw_manifest: &[u8],
        manifest_sig: &[u8],
    ) -> Result<ActrPackageManifest> {
        self.release.verify_metadata(raw_manifest, manifest_sig)
    }

    pub fn verify_manifest_selection(
        &self,
        selection: &AppPackageSelection,
        manifest: &[u8],
        signature: &[u8],
    ) -> Result<ActrPackageManifest> {
        self.release
            .verify_manifest_selection(selection, manifest, signature)
    }

    pub fn verify_manifest_lock(
        &self,
        selection: &AppPackageSelection,
        manifest: &[u8],
        signature: &[u8],
        lock: Option<&str>,
    ) -> Result<ActrPackageManifest> {
        self.release
            .verify_manifest_lock(selection, manifest, signature, lock)
    }

    /// Verify the target's signed Privacy Contract and dependency lock against
    /// the signed Profile. `read` must enforce the supplied limit before reading
    /// each entry from the already verified, stable archive. No caller identity
    /// or runtime access is authorized by this method.
    pub fn verify_dependencies(
        &self,
        selection: &AppPackageSelection,
        raw_manifest: &[u8],
        manifest_sig: &[u8],
        read: impl Fn(&str, usize) -> Result<Vec<u8>, PackError>,
    ) -> Result<ActrPackageManifest> {
        let manifest = self.verify_manifest_selection(selection, raw_manifest, manifest_sig)?;
        let read_checked = |path: &str| {
            let entry = manifest
                .files
                .iter()
                .find(|entry| entry.path == path)
                .ok_or_else(|| PackError::InvalidPackage("undeclared metadata".into()))?;
            let maximum = if path == "manifest.lock.toml" {
                MAX_REGISTRATION_MANIFEST_BYTES
            } else {
                actr_pack::DEFAULT_MAX_VERIFIED_ENTRY_BYTES
            };
            let limit = usize::try_from(entry.size)
                .ok()
                .filter(|size| *size <= maximum)
                .ok_or_else(|| PackError::InvalidPackage("metadata exceeds limit".into()))?;
            let bytes = read(path, limit)?;
            if bytes.len() != limit || hex::encode(hash_bytes(&bytes)) != entry.sha256 {
                return Err(PackError::InvalidPackage("metadata digest mismatch".into()));
            }
            Ok(bytes)
        };
        let lock_bytes = if manifest
            .files
            .iter()
            .any(|entry| entry.role == "lock" || entry.path == "manifest.lock.toml")
        {
            Some(read_checked("manifest.lock.toml")?)
        } else {
            None
        };
        let lock_text = lock_bytes.as_deref().map(std::str::from_utf8).transpose()?;
        let lock = checked_lock(&manifest, lock_text)?;
        let types = locked_types(&lock, selection, &self.release.package_ref)?;
        actr_pack::realm::check_realm_package_dependencies(
            selection,
            &self.release.package_ref,
            &manifest,
            &types,
        )?;
        let privacy = manifest
            .read_privacy_contract_with(read_checked)?
            .context("missing signed Privacy Contract")?;
        let source = &selection.packages[&self.release.package_ref];
        for (alias, permission) in &privacy.egress.actr {
            let target_ref = source
                .dependencies
                .get(alias)
                .context("authorized Service dependency is not selected")?;
            let target = &selection.packages[target_ref];
            ensure!(
                target.r#type == permission.target_actr_type
                    && target.fixed_digest()
                        == privacy.dependency_digests.get(alias).map(String::as_str),
                "selected dependency differs from the signed lock or Privacy Contract"
            );
        }
        Ok(manifest)
    }

    /// Check the operator's commitment to the original Profile bytes and
    /// sequence. This does not authenticate the Realm signature: Loran and
    /// Hyper must independently verify it before granting workload access.
    pub fn verify_committed_profile(
        &self,
        raw: &[u8],
        deployment: &ComputeDeployment,
        signature: &[u8],
        now_ms: u64,
    ) -> Result<CommittedProfile<'a>> {
        deployment
            .verify(&self.operator, signature, now_ms)
            .map_err(anyhow::Error::msg)?;
        let release = self.release;
        ensure!(
            release.issued_ms <= now_ms
                && deployment.pool == release.pool_id
                && deployment.service == release.service_id
                && deployment.package_ref == release.package_ref
                && deployment.release == release.digest()?
                && hex::encode(deployment.archive) == release.package.service.sha256
                && hex::encode(deployment.manifest) == release.manifest_sha256
                && hex::encode(deployment.model) == release.model_sha256
                && hex::encode(deployment.hardware_profile) == release.hardware_profile_sha256
                && parse_realm_name(&deployment.realm).is_ok()
                && raw.len() <= MAX_APP_PROFILE_BYTES
                && hash_bytes(raw) == deployment.profile,
            "deployment or Profile does not match the approved release"
        );
        let profile: AppProfile = serde_json::from_value(signed_json::parse(raw)?)?;
        ensure!(
            profile.schema == APP_PROFILE_SCHEMA
                && profile.app.name == deployment.realm
                && profile.sequence == deployment.profile_sequence
                && profile.app.status == AppStatus::Active,
            "unapproved Profile sequence or admission policy"
        );
        release.verify_selection(
            profile
                .selection
                .as_ref()
                .context("missing Profile selection")?,
        )?;
        Ok(CommittedProfile {
            release,
            profile,
            raw: raw.to_vec(),
            deployment: deployment.clone(),
        })
    }

    /// Authenticate the operator-committed Profile with independently trusted
    /// Realm keys. Key discovery, pinning and revocation are the caller's duty.
    pub fn verify_profile(
        &self,
        raw: &[u8],
        keys: &RealmSigningKeys,
        expected_realm_provider: &str,
        deployment: &ComputeDeployment,
        signature: &[u8],
        now_ms: u64,
    ) -> Result<VerifiedProfile<'a>> {
        let committed = self.verify_committed_profile(raw, deployment, signature, now_ms)?;
        let profile = AppProfile::verify(raw, &deployment.realm, keys)?;
        ensure!(
            profile.provider.id == expected_realm_provider
                && keys.keys.iter().any(|key| {
                    key.id == profile.signature.key_id && key.status == KeyStatus::Active
                }),
            "unexpected Realm provider or inactive Profile signer"
        );
        Ok(VerifiedProfile(committed))
    }
}

impl CommittedProfile<'_> {
    /// Operator-bound selection; authenticate the Realm before authorizing it.
    pub fn selection(&self) -> &AppPackageSelection {
        self.profile
            .selection
            .as_ref()
            .expect("validated selection")
    }

    /// Match the authenticated ASP task to the approved Profile and signed
    /// release. The caller still verifies complete archive contents, Privacy
    /// Contract, lock, runtime grants and live Actor identities before use.
    pub fn verify_deployment(&self, d: &Deployment, service_id: Uuid, pool_id: Uuid) -> Result<()> {
        let release = self.release;
        let selection = self
            .profile
            .selection
            .as_ref()
            .context("missing Profile selection")?;
        let source = &selection.packages[&release.package_ref];
        let ice: Vec<_> = self
            .profile
            .provider
            .ice
            .iter()
            .flat_map(|entry| entry.urls.iter().cloned())
            .collect();
        ensure!(
            service_id == self.deployment.service
                && pool_id == self.deployment.pool
                && d.package_ref.as_deref() == Some(release.package_ref.as_str())
                && d.realm == self.deployment.realm
                && d.profile_sequence == self.deployment.profile_sequence
                && d.realm_profile.as_deref().map(str::as_bytes) == Some(self.raw.as_slice())
                && d.issuer == self.profile.issuer.url
                && self
                    .profile
                    .provider
                    .signaling
                    .iter()
                    .any(|entry| entry.url == d.signaling)
                && d.ice_urls == ice
                && d.pool_package_file.is_none()
                && d.service_href == source.href
                && serde_json::to_value(&d.package)? == serde_json::to_value(&release.package)?
                && Resources::from_deployment(d) == release.resources
                && d.open_join == (self.profile.policy.membership == MembershipMode::Open)
                && d.generate_peer_acl
                && d.public_https.is_empty()
                && d.streaming_https.is_empty()
                && d.http_terminals.is_empty()
                && d.workload_config.is_empty()
                && d.dependencies.len() == source.dependencies.len(),
            "deployment differs from the approved Profile or local release"
        );
        for (alias, target_ref) in &source.dependencies {
            let selected = &selection.packages[target_ref];
            let binding = d
                .dependencies
                .get(alias)
                .context("missing dependency binding")?;
            ensure!(
                binding.actr_type == selected.r#type
                    && selected.fixed_digest() == Some(binding.package_sha256.as_str())
                    && canonical_actr_id(&binding.target)
                        .map_err(anyhow::Error::msg)?
                        .realm
                        == d.realm,
                "dependency binding differs from the signed Profile or Realm"
            );
        }
        Ok(())
    }
}

impl VerifiedProfile<'_> {
    /// Match a task after both the operator commitment and Realm signature pass.
    pub fn verify_deployment(
        &self,
        deployment: &Deployment,
        service_id: Uuid,
        pool_id: Uuid,
    ) -> Result<()> {
        self.0.verify_deployment(deployment, service_id, pool_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use actr_pack::egress::HTTPS_CAPABILITY;
    use std::collections::BTreeMap;

    const DOMAIN_NAME: &str = "local.example";
    const PROTO: &str = "proto/example.proto";
    const NOW: u64 = 100_000_000;

    fn operator() -> SigningKey {
        SigningKey::from_bytes(&[1; 32])
    }
    fn service_key() -> SigningKey {
        SigningKey::from_bytes(&[2; 32])
    }
    fn artifact(name: &str, key: &SigningKey, hash: [u8; 32]) -> Artifact {
        let pk = key.verifying_key().to_bytes();
        Artifact {
            sha256: hex::encode(hash),
            actor_type: format!("example.org/{name}@1.0.0"),
            public_key: STANDARD.encode(pk),
            key_id: compute_key_id(&pk),
        }
    }
    fn entry(path: &str, role: &str, media: &str) -> serde_json::Value {
        json!({"path":path, "role":role, "media-type":media, "size":path.len(),
            "sha256":hex::encode(hash_bytes(path.as_bytes()))})
    }
    fn fixture() -> (Release, ActrPackageManifest) {
        let service = artifact("inference", &service_key(), [9; 32]);
        let oci_sha256 = "ab".repeat(32);
        let manifest:ActrPackageManifest=serde_json::from_value(json!({
            "format":"actr-package/2",
            "actr":{"publisher":"example.org","name":"inference","version":"1.0.0"},
            "workload":{"profile":CONTAINER_PROFILE,"entry":"bin/test.oci.tar","rpc-contract":PROTO,
                "oci":{"digest":format!("sha256:{oci_sha256}"),"platform":"linux/amd64",
                    "ipc":"actr.oci-ipc/1","args":["/app/inference"]}},
            "host":{"profile":"actr.oci-host/1","api":"1.0.0",
                "required-capabilities":[GPU_CUDA,DATA_READ_ONLY,ACTR_RECEIVE]},
            "signature":{"algorithm":"ed25519","key-id":service.key_id},
            "files":[entry("bin/test.oci.tar","workload","application/x-tar"),
                entry(PROTO,"contract","text/plain"),entry(PRIVACY_CONTRACT_PATH,"contract","application/toml"),
                entry(MODEL_INDEX,"resource","application/octet-stream"),
                entry("resources/model/config.json","resource","application/octet-stream")]
        })).unwrap();
        let release = Release {
            audience: DOMAIN_NAME.into(),
            pool_id: Uuid::from_u128(12),
            service_id: Uuid::from_u128(13),
            package_ref: "backend".into(),
            issued_ms: NOW,
            generation: 2,
            policy: actr_protocol::verifier::compute::POLICY_VERSION.into(),
            public_only: true,
            guest_log: false,
            package: Package {
                name: "example".into(),
                profile: CONTAINER_PROFILE.into(),
                service,
                front: None,
                publisher_id: None,
            },
            size: 64 << 30,
            resources: Resources {
                cpu_millis: 12_000,
                memory_bytes: 68 << 30,
                storage_bytes: 120 << 30,
            },
            manifest_sha256: hex::encode(hash_bytes(manifest.to_toml().unwrap().as_bytes())),
            oci_sha256,
            rpc_sha256: hex::encode(hash_bytes(PROTO.as_bytes())),
            model_sha256: hex::encode(hash_bytes(MODEL_INDEX.as_bytes())),
            hardware_profile_sha256: "ef".repeat(32),
        };
        (release, manifest)
    }
    fn verify(s: &SignedRelease) -> Result<VerifiedRelease<'_>> {
        s.verify(
            &operator().verifying_key(),
            Uuid::from_u128(12),
            DOMAIN_NAME,
            NOW,
        )
    }
    fn deployment(r: &Release) -> Deployment {
        Deployment {
            package_ref: Some(r.package_ref.clone()),
            package: r.package.clone(),
            realm: format!("pool@{DOMAIN_NAME}"),
            issuer: format!("https://{DOMAIN_NAME}/issuer"),
            signaling: format!("wss://{DOMAIN_NAME}/signal"),
            ice_urls: vec![],
            pool_package_file: None,
            service_href: format!(
                "https://asp.example:8443/packages/{}.actr",
                r.package.service.sha256
            ),
            dependencies: BTreeMap::new(),
            public_https: BTreeMap::new(),
            streaming_https: BTreeMap::new(),
            http_terminals: BTreeMap::new(),
            workload_config: Default::default(),
            generate_peer_acl: true,
            open_join: false,
            profile_sequence: 1,
            realm_profile: None,
            cpu_millis: r.resources.cpu_millis,
            memory_bytes: r.resources.memory_bytes,
            storage_bytes: r.resources.storage_bytes,
        }
    }

    #[test]
    fn verifies_independent_signatures_and_the_exact_local_artifact() {
        let (r, m) = fixture();
        let signed = r.clone().sign(&operator()).unwrap();
        let wire = serde_json::to_vec(&signed).unwrap();
        let decoded: SignedRelease = serde_json::from_slice(&wire).unwrap();
        let v = verify(&decoded).unwrap();
        assert_eq!(v.release().digest().unwrap(), r.digest().unwrap());
        let raw = m.to_toml().unwrap();
        let sig = service_key().sign(raw.as_bytes()).to_bytes();
        assert_eq!(v.verify_metadata(raw.as_bytes(), &sig).unwrap(), m);
        assert!(
            v.verify_metadata(raw.as_bytes(), &operator().sign(raw.as_bytes()).to_bytes(),)
                .is_err()
        );
        let mut legacy = signed.clone();
        legacy.signature = hex::encode(
            operator()
                .sign(jcs(&json!(["actrium/asp-local-release/3", r])).as_bytes())
                .to_bytes(),
        );
        assert!(verify(&legacy).is_err());
        assert!(
            v.verify_metadata(format!("{raw}\n").as_bytes(), &sig)
                .is_err()
        );
        v.verify_archive([9; 32], r.size).unwrap();
        assert!(v.verify_archive([9; 32], r.size - 1).is_err());
        assert!(v.verify_archive([8; 32], r.size).is_err());
    }

    #[test]
    fn selection_accepts_non_primary_service_and_multiple_dependencies() {
        let (r, _) = fixture();
        let svc = &r.package.service;
        let front = artifact("client", &service_key(), [10; 32]);
        let primary = artifact("controller", &service_key(), [11; 32]);
        let cache = artifact("cache", &service_key(), [12; 32]);
        let entry = |a: &Artifact| {
            json!({
                "type":a.actor_type, "sha256":a.sha256,
                "href":format!("https://asp.example/packages/{}.actr", a.sha256),
            })
        };
        let mut selection = json!({
            "primary_package":"primary","front_package":"ui",
            "packages":{"ui":entry(&front),"primary":entry(&primary),
                "backend":entry(svc),"cache":entry(&cache)}
        });
        selection["packages"]["ui"]["dependencies"] =
            json!({"service":"primary", "direct":"backend"});
        selection["packages"]["primary"]["dependencies"] = json!({"engine":"backend"});
        selection["packages"]["backend"]["dependencies"] =
            json!({"cache":"cache", "upstream":"primary"});
        let valid = |v: &serde_json::Value| -> Result<()> {
            r.verify_selection(&serde_json::from_value(v.clone())?)
        };
        valid(&selection).unwrap();
        for (path, value) in [
            ("/packages/ui/dependencies/service", json!("ui")),
            ("/packages/backend/type", json!(front.actor_type)),
            ("/packages/backend/sha256", json!("ab".repeat(32))),
            (
                "/packages/backend/href",
                json!("file:///private/package.actr"),
            ),
        ] {
            let mut wrong = selection.clone();
            *wrong.pointer_mut(path).unwrap() = value;
            assert!(valid(&wrong).is_err(), "{path}");
        }
        let mut ambiguous = selection.clone();
        ambiguous["packages"]["duplicate"] = entry(svc);
        assert!(valid(&ambiguous).is_err());
        let mut changed_ref = r.clone();
        changed_ref.package_ref = "ui".into();
        assert!(
            changed_ref
                .verify_selection(&serde_json::from_value(selection.clone()).unwrap())
                .is_err()
        );
        selection.as_object_mut().unwrap().remove("front_package");
        assert!(valid(&selection).is_err());
    }

    #[test]
    fn rejects_unknown_fields_and_ambiguous_inputs() {
        let signed = fixture().0.sign(&operator()).unwrap();
        let mut value = serde_json::to_value(&signed).unwrap();
        value["release"]
            .as_object_mut()
            .unwrap()
            .remove("package_ref");
        assert!(serde_json::from_value::<SignedRelease>(value).is_err());
        let mut value = serde_json::to_value(&signed).unwrap();
        value["release"]["package"]["service"]["source"] = json!("file:///tmp/unsafe");
        assert!(serde_json::from_value::<SignedRelease>(value).is_err());
        let mut value = serde_json::to_value(&signed).unwrap();
        value["release"]["resources"]["extra"] = json!(false);
        assert!(serde_json::from_value::<SignedRelease>(value).is_err());
        let duplicate = serde_json::to_string(&signed)
            .unwrap()
            .replace("\"cpu_millis\":", "\"cpu_millis\":1,\"cpu_millis\":");
        assert!(serde_json::from_str::<SignedRelease>(&duplicate).is_err());
    }

    #[test]
    fn admission_trust_scope_time_and_budgets_are_mandatory() {
        let (r, _) = fixture();
        let s = r.clone().sign(&operator()).unwrap();
        let k = operator().verifying_key();
        assert!(
            s.verify(&service_key().verifying_key(), r.pool_id, DOMAIN_NAME, NOW)
                .is_err()
        );
        assert!(s.verify(&k, Uuid::from_u128(99), DOMAIN_NAME, NOW).is_err());
        assert!(s.verify(&k, r.pool_id, "different.example", NOW).is_err());
        assert!(s.verify(&k, r.pool_id, DOMAIN_NAME, NOW - 1).is_err());
        assert!(
            s.verify(&k, r.pool_id, DOMAIN_NAME, NOW + 86_400_001)
                .is_ok()
        );
        let changes: [fn(&mut Release); 13] = [
            |x| x.service_id = Uuid::from_u128(99),
            |x| x.rpc_sha256 = "0a".repeat(32),
            |x| x.package_ref = "other".into(),
            |x| x.policy.push('x'),
            |x| x.size += 1,
            |x| x.resources.cpu_millis += 1,
            |x| x.package.service.sha256 = "bc".repeat(32),
            |x| x.manifest_sha256 = "bc".repeat(32),
            |x| x.oci_sha256 = "bc".repeat(32),
            |x| x.model_sha256 = "bc".repeat(32),
            |x| x.hardware_profile_sha256 = "bc".repeat(32),
            |x| x.package.name.push('x'),
            |x| x.generation -= 1,
        ];
        for change in changes {
            let mut wrong = s.clone();
            change(&mut wrong.release);
            assert!(verify(&wrong).is_err());
        }
        let invalid: [fn(&mut Release); 12] = [
            |x| x.public_only = false,
            |x| x.package.name = "../service".into(),
            |x| x.resources.storage_bytes = x.size - 1,
            |x| x.resources.memory_bytes = 1 << 53,
            |x| x.generation = 1 << 53,
            |x| x.generation = 0,
            |x| x.package.publisher_id = Some(Uuid::from_u128(7)),
            |x| x.package.front = Some(artifact("ui", &operator(), [11; 32])),
            |x| x.model_sha256 = "A0".repeat(32),
            |x| x.package.service.key_id = "bad".into(),
            |x| x.package.profile = "keel.guest/1".into(),
            |x| x.hardware_profile_sha256 = "00".repeat(32),
        ];
        for change in invalid {
            let mut wrong = r.clone();
            change(&mut wrong);
            assert!(wrong.sign(&operator()).is_err());
        }
    }

    #[test]
    fn signed_local_archive_budget_is_independent_of_storage_and_expansion() {
        let (mut release, _) = fixture();
        release.resources.storage_bytes = actr_pack::MAX_UNPACKED_BYTES;
        release.size = MAX_ARCHIVE_BYTES;
        let signed = release.clone().sign(&operator()).unwrap();
        let checked = verify(&signed).unwrap();
        checked.verify_archive([9; 32], MAX_ARCHIVE_BYTES).unwrap();
        assert!(
            checked
                .verify_archive([9; 32], MAX_ARCHIVE_BYTES + 1)
                .is_err()
        );

        // Exercise the receiver with a valid operator signature made without
        // the signing helper's budget checks. No large archive is allocated.
        for size in [0, MAX_ARCHIVE_BYTES + 1, actr_pack::MAX_UNPACKED_BYTES] {
            release.size = size;
            assert!(release.clone().sign(&operator()).is_err());
            let input = jcs(&json!([DOMAIN, release]));
            let signed = SignedRelease {
                release: release.clone(),
                signature: hex::encode(operator().sign(input.as_bytes()).to_bytes()),
            };
            assert!(verify(&signed).is_err());
        }
    }

    #[test]
    fn guest_logging_requires_a_separate_signed_release_grant() {
        let (release, mut manifest) = fixture();
        manifest
            .host
            .required_capabilities
            .push(OCI_GUEST_LOG_CAPABILITY.into());
        let raw = manifest.to_toml().unwrap();
        let signature = service_key().sign(raw.as_bytes()).to_bytes();
        let mut release = release;
        release.manifest_sha256 = hex::encode(hash_bytes(raw.as_bytes()));

        let denied = release.clone().sign(&operator()).unwrap();
        assert!(
            verify(&denied)
                .unwrap()
                .verify_metadata(raw.as_bytes(), &signature)
                .is_err()
        );

        release.guest_log = true;
        let mut approved = release.sign(&operator()).unwrap();
        verify(&approved)
            .unwrap()
            .verify_metadata(raw.as_bytes(), &signature)
            .unwrap();
        approved.release.guest_log = false;
        assert!(verify(&approved).is_err());
    }

    #[test]
    fn re_signed_metadata_cannot_add_egress_or_substitute_the_model() {
        let (r, m) = fixture();
        let check = |mut release: Release, manifest: &ActrPackageManifest| {
            let raw = manifest.to_toml().unwrap();
            release.manifest_sha256 = hex::encode(hash_bytes(raw.as_bytes()));
            let signed = release.sign(&operator()).unwrap();
            let signature = service_key().sign(raw.as_bytes()).to_bytes();
            assert!(
                verify(&signed)
                    .unwrap()
                    .verify_metadata(raw.as_bytes(), &signature)
                    .is_err()
            );
        };
        let mut other = m.clone();
        other
            .host
            .required_capabilities
            .push(HTTPS_CAPABILITY.into());
        check(r.clone(), &other);
        let mut other = m.clone();
        other.files[3].sha256 = "01".repeat(32);
        check(r.clone(), &other);
        let mut other = m.clone();
        other.files[1].sha256 = "01".repeat(32);
        check(r.clone(), &other);
        let mut other = r.clone();
        other.oci_sha256 = "01".repeat(32);
        check(other, &m);
    }

    #[test]
    fn signed_manifest_and_lock_bind_the_selected_dependency() {
        let (mut release, mut manifest) = fixture();
        let mut selection = selected_packages(&release);
        selection["packages"]["backend"]["dependencies"] = json!({"cache":"cache"});
        let selection: AppPackageSelection = serde_json::from_value(selection).unwrap();
        manifest.dependencies.insert(
            "cache".into(),
            actr_pack::actr_package::ActrDependency {
                actr: "example.org/cache".into(),
                version: "^1.0.0".into(),
                contract: None,
                required: true,
            },
        );
        let lock = format!(
            r#"[metadata]
version = 2
generated_at = "2026-01-01T00:00:00Z"
[[dependency]]
name = "cache"
alias = "cache"
actr_type = "example.org/cache@1.0.0"
package-sha256 = "{}"
fingerprint = "semantic:synthetic"
cached_at = "2026-01-01T00:00:00Z"
files = [{{ path = "cache.proto", fingerprint = "semantic:synthetic" }}]
"#,
            "0c".repeat(32)
        );
        let privacy = b"[privacy_contract]\nschema_version = 1\nrelease_id = \"example.org/inference@1.0.0\"\n";
        let entry = manifest
            .files
            .iter_mut()
            .find(|entry| entry.path == PRIVACY_CONTRACT_PATH)
            .unwrap();
        entry.size = privacy.len() as u64;
        entry.sha256 = hex::encode(hash_bytes(privacy));
        manifest.files.push(serde_json::from_value(json!({"path":"manifest.lock.toml","role":"lock",
            "media-type":"application/toml","size":lock.len(),"sha256":hex::encode(hash_bytes(lock.as_bytes()))})).unwrap());
        let raw = manifest.to_toml().unwrap();
        release.manifest_sha256 = hex::encode(hash_bytes(raw.as_bytes()));
        let signature = service_key().sign(raw.as_bytes()).to_bytes();
        let signed = release.sign(&operator()).unwrap();
        let verified = verify(&signed).unwrap();
        assert!(
            verified
                .verify_manifest_lock(&selection, raw.as_bytes(), &signature, Some(&lock))
                .is_ok()
        );
        assert!(
            verified
                .verify_manifest_lock(&selection, raw.as_bytes(), &signature, None)
                .is_err()
        );
        assert!(
            verified
                .verify_manifest_lock(
                    &selection,
                    raw.as_bytes(),
                    &signature,
                    Some(&format!("{lock}# changed"))
                )
                .is_err()
        );
        let mut changed_selection = selection.clone();
        changed_selection.packages.get_mut("cache").unwrap().sha256 = "ee".repeat(32);
        assert!(
            verified
                .verify_manifest_lock(&changed_selection, raw.as_bytes(), &signature, Some(&lock))
                .is_err()
        );
        let read = |path: &str, limit: usize| -> Result<Vec<u8>, PackError> {
            let bytes = match path {
                "manifest.lock.toml" => lock.as_bytes(),
                PRIVACY_CONTRACT_PATH => privacy,
                _ => return Err(PackError::InvalidPackage("unexpected entry".into())),
            };
            assert!(bytes.len() <= limit);
            Ok(bytes.to_vec())
        };
        assert!(
            verified
                .verify_dependencies(&selection, raw.as_bytes(), &signature, read)
                .is_ok()
        );
        assert!(
            verified
                .verify_dependencies(&selection, raw.as_bytes(), &signature, |_, _| Ok(vec![]))
                .is_err()
        );
    }

    fn selected_packages(r: &Release) -> serde_json::Value {
        let entry = |artifact: Artifact| {
            json!({
                "type":artifact.actor_type,
                "sha256":artifact.sha256,
                "href":format!("https://packages.example/download/{}.actr", artifact.sha256)
            })
        };
        json!({
            "primary_package":"primary", "front_package":"ui",
            "packages":{
                "primary":entry(artifact("primary", &service_key(), [11;32])),
                "backend":entry(r.package.service.clone()),
                "cache":entry(artifact("cache", &service_key(), [12;32])),
                "ui":entry(artifact("front", &service_key(), [13;32]))
            }
        })
    }

    fn profile_fixture(r: &Release) -> (Vec<u8>, RealmSigningKeys, ComputeDeployment, Deployment) {
        use actr_protocol::{DetachedSignature, RealmSigningKey, app_profile::sign_document};
        let realm_signer = SigningKey::from_bytes(&[7; 32]);
        let keys = RealmSigningKeys {
            sequence: 1,
            keys: vec![RealmSigningKey {
                id: "realm-1".into(),
                algorithm: "Ed25519".into(),
                public_key: STANDARD.encode(realm_signer.verifying_key().to_bytes()),
                status: KeyStatus::Active,
            }],
            rotations: None,
            signature: DetachedSignature {
                key_id: "realm-1".into(),
                algorithm: "Ed25519".into(),
                value: STANDARD.encode([0; 64]),
            },
        };
        let mut selected = selected_packages(r);
        selected["packages"]["ui"]["dependencies"] =
            json!({"service":"primary", "inference":"backend"});
        selected["packages"]["primary"]["dependencies"] = json!({"model":"backend"});
        selected["packages"]["backend"]["dependencies"] = json!({"cache":"cache"});
        let realm = "pool@realm.example";
        let mut document = json!({
            "schema":"actr.app/v1", "sequence":7,
            "app":{"name":realm,"display_name":"Example","status":"active","application_template_id":"example"},
            "issuer":{"url":"https://provider.example/issuer","keys":[{
                "id":"3","algorithm":"Ed25519","public_key":STANDARD.encode(realm_signer.verifying_key().to_bytes()),"status":"active"}]},
            "provider":{"id":"provider.example","signaling":[{
                "url":"wss://provider.example/signal","priority":10,
                "control_plane_id":"provider.example/v1","ticket_audience":"signal"}],"ice":[]},
            "policy":{"membership":"invite-only"},"issued_at":"2026-01-01T00:00:00Z"
        });
        for (key, value) in selected.as_object().unwrap() {
            document[key] = value.clone();
        }
        sign_document(&mut document, "realm-1", &realm_signer);
        let raw = serde_json::to_vec(&document).unwrap();
        let compute = ComputeDeployment {
            package_ref: r.package_ref.clone(),
            realm: realm.into(),
            service: r.service_id,
            pool: r.pool_id,
            release: r.digest().unwrap(),
            profile: hash_bytes(&raw),
            profile_sequence: 7,
            archive: [9; 32],
            manifest: hex::decode(&r.manifest_sha256).unwrap().try_into().unwrap(),
            model: hex::decode(&r.model_sha256).unwrap().try_into().unwrap(),
            guest: [13; 32],
            reference: [14; 32],
            hardware_profile: hex::decode(&r.hardware_profile_sha256)
                .unwrap()
                .try_into()
                .unwrap(),
            inventory: [16; 32],
            device: [17; 32],
            launcher: SigningKey::from_bytes(&[18; 32]).verifying_key().to_bytes(),
            verifier: SigningKey::from_bytes(&[19; 32]).verifying_key().to_bytes(),
            generation: 1,
        };
        let mut task = deployment(r);
        task.realm = realm.into();
        task.profile_sequence = 7;
        task.issuer = "https://provider.example/issuer".into();
        task.signaling = "wss://provider.example/signal".into();
        task.service_href = document["packages"]["backend"]["href"]
            .as_str()
            .unwrap()
            .into();
        task.realm_profile = Some(String::from_utf8(raw.clone()).unwrap());
        task.dependencies.insert(
            "cache".into(),
            actr_protocol::managed_egress::ManagedActrBinding {
                target: "1.pool@realm.example".into(),
                package_sha256: document["packages"]["cache"]["sha256"]
                    .as_str()
                    .unwrap()
                    .into(),
                actr_type: document["packages"]["cache"]["type"]
                    .as_str()
                    .unwrap()
                    .into(),
            },
        );
        (raw, keys, compute, task)
    }

    fn deployment_sig(d: &ComputeDeployment) -> [u8; 64] {
        operator().sign(&d.signing_input().unwrap()).to_bytes()
    }

    #[test]
    fn signed_profile_and_assignment_bind_the_non_primary_target() {
        let signed = fixture().0.sign(&operator()).unwrap();
        let release = verify(&signed).unwrap();
        let (raw, keys, compute, task) = profile_fixture(release.release());
        let signature = deployment_sig(&compute);
        let committed = release
            .verify_committed_profile(&raw, &compute, &signature, NOW)
            .unwrap();
        committed
            .verify_deployment(&task, compute.service, compute.pool)
            .unwrap();
        let profile = release
            .verify_profile(&raw, &keys, "provider.example", &compute, &signature, NOW)
            .unwrap();
        profile
            .verify_deployment(&task, compute.service, compute.pool)
            .unwrap();
        assert!(
            release
                .verify_profile(&raw, &keys, "unrelated.example", &compute, &signature, NOW)
                .is_err()
        );
        assert!(
            committed
                .verify_deployment(&task, Uuid::new_v4(), compute.pool)
                .is_err()
        );
        assert!(
            committed
                .verify_deployment(&task, compute.service, Uuid::new_v4())
                .is_err()
        );

        let changes: [fn(&mut Deployment); 11] = [
            |d| d.package_ref = Some("primary".into()),
            |d| d.realm = "pool@other.example".into(),
            |d| d.profile_sequence += 1,
            |d| d.service_href.push_str("?unapproved=1"),
            |d| d.pool_package_file = Some("other.actr".into()),
            |d| d.issuer = "https://other.example/issuer".into(),
            |d| d.signaling = "wss://other.example/signal".into(),
            |d| d.cpu_millis += 1,
            |d| d.dependencies.get_mut("cache").unwrap().target = "1.pool@other.example".into(),
            |d| d.dependencies.get_mut("cache").unwrap().package_sha256 = "ab".repeat(32),
            |d| {
                d.streaming_https.insert(
                    "extra".into(),
                    serde_json::from_value(
                        json!({"url":"https://other.example","method":"GET","data_classes":[]}),
                    )
                    .unwrap(),
                );
            },
        ];
        for change in changes {
            let mut changed = task.clone();
            change(&mut changed);
            assert!(
                committed
                    .verify_deployment(&changed, compute.service, compute.pool)
                    .is_err()
            );
        }
        let mut changed = raw.clone();
        changed.push(b' ');
        assert!(
            release
                .verify_committed_profile(&changed, &compute, &signature, NOW)
                .is_err()
        );
        let mut changed = compute.clone();
        changed.package_ref = "primary".into();
        assert!(
            release
                .verify_committed_profile(&raw, &changed, &deployment_sig(&changed), NOW)
                .is_err()
        );
        assert!(
            release
                .verify_committed_profile(&raw, &compute, &signature, NOW + 86_400_001)
                .is_ok()
        );
    }

    #[test]
    fn open_profile_matches_only_open_join_assignment() {
        let signed = fixture().0.sign(&operator()).unwrap();
        let release = verify(&signed).unwrap();
        let (invite_raw, keys, invite_compute, invite_task) = profile_fixture(release.release());
        let mut mismatched_invite = invite_task.clone();
        mismatched_invite.open_join = true;
        let invite_committed = release
            .verify_committed_profile(
                &invite_raw,
                &invite_compute,
                &deployment_sig(&invite_compute),
                NOW,
            )
            .unwrap();
        assert!(
            invite_committed
                .verify_deployment(
                    &mismatched_invite,
                    invite_compute.service,
                    invite_compute.pool
                )
                .is_err()
        );

        let mut open_doc: serde_json::Value = serde_json::from_slice(&invite_raw).unwrap();
        open_doc["policy"]["membership"] = json!("open");
        let realm_signer = SigningKey::from_bytes(&[7; 32]);
        actr_protocol::app_profile::sign_document(&mut open_doc, "realm-1", &realm_signer);
        let open_raw = serde_json::to_vec(&open_doc).unwrap();
        let mut open_compute = invite_compute.clone();
        open_compute.profile = hash_bytes(&open_raw);
        let open_sig = deployment_sig(&open_compute);
        let mut open_task = invite_task.clone();
        open_task.realm_profile = Some(String::from_utf8(open_raw.clone()).unwrap());
        open_task.open_join = false;
        let open_profile = release
            .verify_profile(
                &open_raw,
                &keys,
                "provider.example",
                &open_compute,
                &open_sig,
                NOW,
            )
            .unwrap();
        assert!(
            open_profile
                .verify_deployment(&open_task, open_compute.service, open_compute.pool)
                .is_err()
        );
        open_task.open_join = true;
        open_profile
            .verify_deployment(&open_task, open_compute.service, open_compute.pool)
            .unwrap();
        open_task.generate_peer_acl = false;
        assert!(
            open_profile
                .verify_deployment(&open_task, open_compute.service, open_compute.pool)
                .is_err()
        );
    }

    #[test]
    fn operator_commitment_is_not_realm_signature_verification() {
        let signed = fixture().0.sign(&operator()).unwrap();
        let release = verify(&signed).unwrap();
        let (raw, keys, mut compute, _) = profile_fixture(release.release());
        let mut value: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        value["signature"]["value"] = json!(STANDARD.encode([0; 64]));
        let modified = serde_json::to_vec(&value).unwrap();
        compute.profile = hash_bytes(&modified);
        let signature = deployment_sig(&compute);
        assert!(
            release
                .verify_committed_profile(&modified, &compute, &signature, NOW)
                .is_ok()
        );
        assert!(
            release
                .verify_profile(
                    &modified,
                    &keys,
                    "provider.example",
                    &compute,
                    &signature,
                    NOW
                )
                .is_err()
        );
    }
}
