//! Peer-side Actrium session client: connect over the verified Actr
//! channel, Attach, sign business calls, and maintain the lease.
//!
//! In the P2P model every node that participates in Actrium sessions also
//! hosts an `InMemorySessionService`; any such node can initiate an Attach to
//! another peer and become a caller. [`ActrRef::attach_actrium`] performs the
//! Attach exchange and returns an [`ActriumPeerSession`] whose calls carry
//! session metadata and HMAC proofs. Responses are verified by the shared
//! inbound guard before the pending caller is woken.
//!
//! v1 scope: a peer is both a Service (it receives Attach and runs a Guard)
//! and a caller (it can Attach to other peers). Service-originated business
//! calls and streams toward a caller are handled by the Service side, not
//! this module.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use actr_framework::{Context as _, Dest};
use actr_protocol::{
    ActrError, ActrId, ActrResult, DataChunk, Direction, MetadataEntry, PayloadType, RpcEnvelope,
    prost::Message as _,
};
use actrium_runtime::{
    AttachRequest, AttachResponse, BusinessRequest, DetachRequest, HeartbeatOutcome,
    HeartbeatRequest, LeaseMode, MessageKind, ProgramRelease, ResumeRequest, SessionSecret,
    TakeoverRequest, attach_request_digest, resume_digest, resume_proof, sign_attach_request,
    takeover_signing_bytes, verify_attach_response,
};
use bytes::Bytes;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tracing::Instrument;
use uuid::Uuid;

use super::metadata;
use super::service::{PendingCall, PendingCallGuard, Shared as PeerShared, TakeoverPayload};
use crate::actr_ref::ActrRef;
use crate::outbound::PeerGate;
use crate::transport::{ConnType, PeerTransport, RpcDeadline, VerifiedPeerContext};

const SESSION_RPC_TIMEOUT_MS: i64 = 30_000;
/// Resume runs before the next business request, which may race the verified
/// channel rebuild after a reconnect. Wait for that rebuild instead of failing
/// the request the moment the old channel disappears.
const CHANNEL_RECOVERY_TIMEOUT: Duration = Duration::from_secs(30);
const CHANNEL_RECOVERY_POLL: Duration = Duration::from_millis(200);
/// Open the lease-migration window this far ahead of the lease deadline. RTC
/// rotation starts `WEBRTC_CHANNEL_ROTATION_MARGIN_SECS` (60s) before the
/// channel credential expires, so the window has to open earlier for the
/// replacement to be authenticated when we look for it.
const LEASE_MIGRATION_LEAD_SECS: u64 = crate::wire::relay::CERTIFIED_IDENTITY_REFRESH_MARGIN_SECS;
const _: () = {
    assert!(LEASE_MIGRATION_LEAD_SECS > crate::wire::relay::WEBRTC_CHANNEL_ROTATION_MARGIN_SECS);
};
/// Re-check for the authenticated replacement inside the migration window.
const LEASE_MIGRATION_POLL: Duration = Duration::from_secs(1);

fn now_wall_duration() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn now_secs() -> u64 {
    now_wall_duration().as_secs()
}

/// Derive `(issued_at_epoch_secs, deadline_epoch_secs)` for a signed session
/// claim from the full-precision wall clock (`wall_since_epoch`) and the
/// caller's remaining monotonic budget (`remaining`).
///
/// `issued_at` floors to whole seconds so a synchronized receiver clock never
/// observes `issued_at > now`. `deadline` adds `remaining` at full precision
/// and rounds only the final timestamp up to the ceiling whole second:
/// `actrium-runtime` rejects when `deadline <= floor(arrival_wall)`, so ceiling
/// rounding is the tightest whole-second bound that never expires a valid
/// request or stream chunk ahead of its monotonic [`RpcDeadline`].
pub(crate) fn signed_wall_timing(wall_since_epoch: Duration, remaining: Duration) -> (u64, u64) {
    let issued_at = wall_since_epoch.as_secs();
    let wall_deadline = wall_since_epoch.saturating_add(remaining);
    let rounded_deadline = if wall_deadline.subsec_nanos() > 0 {
        wall_deadline.as_secs().saturating_add(1)
    } else {
        wall_deadline.as_secs()
    };
    (issued_at, rounded_deadline.max(issued_at.saturating_add(1)))
}

/// Everything the attaching peer declares for one Attach attempt.
/// Authority-bearing identity fields come from the verified channel and the
/// node's own Actr key, never from the Guest.
#[derive(Clone)]
pub struct ActriumAttachParams {
    pub program: ProgramRelease,
    pub package_digest: Vec<u8>,
    pub guest_digest: Vec<u8>,
    pub protocol_fingerprint: Vec<u8>,
    pub runtime: actrium_runtime::Runtime,
    pub requested_capabilities: Vec<String>,
}

/// Handles to the running node's outbound path plus the shared peer state.
pub(crate) struct PeerRuntime {
    gate: Arc<PeerGate>,
    transport: Arc<PeerTransport>,
    shared: Arc<PeerShared>,
}

impl PeerRuntime {
    pub(crate) fn new(
        gate: Arc<PeerGate>,
        transport: Arc<PeerTransport>,
        shared: Arc<PeerShared>,
    ) -> Self {
        Self {
            gate,
            transport,
            shared,
        }
    }

    /// Connect to the peer and return its verified channel context.
    async fn verified_context(
        &self,
        service: &ActrId,
        required: Option<ConnType>,
    ) -> ActrResult<(ConnType, Arc<VerifiedPeerContext>)> {
        let transport = self
            .transport
            .get_or_create_transport(&Dest::Peer(service.clone()))
            .await
            .map_err(|error| {
                ActrError::Unavailable(format!("Actrium peer connection failed: {error}"))
            })?;
        transport.verified_peer_context(required).await.ok_or_else(|| {
            ActrError::PermissionDenied(
                "the peer has no verified Actr channel; Actrium Attach requires mutual authentication"
                    .to_string(),
            )
        })
    }

