//! Authorization is requested separately at each end of an authenticated wire.
//! Nothing from the RPC payload or caller-supplied headers selects the trust root.
use super::{Client, identity_with};
use crate::{
    issuer_client::{ActrKeySigner, FileActrKeySigner},
    lifecycle::{CredentialState, session_state::SessionState},
    outbound::OutboundRpcAuthorizer,
    timer,
    transport::{RpcPin, VerifiedPeerContext},
};
use actr_protocol::{
    ActrError, ActrId, ActrResult, RpcEnvelope,
    prost::Message,
    verifier::{
        hash_bytes, now_ms,
        rpc::{Channel, Claims, Grant, PATH, Request},
    },
};
use std::{
    future::Future,
    sync::{Arc, OnceLock, RwLock},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn denied() -> ActrError {
    ActrError::PermissionDenied("no current authorization for this RPC channel".into())
}

#[derive(Clone)]
pub(crate) struct RpcAuthContext {
    pub(crate) client: Arc<Client>,
    #[allow(dead_code)]
    pub(crate) actr_id: ActrId,
    #[allow(dead_code)]
    pub(crate) credential_state: CredentialState,
    pub(crate) session_state: Option<SessionState>,
    pub(crate) actr_signer: Arc<FileActrKeySigner>,
    pub(crate) shutdown_token: CancellationToken,
}

#[derive(Default)]
pub(crate) struct RpcAuthority(OnceLock<RpcAuthContext>);

impl RpcAuthority {
    pub(crate) fn bind(&self, context: RpcAuthContext) -> ActrResult<()> {
        self.0.set(context).map_err(|_| denied())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct OutboundPermit {
    pub(crate) pin: RpcPin,
    pub(crate) authority_id: [u8; 32],
}

fn channel(c: &VerifiedPeerContext, inbound: bool) -> Channel {
    let (
        caller,
        service,
        caller_key,
        service_key,
        caller_noise,
        service_noise,
        caller_runtime,
        service_runtime,
    ) = if inbound {
        (
            &c.peer_actr_id,
            &c.local_actr_id,
            &c.peer_actr_public_key,
            &c.local_actr_public_key,
            &c.peer_noise_public_key,
            &c.local_noise_public_key,
            &c.peer_runtime_instance_id,
            &c.local_runtime_instance_id,
        )
    } else {
        (
            &c.local_actr_id,
            &c.peer_actr_id,
            &c.local_actr_public_key,
            &c.peer_actr_public_key,
            &c.local_noise_public_key,
            &c.peer_noise_public_key,
            &c.local_runtime_instance_id,
            &c.peer_runtime_instance_id,
        )
    };
    Channel {
        caller: caller.to_string_repr(),
        service: service.to_string_repr(),
        caller_key: caller_key.clone(),
        service_key: service_key.clone(),
        caller_noise: caller_noise.clone(),
        service_noise: service_noise.clone(),
        caller_runtime: caller_runtime.clone(),
        service_runtime: service_runtime.clone(),
        transport: c.transport_kind.clone(),
        channel_id: c.channel_id.clone(),
        generation: c.channel_generation,
        handshake_hash: c.handshake_hash.clone(),
        transcript_digest: c.transcript_digest.clone(),
        transport_binding: c.transport_binding.clone(),
    }
}
fn fresh() -> Vec<u8> {
    [
        uuid::Uuid::new_v4().as_bytes().as_slice(),
        uuid::Uuid::new_v4().as_bytes(),
    ]
    .concat()
}

fn authority_id(c: &Claims) -> [u8; 32] {
    let mut stable = c.clone();
    stable.request_digest.clear();
    stable.issued_at_ms = 0;
    stable.not_after_ms = 0;
    stable.admission.clear();
    hash_bytes(&stable.encode_to_vec())
}

#[derive(Clone)]
struct Query {
    context: RpcAuthContext,
    channel: Arc<VerifiedPeerContext>,
    template: Request,
    identity_generation: u64,
    inbound: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueryFailure {
    /// A narrowly classified network interruption, without an HTTP response.
    Interrupted,
    /// Every trust, authorization, identity, or unclassified failure.
    Denied,
}

impl Query {
    fn check_live(&self) -> ActrResult<&RpcAuthContext> {
        if self.context.shutdown_token.is_cancelled()
            || self
                .context
                .session_state
                .as_ref()
                .and_then(|v| v.generation_sync())
                != Some(self.identity_generation)
        {
            return Err(denied());
        }
        Ok(&self.context)
    }
    async fn issue(&self) -> Result<Claims, QueryFailure> {
        self.issue_on(&self.channel).await
    }
    async fn issue_on(
        &self,
        live_channel: &Arc<VerifiedPeerContext>,
    ) -> Result<Claims, QueryFailure> {
        if !live_channel.is_same_or_in_channel_rotation_of(&self.channel) {
            return Err(QueryFailure::Denied);
        }
        let ctx = self.check_live().map_err(|_| QueryFailure::Denied)?;
        let id = identity_with(ctx.session_state.as_ref(), ctx.actr_signer.as_ref())
            .await
            .map_err(|_| QueryFailure::Denied)?;
        let mut request = self.template.clone();
        request.channel = Some(channel(live_channel, self.inbound));
        request.nonce = fresh();
        request.validate().map_err(|_| QueryFailure::Denied)?;
        if id.id != request.requester
            || id.generation != self.identity_generation
            || live_channel.local_actr_public_key != ctx.actr_signer.public_key()
            || live_channel.local_runtime_instance_id != crate::process_runtime_instance_id()
        {
            return Err(QueryFailure::Denied);
        }
        let grant: Grant = ctx
            .client
            .send_with(
                ctx.session_state.as_ref(),
                ctx.actr_signer.as_ref(),
                &id,
                PATH,
                request.clone(),
            )
            .await
            .map_err(|error| {
                if error.is_transport_interrupted() {
                    QueryFailure::Interrupted
                } else {
                    QueryFailure::Denied
                }
            })?;
        let now = now_ms();
        let mut claims = grant
            .verify(&ctx.client.binding.config, &request, now)
            .map_err(|_| QueryFailure::Denied)?
            .clone();
        claims.not_after_ms = claims
            .not_after_ms
            .min(id.claims.expires_at.saturating_mul(1000))
            .min(
                live_channel
                    .peer_credential_expires_at_epoch_secs
                    .saturating_mul(1000),
            );
        if claims.not_after_ms <= now
            || (claims.measured
                && self.inbound
                && claims.instance != live_channel.local_runtime_instance_id)
        {
            return Err(QueryFailure::Denied);
        }
        self.check_live().map_err(|_| QueryFailure::Denied)?;
        Ok(claims)
    }
}

pub(crate) type LiveChannelResolver =
    Arc<dyn Fn() -> Option<Arc<VerifiedPeerContext>> + Send + Sync>;

#[derive(Clone)]
pub(crate) struct InboundPermit {
    pub(crate) pin: RpcPin,
    pub(crate) authority_id: [u8; 32],
    state: Arc<RwLock<Option<Claims>>>,
    live_channel: LiveChannelResolver,
    query: Option<Query>,
    envelope_digest: [u8; 32],
    #[cfg(test)]
    test_issuer: Option<Arc<dyn Fn() -> Result<Claims, ()> + Send + Sync>>,
}
impl std::fmt::Debug for InboundPermit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InboundPermit")
            .field("generation", &self.pin.channel.channel_generation)
            .finish_non_exhaustive()
    }
}
impl InboundPermit {
    pub(crate) fn with_live_channel(mut self, resolver: LiveChannelResolver) -> Self {
        self.live_channel = resolver;
        self
    }
    fn live_context(&self) -> Option<Arc<VerifiedPeerContext>> {
        (self.live_channel)()
    }
    pub(crate) fn dedup_binding(&self) -> [u8; 32] {
        hash_bytes(
            &[
                self.authority_id.as_slice(),
                &self.envelope_digest,
                &channel(&self.pin.channel, true).encode_to_vec(),
            ]
            .concat(),
        )
    }
    pub(crate) fn current_pin(&self) -> Option<RpcPin> {
        let live_context = self.live_context()?;
        if let Some(q) = &self.query {
            q.check_live().ok()?;
        }
        let state = self.state.read().ok()?;
        let c = state.as_ref()?;
        let pin = RpcPin {
            channel: self.pin.channel.clone(),
            not_after_ms: c.not_after_ms,
        };
        pin.check(Some(live_context)).ok()?;
        Some(pin)
    }
    #[cfg(test)]
    pub(crate) fn for_test(pin: RpcPin) -> Self {
        let c = Claims {
            not_after_ms: pin.not_after_ms,
            ..Default::default()
        };
        let live_channel = pin.channel.clone();
        Self {
            pin,
            state: Arc::new(RwLock::new(Some(c))),
            authority_id: [0; 32],
            query: None,
            live_channel: Arc::new(move || Some(live_channel.clone())),
            envelope_digest: [0; 32],
            test_issuer: None,
        }
    }
    #[cfg(all(
        test,
        feature = "external-oci",
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    pub(crate) fn for_test_claims(
        pin: RpcPin,
        claims: Claims,
        envelope: &RpcEnvelope,
        issuer: Option<Arc<dyn Fn() -> Result<Claims, ()> + Send + Sync>>,
    ) -> Self {
        let live_channel = pin.channel.clone();
        Self {
            pin,
            authority_id: authority_id(&claims),
            state: Arc::new(RwLock::new(Some(claims))),
            live_channel: Arc::new(move || Some(live_channel.clone())),
            query: None,
            envelope_digest: hash_bytes(&envelope.encode_to_vec()),
            test_issuer: issuer,
        }
    }
    #[cfg(all(
        test,
        feature = "external-oci",
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    pub(crate) fn current_admission(&self) -> Option<Vec<u8>> {
        self.state
            .read()
            .ok()?
            .as_ref()
            .map(|claims| claims.admission.clone())
    }
    #[cfg(test)]
    pub(crate) fn for_test_renewable(
        pin: RpcPin,
        renew_step_ms: u64,
    ) -> (Self, Arc<std::sync::atomic::AtomicUsize>) {
        let now = now_ms();
        let c = Claims {
            issued_at_ms: now,
            not_after_ms: pin.not_after_ms,
            ..Default::default()
        };
        let state = Arc::new(RwLock::new(Some(c.clone())));
        let renewals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let state_for_issuer = state.clone();
        let renewals_for_issuer = renewals.clone();
        let issuer: Arc<dyn Fn() -> Result<Claims, ()> + Send + Sync> = Arc::new(move || {
            let old = state_for_issuer.read().unwrap().clone().ok_or(())?;
            renewals_for_issuer.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Claims {
                issued_at_ms: old.issued_at_ms + 1,
                not_after_ms: old.not_after_ms + renew_step_ms,
                ..old
            })
        });
        let live_channel = pin.channel.clone();
        let permit = Self {
            pin,
            authority_id: authority_id(&c),
            state,
            live_channel: Arc::new(move || Some(live_channel.clone())),
            query: None,
            envelope_digest: [0; 32],
            test_issuer: Some(issuer),
        };
        (permit, renewals)
    }
    pub(crate) fn retire(&self) {
        if let Ok(mut v) = self.state.write() {
            *v = None
        }
    }
    // Recheck the exact pinned channel while waiting or performing I/O. The
    // operation never inherits a replacement channel or a later deadline.
    async fn wait_live(&self, duration: Duration, expiry: tokio::time::Instant) -> bool {
        let deadline = tokio::time::Instant::now() + duration;
        loop {
            let Some(pin) = self.current_pin() else {
                return false;
            };
            let monotonic_remaining = expiry.saturating_duration_since(tokio::time::Instant::now());
            if monotonic_remaining.is_zero() {
                return false;
            }
            let remaining = Duration::from_millis(pin.not_after_ms.saturating_sub(now_ms()));
            let wait = deadline.saturating_duration_since(tokio::time::Instant::now());
            if wait.is_zero() {
                return true;
            }
            if remaining.is_zero() {
                return false;
            }
            timer::sleep(
                timer::ids::PEER_RPC_AUTHORIZATION_RECHECK,
                wait.min(remaining)
                    .min(monotonic_remaining)
                    .min(Duration::from_millis(100)),
            )
            .await;
        }
    }

    async fn issue_live<F: Future>(
        &self,
        future: F,
        expiry: tokio::time::Instant,
    ) -> Option<Result<F::Output, tokio::time::error::Elapsed>> {
        let pin = self.current_pin()?;
        let budget = Duration::from_millis(pin.not_after_ms.saturating_sub(now_ms()))
            .min(expiry.saturating_duration_since(tokio::time::Instant::now()));
        if budget.is_zero() {
            return None;
        }
        let request = timer::timeout(timer::ids::PEER_RPC_AUTHORIZATION_EXPIRY, budget, future);
        tokio::pin!(request);
        loop {
            let pin = self.current_pin()?;
            let remaining = Duration::from_millis(pin.not_after_ms.saturating_sub(now_ms()))
                .min(expiry.saturating_duration_since(tokio::time::Instant::now()));
            if remaining.is_zero() {
                return None;
            }
            tokio::select! {
                biased;
                _ = timer::sleep(timer::ids::PEER_RPC_AUTHORIZATION_RECHECK, remaining.min(Duration::from_millis(100))) => {}
                result = &mut request => {
                    self.current_pin()?;
                    if tokio::time::Instant::now() >= expiry {
                        return None;
                    }
                    return Some(result);
                }
            }
        }
    }

    pub(crate) async fn watch(&self) {
        #[cfg(test)]
        if let Some(issuer) = &self.test_issuer {
            self.watch_with(|| {
                let result = issuer().map_err(|()| QueryFailure::Denied);
                async move { result }
            })
            .await;
            return;
        }
        let Some(q) = &self.query else { return };
        self.watch_with(|| {
            let live = self.live_context();
            async move {
                let live = live.ok_or(QueryFailure::Denied)?;
                q.issue_on(&live).await
            }
        })
        .await;
    }

    async fn watch_with<I, F>(&self, mut issue: I)
    where
        I: FnMut() -> F,
        F: Future<Output = Result<Claims, QueryFailure>>,
    {
        let mut retry_delay = None;
        let Some(pin) = self.current_pin() else {
            return;
        };
        let Some(mut expiry) = tokio::time::Instant::now().checked_add(Duration::from_millis(
            pin.not_after_ms.saturating_sub(now_ms()),
        )) else {
            return;
        };
        loop {
            let Some(pin) = self.current_pin() else {
                return;
            };
            let remaining = pin.not_after_ms.saturating_sub(now_ms());
            if remaining == 0 {
                return;
            }
            let delay = retry_delay
                .unwrap_or_else(|| Duration::from_millis((remaining / 2).clamp(1, 1000)));
            if !self.wait_live(delay, expiry).await {
                return;
            }
            let c = match self.issue_live(issue(), expiry).await {
                Some(Ok(Ok(claims))) => claims,
                Some(Ok(Err(QueryFailure::Interrupted))) => {
                    retry_delay = Some(retry_delay.map_or(
                        Duration::from_secs(1),
                        |previous: Duration| {
                            previous.saturating_mul(2).min(Duration::from_secs(10))
                        },
                    ));
                    continue;
                }
                _ => return,
            };
            if authority_id(&c) != self.authority_id || self.current_pin().is_none() {
                return;
            }
            let Ok(mut state) = self.state.write() else {
                return;
            };
            let Some(old) = state.as_ref() else { return };
            if now_ms() >= old.not_after_ms
                || tokio::time::Instant::now() >= expiry
                || c.issued_at_ms < old.issued_at_ms
                || c.not_after_ms < old.not_after_ms
            {
                return;
            }
            let extended = c.not_after_ms > old.not_after_ms;
            let next_expiry = if extended {
                let Some(next) = tokio::time::Instant::now().checked_add(Duration::from_millis(
                    c.not_after_ms.saturating_sub(now_ms()),
                )) else {
                    return;
                };
                next
            } else {
                expiry
            };
            let next_retry = if extended {
                None
            } else {
                let remaining = c.not_after_ms.saturating_sub(now_ms());
                Some(Duration::from_millis((remaining / 2).clamp(250, 1000)))
            };
            *state = Some(c);
            expiry = next_expiry;
            retry_delay = next_retry;
        }
    }
}

tokio::task_local! {static INBOUND: InboundPermit;}

#[cfg(all(
    feature = "external-oci",
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(crate) fn measured_inbound(
    caller: &ActrId,
    service: &ActrId,
    envelope: &RpcEnvelope,
) -> ActrResult<(Claims, [u8; 32])> {
    INBOUND
        .try_with(|v| {
            let p = v.current_pin().ok_or_else(denied)?;
            if &p.channel.local_actr_id != service
                || &p.channel.peer_actr_id != caller
                || hash_bytes(&envelope.encode_to_vec()) != v.envelope_digest
            {
                return Err(denied());
            }
            let c = v
                .state
                .read()
                .map_err(|_| denied())?
                .clone()
                .ok_or_else(denied)?;
            if !c.measured || c.not_after_ms <= now_ms() {
                return Err(denied());
            }
            let scope = hash_bytes(
                &[
                    b"actrium/guest-rpc-scope/1".as_slice(),
                    &v.authority_id,
                    &channel(&p.channel, true).encode_to_vec(),
                ]
                .concat(),
            );
            Ok((c, scope))
        })
        .map_err(|_| denied())?
}

pub(crate) async fn dispatch<F, T>(permit: Option<InboundPermit>, f: F) -> ActrResult<T>
where
    F: Future<Output = ActrResult<T>>,
{
    let Some(v) = permit else { return f.await };
    v.current_pin().ok_or_else(denied)?;
    tokio::select! {
        biased;
        _=v.watch()=>{v.retire();Err(denied())}
        result=INBOUND.scope(v.clone(),f)=>{v.current_pin().ok_or_else(denied)?;result}
    }
}

impl RpcAuthority {
    async fn issue(
        &self,
        peer: &ActrId,
        env: &RpcEnvelope,
        ch: Arc<VerifiedPeerContext>,
        inbound: bool,
    ) -> ActrResult<(Query, Claims)> {
        let context = self.0.get().ok_or_else(denied)?.clone();
        let identity_generation = context
            .session_state
            .as_ref()
            .and_then(|s| s.generation_sync())
            .ok_or_else(denied)?;
        if *peer != ch.peer_actr_id
            || env.request_id.is_empty()
            || ch
                .peer_credential_expires_at_epoch_secs
                .saturating_mul(1000)
                <= now_ms()
        {
            return Err(denied());
        }
        // The private random salt prevents offline guessing of small RPC bodies.
        let invocation_digest = hash_bytes(&[fresh(), env.encode_to_vec()].concat()).to_vec();
        let template = Request {
            policy_digest: context.client.policy().map_err(|_| denied())?.to_vec(),
            profile_sequence: context.client.binding.profile_sequence,
            channel: Some(channel(&ch, inbound)),
            route: env.route_key.clone(),
            requester: ch.local_actr_id.to_string_repr(),
            invocation_digest,
            nonce: vec![],
        };
        let query = Query {
            context,
            channel: ch,
            template,
            identity_generation,
            inbound,
        };
        let claims = query.issue().await.map_err(|_| denied())?;
        Ok((query, claims))
    }
}

#[cfg(test)]
#[path = "rpc_gate_tests.rs"]
mod tests;
#[async_trait::async_trait]
impl OutboundRpcAuthorizer for RpcAuthority {
    fn requires_authorization(&self, _: &ActrId, _: &RpcEnvelope) -> bool {
        true
    }
    fn allows_unbound_stream(&self, _peer: &ActrId) -> bool {
        // Ordinary Verifier-enabled profiles allow unbound streams globally;
        // profiles with any `measured_rpc: true` package fail closed because
        // `ActrId` carries no `ActrType` field.
        self.0
            .get()
            .is_some_and(|ctx| ctx.client.binding.allow_unbound_streams)
    }
    async fn authorize(
        &self,
        target: &ActrId,
        env: &RpcEnvelope,
        ch: Arc<VerifiedPeerContext>,
    ) -> ActrResult<OutboundPermit> {
        let (_, c) = self.issue(target, env, ch.clone(), false).await?;
        Ok(OutboundPermit {
            pin: RpcPin {
                channel: ch,
                not_after_ms: c.not_after_ms,
            },
            authority_id: authority_id(&c),
        })
    }
    async fn authorize_inbound(
        &self,
        peer: &ActrId,
        env: &RpcEnvelope,
        ch: Arc<VerifiedPeerContext>,
    ) -> ActrResult<InboundPermit> {
        let (query, c) = self.issue(peer, env, ch.clone(), true).await?;
        Ok(InboundPermit {
            pin: RpcPin {
                channel: ch,
                not_after_ms: c.not_after_ms,
            },
            authority_id: authority_id(&c),
            state: Arc::new(RwLock::new(Some(c))),
            live_channel: Arc::new(|| None),
            query: Some(query),
            envelope_digest: hash_bytes(&env.encode_to_vec()),
            #[cfg(test)]
            test_issuer: None,
        })
    }
}
