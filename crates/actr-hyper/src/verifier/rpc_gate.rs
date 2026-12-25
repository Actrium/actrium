//! Authorization is requested separately at each end of an authenticated wire.
//! Nothing from the RPC payload or caller-supplied headers selects the trust root.
use super::{Client, identity_with};
use crate::{
    issuer_client::{ActrKeySigner, FileActrKeySigner},
    lifecycle::{CredentialState, session_state::SessionState},
    outbound::OutboundRpcAuthorizer,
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
    #[allow(dead_code)]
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
struct SessionLiveness {
    session_state: Option<SessionState>,
    identity_generation: u64,
    shutdown_token: CancellationToken,
}

impl SessionLiveness {
    fn is_live(&self) -> bool {
        !self.shutdown_token.is_cancelled()
            && self
                .session_state
                .as_ref()
                .and_then(|v| v.generation_sync())
                == Some(self.identity_generation)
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
    session: Option<SessionLiveness>,
    envelope_digest: [u8; 32],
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
    #[cfg(test)]
    pub(crate) fn with_liveness(mut self, live: Arc<dyn Fn() -> bool + Send + Sync>) -> Self {
        let channel = self.pin.channel.clone();
        self.live_channel = Arc::new(move || live().then(|| channel.clone()));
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
        if !live_context.is_same_or_in_channel_rotation_of(&self.pin.channel) {
            return None;
        }
        if let Some(session) = &self.session
            && !session.is_live()
        {
            return None;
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
            session: None,
            live_channel: Arc::new(move || Some(live_channel.clone())),
            envelope_digest: [0; 32],
        }
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn retire(&self) {
        if let Ok(mut v) = self.state.write() {
            *v = None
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
    let result = INBOUND.scope(v.clone(), f).await;
    v.current_pin().ok_or_else(denied)?;
    result
}

impl RpcAuthority {
    async fn issue(
        &self,
        peer: &ActrId,
        env: &RpcEnvelope,
        ch: Arc<VerifiedPeerContext>,
        inbound: bool,
    ) -> ActrResult<(Claims, SessionLiveness)> {
        let context = self.0.get().ok_or_else(denied)?.clone();
        let identity_generation = context
            .session_state
            .as_ref()
            .and_then(|s| s.generation_sync())
            .ok_or_else(denied)?;
        let session = SessionLiveness {
            session_state: context.session_state.clone(),
            identity_generation,
            shutdown_token: context.shutdown_token.clone(),
        };
        if !session.is_live()
            || *peer != ch.peer_actr_id
            || env.request_id.is_empty()
            || ch
                .peer_credential_expires_at_epoch_secs
                .saturating_mul(1000)
                <= now_ms()
        {
            return Err(denied());
        }
        let id = identity_with(context.session_state.as_ref(), context.actr_signer.as_ref())
            .await
            .map_err(|_| denied())?;
        // The private random salt prevents offline guessing of small RPC bodies.
        let invocation_digest = hash_bytes(&[fresh(), env.encode_to_vec()].concat()).to_vec();
        let request = Request {
            policy_digest: context.client.policy().map_err(|_| denied())?.to_vec(),
            profile_sequence: context.client.binding.profile_sequence,
            channel: Some(channel(&ch, inbound)),
            route: env.route_key.clone(),
            requester: ch.local_actr_id.to_string_repr(),
            invocation_digest,
            nonce: fresh(),
        };
        request.validate().map_err(|_| denied())?;
        if id.id != request.requester
            || id.generation != identity_generation
            || ch.local_actr_public_key != context.actr_signer.public_key()
            || ch.local_runtime_instance_id != crate::process_runtime_instance_id()
        {
            return Err(denied());
        }
        let grant: Grant = context
            .client
            .send_with(
                context.session_state.as_ref(),
                context.actr_signer.as_ref(),
                &id,
                PATH,
                request.clone(),
            )
            .await
            .map_err(|_| denied())?;
        let now = now_ms();
        let mut claims = grant
            .verify(&context.client.binding.config, &request, now)
            .map_err(|_| denied())?
            .clone();
        claims.not_after_ms = claims
            .not_after_ms
            .min(id.claims.expires_at.saturating_mul(1000))
            .min(
                ch.peer_credential_expires_at_epoch_secs
                    .saturating_mul(1000),
            );
        if claims.not_after_ms <= now
            || (claims.measured && inbound && claims.instance != ch.local_runtime_instance_id)
            || !session.is_live()
        {
            return Err(denied());
        }
        Ok((claims, session))
    }
}

#[cfg(test)]
#[path = "rpc_gate_tests.rs"]
mod tests;
#[async_trait::async_trait]
impl OutboundRpcAuthorizer for RpcAuthority {
    fn requires_authorization(&self, _: &ActrId, _: &RpcEnvelope) -> bool {
        self.0
            .get()
            .is_none_or(|ctx| ctx.client.binding.requires_rpc_authorization())
    }
    fn requires_outbound_authorization(
        &self,
        _: &ActrId,
        _: &RpcEnvelope,
        channel: &VerifiedPeerContext,
    ) -> bool {
        self.0.get().is_none_or(|ctx| {
            ctx.client
                .binding
                .requires_rpc_authorization_for(&channel.peer_actr_type)
        })
    }
    fn requires_inbound_authorization(
        &self,
        _: &ActrId,
        _: &RpcEnvelope,
        local_actr_type: &actr_protocol::ActrType,
    ) -> bool {
        self.0.get().is_none_or(|ctx| {
            ctx.client
                .binding
                .requires_rpc_authorization_for(local_actr_type)
        })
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
        let (c, _) = self.issue(target, env, ch.clone(), false).await?;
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
        let (c, session) = self.issue(peer, env, ch.clone(), true).await?;
        Ok(InboundPermit {
            pin: RpcPin {
                channel: ch,
                not_after_ms: c.not_after_ms,
            },
            authority_id: authority_id(&c),
            state: Arc::new(RwLock::new(Some(c))),
            live_channel: Arc::new(|| None),
            session: Some(session),
            envelope_digest: hash_bytes(&env.encode_to_vec()),
        })
    }
}