    /// A rebuilt peer transport becomes usable asynchronously. Resume waits
    /// for that verified channel (bounded) so the request that triggered
    /// recovery is not rejected by the handshake still being in flight.
    async fn wait_for_verified_context(
        &self,
        service: &ActrId,
        required: Option<ConnType>,
    ) -> ActrResult<(ConnType, Arc<VerifiedPeerContext>)> {
        let deadline = tokio::time::Instant::now() + CHANNEL_RECOVERY_TIMEOUT;
        loop {
            match self.verified_context(service, required).await {
                Ok(channel) => return Ok(channel),
                Err(error)
                    if Self::channel_is_recovering(&error)
                        && tokio::time::Instant::now() < deadline =>
                {
                    crate::timer::sleep(
                        crate::timer::ids::ACTRIUM_SESSION_CHANNEL_RECOVERY,
                        CHANNEL_RECOVERY_POLL,
                    )
                    .await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn channel_is_recovering(error: &ActrError) -> bool {
        match error {
            ActrError::Unavailable(_) => true,
            ActrError::PermissionDenied(message) => message.contains("no verified Actr channel"),
            _ => false,
        }
    }
}

#[derive(Clone)]
struct SessionState {
    session_id: String,
    lease_epoch: u64,
    lease_mode: LeaseMode,
    secret: SessionSecret,
    channel: Arc<VerifiedPeerContext>,
    expires_at_epoch_secs: u64,
    recovery_required: bool,
}

/// One attached peer session. Clones share the same session state.
/// Dropping the last handle stops the heartbeat; the Service reclaims the
/// lease when it expires. Call [`ActriumPeerSession::detach`] to release it
/// immediately.
pub struct ActriumPeerSession {
    topology: Arc<crate::topology::Topology>,
    runtime: Arc<PeerRuntime>,
    service: ActrId,
    front_actr_id: String,
    service_actr_id: String,
    params: ActriumAttachParams,
    actr_signing_key: ed25519_dalek::SigningKey,
    state: Arc<Mutex<SessionState>>,
    session_transport: ConnType,
    lease_transition: Arc<Mutex<()>>,
    /// Coordinates signed business/stream message submission with session lease
    /// migration (`Resume` / `Takeover`): outbound messages hold a shared read
    /// guard from envelope signing until all wire fragments are submitted, so a
    /// concurrent `Resume` cannot advance the Service's expected `channel_id` /
    /// `lease_epoch` ahead of an in-flight fragmented request.
    submission_gate: Arc<tokio::sync::RwLock<()>>,
    heartbeat: Mutex<Option<JoinHandle<()>>>,
    lease_migration: Mutex<Option<JoinHandle<()>>>,
    otel_session: Option<crate::observability::OtelSessionGuard>,
    #[cfg(test)]
    wall_clock: Option<Arc<dyn Fn() -> Duration + Send + Sync>>,
}

#[derive(Clone)]
enum SessionGraph {
    Graph(Arc<crate::topology::Graph>),
    Standalone,
    MissingContext,
}

impl SessionGraph {
    fn from_result(result: ActrResult<Option<Arc<crate::topology::Graph>>>) -> Self {
        match result {
            Ok(Some(graph)) => Self::Graph(graph),
            Ok(None) => Self::Standalone,
            Err(_) => Self::MissingContext,
        }
    }

    fn resolve(&self) -> ActrResult<Option<Arc<crate::topology::Graph>>> {
        match self {
            Self::Graph(graph) => Ok(Some(graph.clone())),
            Self::Standalone => Ok(None),
            Self::MissingContext => Err(crate::topology::denied()),
        }
    }
}

/// Explicit forwarding handle that pins one originating topology snapshot to
/// an [`ActriumPeerSession`].
///
/// Moving or cloning this handle across `tokio::spawn`, queues, or deferred
/// reply tasks preserves the bound request or stream topology even when the
/// child task does not inherit task-local dispatch state. Standalone callers
/// outside any active invocation bind `Standalone` on unconstrained nodes (or
/// the local Front tab's current selection); unbound handles created on a
/// topology-constrained node fail closed with `PermissionDenied`.
#[derive(Clone)]
pub struct ScopedActriumPeerSession {
    session: Arc<ActriumPeerSession>,
    graph: SessionGraph,
}

impl ScopedActriumPeerSession {
    /// Underlying peer session handle.
    pub fn session(&self) -> &Arc<ActriumPeerSession> {
        &self.session
    }

    /// Run `fut` under this handle's pinned topology scope so nested calls on
    /// the underlying [`ActriumPeerSession`] inherit it across `tokio::spawn`.
    pub fn scope<F: std::future::Future>(
        &self,
        fut: F,
    ) -> impl std::future::Future<Output = F::Output> + use<F> {
        let binding = match &self.graph {
            SessionGraph::Graph(graph) => self.session.topology.invocation(Some(graph.clone())),
            SessionGraph::Standalone => self.session.topology.invocation(None),
            SessionGraph::MissingContext => None,
        };
        crate::topology::INVOCATION_GRAPH.scope(binding, fut)
    }

    /// Make a session-signed request carrying the explicitly bound topology.
    pub async fn call(
        &self,
        route: &str,
        capability: &str,
        payload: Vec<u8>,
        timeout: Duration,
    ) -> ActrResult<Vec<u8>> {
        let graph = self.graph.resolve()?;
        self.session
            .call_with_graph(route, capability, payload, timeout, graph)
            .await
    }

    /// Fire-and-forget tell carrying the explicitly bound topology.
    pub async fn tell(&self, route: &str, capability: &str, payload: Vec<u8>) -> ActrResult<()> {
        let graph = self.graph.resolve()?;
        self.session
            .tell_with_graph(route, capability, payload, graph)
            .await
    }

    /// Send a session stream chunk carrying the explicitly bound topology.
    pub async fn send_data_chunk(
        &self,
        route: &str,
        capability: &str,
        chunk: DataChunk,
        payload_type: PayloadType,
        timeout: Duration,
    ) -> ActrResult<()> {
        let graph = self.graph.resolve()?;
        self.session
            .send_data_chunk_with_graph(route, capability, chunk, payload_type, timeout, graph)
            .await
    }
}

impl ActriumPeerSession {
    /// Bind this session explicitly to the topology snapshot carried by `ctx`.
    ///
    /// Use this when forwarding across `tokio::spawn`, queues, or deferred
    /// replies where task-local dispatch state is not inherited. Contexts
    /// belonging to a different node cannot supply a topology or standalone
    /// exemption and fail closed when this node is topology-constrained.
    pub fn for_context<C: actr_framework::Context>(
        self: &Arc<Self>,
        ctx: &C,
    ) -> ScopedActriumPeerSession {
        let result =
            match (ctx as &dyn std::any::Any).downcast_ref::<crate::context::RuntimeContext>() {
                Some(runtime_ctx) => runtime_ctx.session_graph_for(&self.topology),
                None => self.topology.resolve_session_graph(),
            };
        ScopedActriumPeerSession {
            session: Arc::clone(self),
            graph: SessionGraph::from_result(result),
        }
    }

    /// Capture the active invocation's topology snapshot into an explicit
    /// forwarding handle that can cross `tokio::spawn` or queues.
    ///
    /// Standalone callers on unconstrained nodes capture standalone semantics
    /// (or the local Front tab's current selection if bound). Calling this
    /// outside an invocation on a topology-constrained node fails closed with
    /// `PermissionDenied` when an operation is executed.
    pub fn for_invocation(self: &Arc<Self>) -> ScopedActriumPeerSession {
        ScopedActriumPeerSession {
            session: Arc::clone(self),
            graph: SessionGraph::from_result(self.topology.resolve_session_graph()),
        }
    }

    pub async fn session_id(&self) -> String {
        self.state.lock().await.session_id.clone()
    }

    pub async fn lease_epoch(&self) -> u64 {
        self.state.lock().await.lease_epoch
    }

    pub async fn lease_mode(&self) -> LeaseMode {
        self.state.lock().await.lease_mode
    }

    fn wall_now(&self) -> Duration {
        #[cfg(test)]
        if let Some(clock) = &self.wall_clock {
            return clock();
        }
        now_wall_duration()
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn for_signing_test(
        topology: Arc<crate::topology::Topology>,
        runtime: Arc<PeerRuntime>,
        service: ActrId,
        front_actr_id: String,
        params: ActriumAttachParams,
        actr_signing_key: ed25519_dalek::SigningKey,
        session_id: String,
        lease_epoch: u64,
        secret: SessionSecret,
        channel: Arc<VerifiedPeerContext>,
        expires_at_epoch_secs: u64,
        wall_clock: Arc<dyn Fn() -> Duration + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(Self {
            topology,
            runtime,
            service_actr_id: service.to_string_repr(),
            service,
            front_actr_id,
            params,
            actr_signing_key,
            state: Arc::new(Mutex::new(SessionState {
                session_id,
                lease_epoch,
                lease_mode: LeaseMode::Exclusive,
                secret,
                channel,
                expires_at_epoch_secs,
                recovery_required: false,
            })),
            session_transport: ConnType::WebSocket,
            lease_transition: Arc::new(Mutex::new(())),
            submission_gate: Arc::new(tokio::sync::RwLock::new(())),
            heartbeat: Mutex::new(None),
            lease_migration: Mutex::new(None),
            otel_session: None,
            wall_clock: Some(wall_clock),
        })
    }

    #[cfg(test)]
    pub(crate) fn submission_gate_for_test(&self) -> &Arc<tokio::sync::RwLock<()>> {
        &self.submission_gate
    }

    #[cfg(test)]
    pub(crate) async fn business_envelope_for_test(
        &self,
        route: &str,
        capability: &str,
        payload: Vec<u8>,
        deadline: RpcDeadline,
    ) -> ActrResult<(
        RpcEnvelope,
        PendingCall,
        Arc<VerifiedPeerContext>,
        tokio::sync::OwnedRwLockReadGuard<()>,
    )> {
        self.business_envelope_with_graph(
            route,
            capability,
            MessageKind::Request,
            payload,
            deadline,
            None,
            &tracing::Span::current(),
        )
        .await
    }

    #[cfg(feature = "test-utils")]
    pub async fn lease_expiry_for_test(&self) -> u64 {
        self.state.lock().await.expires_at_epoch_secs
    }

    fn envelope(method: &str, payload: Vec<u8>) -> ActrResult<RpcEnvelope> {
        Ok(RpcEnvelope {
            request_id: Uuid::new_v4().to_string(),
            route_key: format!("actrium.session.v1.SessionRegistry.{method}"),
            direction: Some(Direction::Request as i32),
            payload: Some(Bytes::from(payload)),
            timeout_ms: SESSION_RPC_TIMEOUT_MS,
            ..Default::default()
        })
    }

    async fn session_rpc<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        request: &Req,
        channel: &Arc<VerifiedPeerContext>,
    ) -> ActrResult<Resp> {
        let payload = serde_json::to_vec(request)
            .map_err(|error| ActrError::Internal(format!("session encoding failed: {error}")))?;
        let response = self.session_rpc_bytes(method, payload, channel).await?;
        serde_json::from_slice(&response)
            .map_err(|error| ActrError::Internal(format!("invalid session response: {error}")))
    }

    async fn session_rpc_bytes(
        &self,
        method: &str,
        payload: Vec<u8>,
        channel: &Arc<VerifiedPeerContext>,
    ) -> ActrResult<Bytes> {
        let mut envelope = Self::envelope(method, payload)?;
        envelope.metadata.push(MetadataEntry {
            key: metadata::CHANNEL_ID.into(),
            value: channel.channel_id.clone(),
        });
        #[cfg(feature = "opentelemetry")]
        crate::wire::webrtc::trace::inject_span_context_to_rpc(
            &tracing::Span::current(),
            &mut envelope,
        );
        let deadline = RpcDeadline::from_timeout_ms(envelope.timeout_ms)?;
        self.runtime
            .gate
            .send_request_on_verified_channel(&self.service, envelope, deadline, channel.clone())
            .await
    }

    fn attach_request(&self, channel: &VerifiedPeerContext) -> AttachRequest {
        AttachRequest {
            attach_id: Uuid::new_v4().to_string(),
            front_actr_id: self.front_actr_id.clone(),
            service_actr_id: self.service_actr_id.clone(),
            channel_id: channel.channel_id.clone(),
            channel_transcript_digest: channel.transcript_digest.clone(),
            program: self.params.program.clone(),
            package_digest: self.params.package_digest.clone(),
            guest_digest: self.params.guest_digest.clone(),
            runtime: self.params.runtime.clone(),
            protocol_fingerprint: self.params.protocol_fingerprint.clone(),
            tab_session_nonce: rand::random::<[u8; 32]>().to_vec(),
            requested_lease: LeaseMode::Unspecified,
            requested_capabilities: self.params.requested_capabilities.clone(),
            challenge_response: Vec::new(),
        }
    }

    fn verify_attach_or_resume_response(
        expected_service_actr_id: &str,
        response: &AttachResponse,
        request_digest: &[u8],
        channel: &VerifiedPeerContext,
    ) -> ActrResult<SessionSecret> {
        verify_attach_response(response, request_digest, &channel.peer_actr_public_key)
            .map_err(|error| ActrError::PermissionDenied(error.to_string()))?;
        if response.service.actr_id != expected_service_actr_id {
            return Err(ActrError::PermissionDenied(
                "AttachResponse names a different Service".to_string(),
            ));
        }
        let secret: [u8; 32] = response.session_secret.as_slice().try_into().map_err(|_| {
            ActrError::PermissionDenied("AttachResponse carries no valid session secret".into())
        })?;
        Ok(SessionSecret::from_bytes(secret))
    }

    fn verify_response(
        &self,
        response: &AttachResponse,
        request_digest: &[u8],
        channel: &VerifiedPeerContext,
    ) -> ActrResult<SessionSecret> {
        Self::verify_attach_or_resume_response(
            &self.service_actr_id,
            response,
            request_digest,
            channel,
        )
    }

    fn response_expiry(response: &AttachResponse, channel: &VerifiedPeerContext) -> u64 {
        response
            .lease
            .expires_at_epoch_secs
            .min(response.privacy.expires_at_epoch_secs)
            .min(channel.peer_credential_expires_at_epoch_secs)
    }

    fn expired_session_error() -> ActrError {
        ActrError::PermissionDenied(
            "actrium.session/v1:SessionExpired:the local session requires a fresh Attach"
                .to_string(),
        )
    }

    fn ensure_usable(state: &SessionState, now: u64) -> ActrResult<()> {
        if state.recovery_required || now >= state.expires_at_epoch_secs {
            Err(Self::expired_session_error())
        } else {
            Ok(())
        }
    }

    async fn start_heartbeat(self: &Arc<Self>, interval_ms: u32) {
        let interval = Duration::from_millis(u64::from(interval_ms.max(1)));
        let weak = Arc::downgrade(self);
        let handle = crate::observability::spawn_otel_scoped(async move {
            let mut interval =
                crate::timer::interval(crate::timer::ids::ACTRIUM_SESSION_HEARTBEAT, interval);
            // The first tick fires immediately; skip it so the lease is
            // renewed on the Service-granted cadence, not at Attach time.
            interval.tick().await;
            loop {
                interval.tick().await;
                let Some(session) = weak.upgrade() else {
                    break;
                };
                let _ = session.sync_in_channel_rotation().await;
                let (request, channel) = {
                    let state = session.state.lock().await;
                    (
                        HeartbeatRequest {
                            session_id: state.session_id.clone(),
                            lease_epoch: state.lease_epoch,
                        },
                        state.channel.clone(),
                    )
                };
                match session
                    .session_rpc::<_, HeartbeatOutcome>("Heartbeat", &request, &channel)
                    .await
                {
                    Ok(outcome) => {
                        let mut state = session.state.lock().await;
                        if state.session_id == request.session_id
                            && state.lease_epoch == outcome.lease_epoch
                        {
                            state.expires_at_epoch_secs = outcome
                                .lease_expires_at_epoch_secs
                                .min(outcome.credential_expires_at_epoch_secs);
                        }
                    }
                    Err(error) => {
                        let message = error.to_string();
                        tracing::warn!(error = %message, "Actrium session heartbeat failed");
                        if message.contains("ChannelExpired") {
                            match session.resume().await {
                                Ok(()) => continue,
                                Err(error) => {
                                    tracing::warn!(error = %error, "Actrium session rollover failed");
                                }
                            }
                        }
                        if message.contains("SessionExpired")
                            || message.contains("SessionEpochMismatch")
                            || message.contains("ChannelExpired")
                        {
                            let mut state = session.state.lock().await;
                            if state.session_id == request.session_id
                                && state.lease_epoch == request.lease_epoch
                            {
                                state.recovery_required = true;
                            }
                            break;
                        }
                    }
                }
            }
        });
        *self.heartbeat.lock().await = Some(handle);
    }

    /// If the physical transport has already rotated its channel certificate
    /// in-place ahead of the background migration poll, migrate the session
    /// lease immediately so newly signed requests bind the current `channel_id`
    /// and `lease_epoch`.
    async fn sync_in_channel_rotation(&self) -> ActrResult<()> {
        let current_channel = self.state.lock().await.channel.clone();
        if let Ok((_, live)) = self
            .runtime
            .verified_context(&self.service, Some(self.session_transport))
            .await
            && live != current_channel
            && live.is_same_or_in_channel_rotation_of(&current_channel)
        {
            self.resume().await?;
        }
        Ok(())
    }

    /// Lock a consistent `(SessionState, OwnedRwLockReadGuard)` snapshot for
    /// signing and submitting one outbound session message, bounded by the
    /// caller's absolute `deadline`. Holding the read guard until wire
    /// submission completes prevents `Resume` from migrating the Service lease
    /// past `state.channel` while fragments of this signed message are still
    /// entering the wire.
    async fn lock_state_for_submission(
        &self,
        deadline: RpcDeadline,
    ) -> ActrResult<(SessionState, tokio::sync::OwnedRwLockReadGuard<()>)> {
        deadline.ensure_remaining()?;
        crate::timer::timeout_at(
            crate::timer::ids::PEER_REQUEST_DEADLINE,
            deadline.instant(),
            async {
                loop {
                    self.sync_in_channel_rotation().await?;
                    let guard = self.submission_gate.clone().read_owned().await;
                    let state = self.state.lock().await.clone();
                    Self::ensure_usable(&state, self.wall_now().as_secs())?;
                    if let Ok((_, live)) = self
                        .runtime
                        .verified_context(&self.service, Some(self.session_transport))
                        .await
                        && live != state.channel
                        && live.is_same_or_in_channel_rotation_of(&state.channel)
                    {
                        drop(guard);
                        self.resume().await?;
                        continue;
                    }
                    return Ok((state, guard));
                }
            },
        )
        .await
        .map_err(|_| ActrError::TimedOut)?
    }

    #[allow(clippy::too_many_arguments)]
    async fn business_envelope_with_graph(
        &self,
        route: &str,
        capability: &str,
        kind: MessageKind,
        payload: Vec<u8>,
        deadline: RpcDeadline,
        graph: Option<Arc<crate::topology::Graph>>,
        span: &tracing::Span,
    ) -> ActrResult<(
        RpcEnvelope,
        PendingCall,
        Arc<VerifiedPeerContext>,
        tokio::sync::OwnedRwLockReadGuard<()>,
    )> {
        let (state, submission_guard) = self.lock_state_for_submission(deadline).await?;
        deadline.ensure_remaining()?;
        let remaining = deadline
            .instant()
            .saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(ActrError::TimedOut);
        }
        let effective_ttl = match kind {
            MessageKind::Request => remaining,
            MessageKind::Tell => remaining.min(Duration::from_secs(1)),
            _ => unreachable!("only Request and Tell use business_envelope"),
        };
        let wall_now = self.wall_now();
        let (issued_at, signed_deadline) = signed_wall_timing(wall_now, effective_ttl);
        Self::ensure_usable(&state, issued_at)?;
        if let Some(graph) = graph.as_deref() {
            self.topology
                .authorize_outbound(graph, &state.channel.peer_actr_type, false)?;
        }
        let mut request = BusinessRequest {
            session_id: state.session_id,
            lease_epoch: state.lease_epoch,
            service_actr_id: self.service_actr_id.clone(),
            channel_id: state.channel.channel_id.clone(),
            route: route.to_string(),
            capability: capability.to_string(),
            request_id: Uuid::new_v4().to_string(),
            issued_at,
            deadline: signed_deadline,
            kind,
            idempotency_key: None,
            payload: payload.clone(),
            proof: Vec::new(),
        };
        request.sign(&state.secret);
        let mut metadata = business_metadata(&request);
        crate::topology::stamp(&mut metadata, graph.as_deref(), None);
        if matches!(kind, MessageKind::Request) {
            self.topology.remember_call(
                &self.service,
                &request.request_id,
                graph,
                deadline.instant(),
            );
        }
        let pending = PendingCall {
            request: request.clone(),
            secret: state.secret,
        };
        let wire_timeout_ms = match kind {
            MessageKind::Request => remaining.as_millis().max(1).min(i64::MAX as u128) as i64,
            _ => 0,
        };
        #[cfg_attr(not(feature = "opentelemetry"), allow(unused_mut))]
        let mut envelope = RpcEnvelope {
            request_id: request.request_id,
            route_key: route.to_string(),
            direction: Some(match kind {
                MessageKind::Request => Direction::Request as i32,
                MessageKind::Tell => Direction::Tell as i32,
                _ => unreachable!("only Request and Tell use business_envelope"),
            }),
            payload: Some(Bytes::from(payload)),
            timeout_ms: wire_timeout_ms,
            metadata,
            ..Default::default()
        };
        #[cfg(feature = "opentelemetry")]
        crate::wire::webrtc::trace::inject_span_context_to_rpc(span, &mut envelope);
        #[cfg(not(feature = "opentelemetry"))]
        let _ = span;
        Ok((envelope, pending, state.channel, submission_guard))
    }

    async fn call_with_graph(
        self: &Arc<Self>,
        route: &str,
        capability: &str,
        payload: Vec<u8>,
        timeout: Duration,
        graph: Option<Arc<crate::topology::Graph>>,
    ) -> ActrResult<Vec<u8>> {
        crate::observability::scope_otel_session(self.otel_session.as_ref(), async move {
            let span = tracing::info_span!(
                "ActriumPeerSession.call",
                front_actr_id = %self.front_actr_id,
                service_actr_id = %self.service_actr_id,
                route = %route,
                capability = %capability,
            );
            let span_for_envelope = span.clone();
            async move {
                let timeout_ms =
                    i64::try_from(timeout.as_millis().min(i64::MAX as u128)).unwrap_or(i64::MAX);
                let deadline = RpcDeadline::from_timeout_ms(timeout_ms)?;
                let (envelope, pending, channel, submission_guard) = self
                    .business_envelope_with_graph(
                        route,
                        capability,
                        MessageKind::Request,
                        payload,
                        deadline,
                        graph,
                        &span_for_envelope,
                    )
                    .await?;
                let request_id = envelope.request_id.clone();
                let _pending =
                    PendingCallGuard::new(self.runtime.shared.clone(), request_id, pending);
                self.runtime
                    .gate
                    .send_request_on_verified_channel_with_on_submitted(
                        &self.service,
                        envelope,
                        deadline,
                        channel,
                        Some(Box::new(move || drop(submission_guard))),
                    )
                    .await
                    .map(|bytes| bytes.to_vec())
            }
            .instrument(span)
            .await
        })
        .await
    }

    async fn tell_with_graph(
        &self,
        route: &str,
        capability: &str,
        payload: Vec<u8>,
        graph: Option<Arc<crate::topology::Graph>>,
    ) -> ActrResult<()> {
        crate::observability::scope_otel_session(self.otel_session.as_ref(), async move {
            let span = tracing::info_span!(
                "ActriumPeerSession.tell",
                front_actr_id = %self.front_actr_id,
                service_actr_id = %self.service_actr_id,
                route = %route,
                capability = %capability,
            );
            let span_for_envelope = span.clone();
            async move {
                let deadline = RpcDeadline::from_duration(Duration::from_secs(30));
                let (envelope, _pending, _channel, _submission_guard) = self
                    .business_envelope_with_graph(
                        route,
                        capability,
                        MessageKind::Tell,
                        payload,
                        deadline,
                        graph,
                        &span_for_envelope,
                    )
                    .await?;
                self.runtime
                    .gate
                    .send_tell_with_type_until(
                        &self.service,
                        PayloadType::RpcReliable,
                        envelope,
                        deadline,
                    )
                    .await
            }
            .instrument(span)
            .await
        })
        .await
    }

    pub(crate) async fn prepare_data_chunk_with_graph(
        &self,
        route: &str,
        capability: &str,
        mut chunk: DataChunk,
        deadline: RpcDeadline,
        graph: Option<Arc<crate::topology::Graph>>,
    ) -> ActrResult<(DataChunk, tokio::sync::OwnedRwLockReadGuard<()>)> {
        let (state, submission_guard) = self.lock_state_for_submission(deadline).await?;
        deadline.ensure_remaining()?;
        let remaining = deadline
            .instant()
            .saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(ActrError::TimedOut);
        }
        let wall_now = self.wall_now();
        let (issued_at, signed_deadline) = signed_wall_timing(wall_now, remaining);
        Self::ensure_usable(&state, issued_at)?;
        if let Some(graph) = graph.as_deref() {
            self.topology
                .authorize_outbound(graph, &state.channel.peer_actr_type, false)?;
        }
        let request_id = format!("{}:{}", chunk.stream_id, chunk.sequence);
        let mut request = BusinessRequest {
            session_id: state.session_id,
            lease_epoch: state.lease_epoch,
            service_actr_id: self.service_actr_id.clone(),
            channel_id: state.channel.channel_id.clone(),
            route: route.to_string(),
            capability: capability.to_string(),
            request_id,
            issued_at,
            deadline: signed_deadline,
            kind: MessageKind::StreamChunk,
            idempotency_key: None,
            payload: chunk.payload.to_vec(),
            proof: Vec::new(),
        };
        request.sign(&state.secret);

        chunk.metadata.retain(|entry| {
            !matches!(
                entry.key.as_str(),
                metadata::SESSION_ID
                    | metadata::LEASE_EPOCH
                    | metadata::SERVICE_ACTR_ID
                    | metadata::CHANNEL_ID
                    | metadata::CAPABILITY
                    | metadata::ROUTE
                    | metadata::ISSUED_AT
                    | metadata::DEADLINE
                    | metadata::IDEMPOTENCY_KEY
                    | metadata::PROOF
            )
        });
        crate::topology::stamp(&mut chunk.metadata, graph.as_deref(), None);
        chunk.metadata.extend(business_metadata(&request));
        chunk.metadata.push(MetadataEntry {
            key: metadata::ROUTE.to_string(),
            value: route.to_string(),
        });
        Ok((chunk, submission_guard))
    }

    async fn send_data_chunk_with_graph(
        &self,
        route: &str,
        capability: &str,
        chunk: DataChunk,
        payload_type: PayloadType,
        timeout: Duration,
        graph: Option<Arc<crate::topology::Graph>>,
    ) -> ActrResult<()> {
        let deadline = RpcDeadline::from_duration(timeout);
        let (chunk, _submission_guard) = self
            .prepare_data_chunk_with_graph(route, capability, chunk, deadline, graph)
            .await?;
        let stream_id = chunk.stream_id.clone();
        let operation_id = format!("{stream_id}#{}", chunk.sequence);
        self.runtime
            .gate
            .send_data_chunk_until(
                &self.service,
                payload_type,
                &stream_id,
                Bytes::from(chunk.encode_to_vec()),
                deadline,
                &operation_id,
            )
            .await
    }

    /// Call a peer Service route with a session-signed request. The response
    /// proof is verified by the shared inbound guard before this future resolves.
    ///
    /// When forwarding from a spawned child task on a topology-constrained
    /// node, callers must bind the originating request topology explicitly via
    /// [`Self::for_context`] or [`Self::for_invocation`]; unbound calls fail
    /// closed with `PermissionDenied` instead of degrading to standalone traffic.
    pub async fn call(
        self: &Arc<Self>,
        route: &str,
        capability: &str,
        payload: Vec<u8>,
        timeout: Duration,
    ) -> ActrResult<Vec<u8>> {
        let graph = self.topology.resolve_session_graph()?;
        self.call_with_graph(route, capability, payload, timeout, graph)
            .await
    }

    /// Fire-and-forget tell with a session-signed request. No response proof
    /// exists for tells; the Service enforces the same Guard admission.
    ///
    /// When forwarding from a spawned child task on a topology-constrained
    /// node, callers must bind the originating request topology explicitly via
    /// [`Self::for_context`] or [`Self::for_invocation`]; unbound tells fail
    /// closed with `PermissionDenied` instead of degrading to standalone traffic.
    pub async fn tell(&self, route: &str, capability: &str, payload: Vec<u8>) -> ActrResult<()> {
        let graph = self.topology.resolve_session_graph()?;
        self.tell_with_graph(route, capability, payload, graph)
            .await
    }

    /// Send a stream chunk to this session's Service. Session metadata is
    /// generated by the Host and replaces any caller-supplied proof fields;
    /// the signed route and sequence are the same values checked by the Guard.
    ///
    /// When forwarding from a spawned child task on a topology-constrained
    /// node, callers must bind the originating request topology explicitly via
    /// [`Self::for_context`] or [`Self::for_invocation`]; unbound chunks fail
    /// closed with `PermissionDenied` instead of degrading to standalone traffic.
    pub async fn send_data_chunk(
        &self,
        route: &str,
        capability: &str,
        chunk: DataChunk,
        payload_type: PayloadType,
        timeout: Duration,
    ) -> ActrResult<()> {
        let graph = self.topology.resolve_session_graph()?;
        self.send_data_chunk_with_graph(route, capability, chunk, payload_type, timeout, graph)
            .await
    }

    /// Resume the lease over a freshly authenticated channel after a
    /// reconnect. No-op when the current channel generation is unchanged.
    pub async fn resume(&self) -> ActrResult<()> {
        Self::ensure_usable(&self.state.lock().await.clone(), now_secs())?;
        // Wait for the replacement *outside* the lease transition. This can
        // take the whole recovery window, and `detach` must not queue behind a
        // background migration while it does.
        let (_, initial_channel) = self
            .runtime
            .wait_for_verified_context(&self.service, Some(self.session_transport))
            .await?;
        let transition = self.lease_transition.clone().lock_owned().await;
        // Wait for any in-flight signed session messages bound to the previous
        // channel to finish submitting their wire fragments before sending
        // `Resume` so `Resume` never overtakes them on `RpcReliable`.
        let submission_barrier = self.submission_gate.clone().write_owned().await;
        // Execute the `Resume` RPC and local state update inside a non-aborted
        // task so a short-deadline caller timing out while waiting on
        // `lock_state_for_submission` never cancels a half-applied `Resume`.
        let runtime = self.runtime.clone();
        let service = self.service.clone();
        let service_actr_id = self.service_actr_id.clone();
        let session_transport = self.session_transport;
        let state_cell = self.state.clone();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        crate::observability::spawn_otel_scoped(async move {
            let _transition = transition;
            let _submission_barrier = submission_barrier;
            let result: ActrResult<()> = async {
                let channel = runtime
                    .verified_context(&service, Some(session_transport))
                    .await
                    .map_or(initial_channel, |(_, current)| current);
                // Revalidate now that both barriers are held: the lease may have
                // expired, or already moved onto this channel, during the wait.
                let previous = state_cell.lock().await.clone();
                Self::ensure_usable(&previous, now_secs())?;
                if previous.channel == channel {
                    return Ok(());
                }
                let mut request = ResumeRequest {
                    session_id: previous.session_id,
                    lease_epoch: previous.lease_epoch,
                    channel_id: channel.channel_id.clone(),
                    channel_transcript_digest: channel.transcript_digest.clone(),
                    session_proof: Vec::new(),
                };
                request.session_proof = resume_proof(previous.secret.as_bytes(), &request);
                let payload = serde_json::to_vec(&request).map_err(|error| {
                    ActrError::Internal(format!("session encoding failed: {error}"))
                })?;
                let mut envelope = Self::envelope("Resume", payload)?;
                envelope.metadata.push(MetadataEntry {
                    key: metadata::CHANNEL_ID.into(),
                    value: channel.channel_id.clone(),
                });
                let rpc_deadline = RpcDeadline::from_timeout_ms(envelope.timeout_ms)?;
                let raw = runtime
                    .gate
                    .send_request_on_verified_channel(
                        &service,
                        envelope,
                        rpc_deadline,
                        channel.clone(),
                    )
                    .await?;
                let response: AttachResponse = serde_json::from_slice(&raw).map_err(|error| {
                    ActrError::Internal(format!("invalid session response: {error}"))
                })?;
                let secret = Self::verify_attach_or_resume_response(
                    &service_actr_id,
                    &response,
                    &resume_digest(&request),
                    &channel,
                )?;
                if previous.lease_mode != LeaseMode::Unspecified
                    && response.lease.mode != previous.lease_mode
                {
                    return Err(ActrError::PermissionDenied(
                        "Resume response changed the session lease mode".to_string(),
                    ));
                }
                *state_cell.lock().await = SessionState {
                    session_id: response.session_id.clone(),
                    lease_epoch: response.lease_epoch,
                    lease_mode: response.lease.mode,
                    secret,
                    channel: channel.clone(),
                    expires_at_epoch_secs: Self::response_expiry(&response, &channel),
                    recovery_required: false,
                };
                Ok(())
            }
            .await;
            let _ = done_tx.send(result);
        });
        done_rx
            .await
            .map_err(|_| ActrError::Internal("session resume task cancelled".into()))?
    }

    /// Take over another peer's exclusive lease. The caller must be
    /// authorized by the Service's takeover policy; the proof binds the old
    /// lease to the complete new Attach request.
    pub async fn takeover(self: &Arc<Self>, session_id: &str, lease_epoch: u64) -> ActrResult<()> {
        let _transition = self.lease_transition.lock().await;
        let _submission_barrier = self.submission_gate.write().await;
        let (_, channel) = self
            .runtime
            .wait_for_verified_context(&self.service, Some(self.session_transport))
            .await?;
        let mut attach = self.attach_request(&channel);
        sign_attach_request(&mut attach, &self.actr_signing_key);
        let request_digest = attach_request_digest(&attach);
        let mut takeover = TakeoverRequest {
            session_id: session_id.to_string(),
            lease_epoch,
            requesting_front_actr_id: self.front_actr_id.clone(),
            takeover_proof: Vec::new(),
        };
        use ed25519_dalek::Signer as _;
        takeover.takeover_proof = self
            .actr_signing_key
            .sign(&takeover_signing_bytes(&takeover, &attach))
            .to_bytes()
            .to_vec();
        let response: AttachResponse = self
            .session_rpc("Takeover", &TakeoverPayload { takeover, attach }, &channel)
            .await?;
        let secret = self.verify_response(&response, &request_digest, &channel)?;
        *self.state.lock().await = SessionState {
            session_id: response.session_id.clone(),
            lease_epoch: response.lease_epoch,
            lease_mode: response.lease.mode,
            secret,
            channel: channel.clone(),
            expires_at_epoch_secs: Self::response_expiry(&response, &channel),
            recovery_required: false,
        };
        self.restart_heartbeat(response.lease.heartbeat_interval_ms)
            .await;
        Ok(())
    }

    async fn restart_heartbeat(self: &Arc<Self>, interval_ms: u32) {
        if let Some(handle) = self.heartbeat.lock().await.take() {
            handle.abort();
        }
        self.start_heartbeat(interval_ms).await;
    }

    /// Move the lease onto the authenticated replacement channel *before* the
    /// old one expires, rather than waiting for a heartbeat to come back with
    /// `ChannelExpired`.
    ///
    /// The heartbeat alone cannot guarantee this: with a 300-second
    /// certificate, rotation starts around second 240, and a 180-second
    /// heartbeat would only notice the retired channel around second 360 — by
    /// which time the old lease has expired and `resume` refuses it, forcing a
    /// fresh Attach. `resume` is a no-op while the channel is unchanged, so
    /// polling inside this window costs nothing until there is a replacement
    /// to migrate to.
    /// One migration attempt inside the window. Waiting for the replacement
    /// needs only the runtime and the peer identity, and neither owns the
    /// lease, so a caller dropping the last session handle during that wait
    /// abandons the lease instead of having this worker extend it once the
    /// replacement authenticates. Returns false once the session is gone.
    async fn migrate_lease_when_ready(
        weak: &std::sync::Weak<Self>,
        runtime: &Arc<PeerRuntime>,
        service: &ActrId,
        transport: ConnType,
    ) -> bool {
        let replacement = runtime
            .wait_for_verified_context(service, Some(transport))
            .await;
        let Some(session) = weak.upgrade() else {
            return false;
        };
        if replacement.is_ok() {
            if let Err(error) = session.resume().await {
                tracing::debug!(error = %error, "Actrium lease migration is not ready yet");
            }
        }
        true
    }

    async fn start_lease_migration(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let runtime = self.runtime.clone();
        let service = self.service.clone();
        let transport = self.session_transport;
        let handle = crate::observability::spawn_otel_scoped(async move {
            loop {
                // Hold the session only for this state read. Neither the
                // timer wait nor the channel recovery wait below may keep it
                // alive after the caller dropped its last handle.
                let (expires_at, recovery_required) = {
                    let Some(session) = weak.upgrade() else {
                        break;
                    };
                    let state = session.state.lock().await;
                    (state.expires_at_epoch_secs, state.recovery_required)
                };
                if recovery_required {
                    // The heartbeat gave up on this session; the caller
                    // re-Attaches instead of migrating a dead lease.
                    return;
                }
                let now = now_secs();
                let window_opens_at = expires_at.saturating_sub(LEASE_MIGRATION_LEAD_SECS);
                let delay = if now >= expires_at {
                    // Expired but not yet abandoned: the heartbeat's recovery
                    // path owns the deadline, so just re-check shortly.
                    LEASE_MIGRATION_POLL
                } else if now < window_opens_at {
                    Duration::from_secs(window_opens_at - now)
                } else {
                    // Inside the window: migrate as soon as the replacement
                    // authenticates, whatever the heartbeat interval is.
                    if !Self::migrate_lease_when_ready(&weak, &runtime, &service, transport).await {
                        break;
                    }
                    LEASE_MIGRATION_POLL
                };
                crate::timer::sleep(crate::timer::ids::ACTRIUM_SESSION_LEASE_MIGRATION, delay)
                    .await;
            }
        });
        *self.lease_migration.lock().await = Some(handle);
    }

    /// Release the lease immediately and stop the heartbeat.
    pub async fn detach(&self) -> ActrResult<()> {
        let _ = self.sync_in_channel_rotation().await;
        let _transition = self.lease_transition.lock().await;
        let _submission_barrier = self.submission_gate.write().await;
        let (request, channel) = {
            let state = self.state.lock().await;
            (
                DetachRequest {
                    session_id: state.session_id.clone(),
                    lease_epoch: state.lease_epoch,
                },
                state.channel.clone(),
            )
        };
        let payload = serde_json::to_vec(&request)
            .map_err(|error| ActrError::Internal(format!("session encoding failed: {error}")))?;
        self.session_rpc_bytes("Detach", payload, &channel).await?;
        self.state.lock().await.recovery_required = true;
        if let Some(handle) = self.heartbeat.lock().await.take() {
            handle.abort();
        }
        if let Some(handle) = self.lease_migration.lock().await.take() {
            handle.abort();
        }
        Ok(())
    }
}

impl ActrRef {
    /// Unregister a local stream callback.
    pub async fn unregister_stream(&self, stream_id: &str) -> ActrResult<()> {
        self.app_context().await.unregister_stream(stream_id).await
    }

    /// Attach over the preferred verified Actr channel. The session keeps
    /// its selected transport when resuming after a reconnect.
    /// Requires `Node<Attached>::with_actrium_service` before registration.
    pub async fn attach_actrium(
        &self,
        service: &ActrId,
        params: ActriumAttachParams,
    ) -> ActrResult<Arc<ActriumPeerSession>> {
        self.attach_actrium_on_transport(service, params, None)
            .await
    }

    /// Attach over an authenticated WebRTC connection (direct ICE or TURN).
    /// Resume and takeover on this session also require a verified WebRTC wire.
    pub async fn attach_actrium_over_webrtc(
        &self,
        service: &ActrId,
        params: ActriumAttachParams,
    ) -> ActrResult<Arc<ActriumPeerSession>> {
        self.attach_actrium_on_transport(service, params, Some(ConnType::WebRTC))
            .await
    }

    async fn attach_actrium_on_transport(
        &self,
        service: &ActrId,
        params: ActriumAttachParams,
        required_transport: Option<ConnType>,
    ) -> ActrResult<Arc<ActriumPeerSession>> {
        crate::observability::scope_otel_session(
            self.shared.otel_session.as_ref(),
            Box::pin(async move {
                let runtime = self.shared.peer_runtime.clone().ok_or_else(|| {
                    ActrError::InvalidArgument(
                        "the node is not configured for Actrium sessions; call with_actrium_service before registration"
                            .to_string(),
                    )
                })?;
                let (session_transport, channel) = runtime
                    .wait_for_verified_context(service, required_transport)
                    .await?;
                let actr_signing_key = ed25519_dalek::SigningKey::from_bytes(
                    &self.shared.actr_signer.signing_key_bytes(),
                );
                let session = Arc::new(ActriumPeerSession {
                    topology: self
                        .shared
                        .bootstrap_ctx_builder
                        .data_chunk_registry
                        .topology
                        .clone(),
                    runtime,
                    service: service.clone(),
                    front_actr_id: self.actr_id().to_string_repr(),
                    service_actr_id: service.to_string_repr(),
                    params,
                    actr_signing_key,
                    state: Arc::new(Mutex::new(SessionState {
                        session_id: String::new(),
                        lease_epoch: 0,
                        lease_mode: LeaseMode::Unspecified,
                        secret: SessionSecret::from_bytes([0; 32]),
                        channel: channel.clone(),
                        expires_at_epoch_secs: u64::MAX,
                        recovery_required: false,
                    })),
                    session_transport,
                    lease_transition: Arc::new(Mutex::new(())),
                    submission_gate: Arc::new(tokio::sync::RwLock::new(())),
                    heartbeat: Mutex::new(None),
                    lease_migration: Mutex::new(None),
                    otel_session: self.shared.otel_session.clone(),
                    #[cfg(test)]
                    wall_clock: None,
                });
                let mut attach = session.attach_request(&channel);
                sign_attach_request(&mut attach, &session.actr_signing_key);
                let response: AttachResponse =
                    session.session_rpc("Attach", &attach, &channel).await?;
                let secret =
                    session.verify_response(&response, &attach_request_digest(&attach), &channel)?;
                *session.state.lock().await = SessionState {
                    session_id: response.session_id.clone(),
                    lease_epoch: response.lease_epoch,
                    lease_mode: response.lease.mode,
                    secret,
                    channel: channel.clone(),
                    expires_at_epoch_secs: ActriumPeerSession::response_expiry(&response, &channel),
                    recovery_required: false,
                };
                session
                    .start_heartbeat(response.lease.heartbeat_interval_ms)
                    .await;
                session.start_lease_migration().await;
                Ok(session)
            }),
        )
        .await
    }
}

pub(crate) fn business_metadata(request: &BusinessRequest) -> Vec<MetadataEntry> {
    let mut entries = vec![
        (metadata::SESSION_ID, request.session_id.clone()),
        (metadata::LEASE_EPOCH, request.lease_epoch.to_string()),
        (metadata::SERVICE_ACTR_ID, request.service_actr_id.clone()),
        (metadata::CHANNEL_ID, request.channel_id.clone()),
        (metadata::CAPABILITY, request.capability.clone()),
        (metadata::ISSUED_AT, request.issued_at.to_string()),
        (metadata::DEADLINE, request.deadline.to_string()),
        (metadata::PROOF, hex::encode(&request.proof)),
    ]
    .into_iter()
    .map(|(key, value)| MetadataEntry {
        key: key.to_string(),
        value,
    })
    .collect::<Vec<_>>();
    if let Some(key) = &request.idempotency_key {
        entries.push(MetadataEntry {
            key: metadata::IDEMPOTENCY_KEY.to_string(),
            value: key.clone(),
        });
    }
    entries
}
