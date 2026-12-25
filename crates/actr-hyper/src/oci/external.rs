//! Narrow OCI transport for an independently supervised Guest.
//!
//! The trusted host authenticates the socket peer, grants and caller.
//! A background Driver Task exclusively owns the Guest `UnixStream`, frame
//! serialization, and sequence allocation, exposing a cloneable `&self`
//! [`ExternalGuest`] handle to concurrent callers.
//!
//! Security invariants:
//! - Explicit global revocation (`SessionGate::close()`), transport EOF/I/O
//!   errors, protocol violations, and abandoned-invocation drain timeouts
//!   immediately close the Guest socket and fail all in-flight and subsequent
//!   calls.
//! - RuntimeAdmission renewal rotation (`A -> B`), renewal delays, or failed
//!   renewal attempts never cancel already-started in-flight compute or tear
//!   down the shared Guest socket; admitting new work and executing Host calls
//!   still require live SessionGate authorization, and reply delivery still
//!   requires a live authorized channel.
//! - Single-caller timeouts, outer Future cancellations, oversized single
//!   requests, and single-caller authorization failures never close the
//!   shared Guest socket.
//! - Late `InvokeResult` frames for abandoned invocations are discarded;
//!   late `HostRequest` frames for abandoned invocations are immediately
//!   answered with `HostResult(Err(PermissionDenied))` without touching any
//!   caller's `Context`.
use super::session::{SessionGate, denied};
use actr_protocol::{
    ActrError, ActrId, ActrResult, Direction, RpcEnvelope,
    oci::{self, Body, Frame, HostOperation, HostRequest, Invocation, InvocationKind},
    prost::Message as _,
    verifier::{now_ms, rpc::Claims},
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    future::Future,
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::UnixStream,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const HOST_CALL_BODY_LIMIT: usize = 64 * 1024;
const HOST_CALL_RESPONSE_LIMIT: usize = 256 * 1024;
const HOST_CALL_MAX_TIMEOUT: Duration = Duration::from_secs(30);
const HOST_CALL_DEADLINE_MARGIN_MIN: Duration = Duration::from_millis(50);
const HOST_CALL_DEADLINE_MARGIN_MAX: Duration = Duration::from_millis(500);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(35);
const COMMAND_QUEUE_CAPACITY: usize = 256;
const MAX_PENDING_QUEUE: usize = 1024;

const CLAIM_QUEUED: u8 = 0;
const CLAIM_SENT: u8 = 1;
const CLAIM_CANCELLED: u8 = 2;

/// Explicitly authorized outbound dependency binding for a detached OCI Guest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalDependencyGrant {
    pub target: ActrId,
    pub routes: BTreeSet<String>,
}

/// Cloneable handle to an independently supervised external OCI Guest.
#[derive(Clone)]
pub struct ExternalGuest {
    inner: Arc<ExternalGuestInner>,
}

struct ExternalGuestInner {
    service: ActrId,
    gate: Arc<SessionGate>,
    dependencies: BTreeMap<String, ExternalDependencyGrant>,
    max_inflight: usize,
    cmd_tx: mpsc::Sender<SubmitInvoke>,
    closed: Arc<AtomicBool>,
    closed_notify: CancellationToken,
    shutdown: CancellationToken,
}

impl Drop for ExternalGuestInner {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// Atomic 3-state ownership guard shared between a queued Caller and the Driver.
/// Guarantees that a cancelled/timed-out queued request can never be dispatched
/// after the Caller decides delivery did not occur.
struct CallerClaimGuard(Arc<AtomicU8>);

impl CallerClaimGuard {
    /// Attempt to cancel this invocation before Driver claims it for socket send.
    /// Returns `true` iff Caller won the race (Driver will never send it).
    fn cancel_if_unsent(&self) -> bool {
        match self.0.compare_exchange(
            CLAIM_QUEUED,
            CLAIM_CANCELLED,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => true,
            Err(current) => current == CLAIM_CANCELLED,
        }
    }
}

impl Drop for CallerClaimGuard {
    fn drop(&mut self) {
        let _ = self.0.compare_exchange(
            CLAIM_QUEUED,
            CLAIM_CANCELLED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

struct HostCallMessage {
    request: HostRequest,
    reply: oneshot::Sender<ActrResult<Vec<u8>>>,
}

struct SubmitInvoke {
    caller: ActrId,
    envelope: RpcEnvelope,
    request_id: String,
    expects_response: bool,
    measured_channel: [u8; 32],
    measured_until_ms: Arc<AtomicU64>,
    claim: Arc<AtomicU8>,
    reply_tx: oneshot::Sender<ActrResult<Vec<u8>>>,
    host_req_tx: mpsc::Sender<HostCallMessage>,
    caller_drop_rx: oneshot::Receiver<()>,
}

enum InflightState {
    Active {
        reply_tx: oneshot::Sender<ActrResult<Vec<u8>>>,
        host_req_tx: mpsc::Sender<HostCallMessage>,
    },
    Abandoned {
        drain_deadline: Instant,
    },
}

struct InflightEntry {
    token: Vec<u8>,
    active_host_requests: usize,
    abandoned_host_requests: usize,
    state: InflightState,
}

impl InflightEntry {
    fn mark_abandoned(&mut self, drain_timeout: Duration) {
        if matches!(self.state, InflightState::Active { .. }) {
            self.state = InflightState::Abandoned {
                drain_deadline: Instant::now() + drain_timeout,
            };
        }
    }
}

struct DriverCleanup {
    closed: Arc<AtomicBool>,
    driver_stop: CancellationToken,
    closed_notify: CancellationToken,
    reader_task: JoinHandle<()>,
    writer_task: JoinHandle<()>,
}

impl Drop for DriverCleanup {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        self.driver_stop.cancel();
        self.closed_notify.cancel();
        self.reader_task.abort();
        self.writer_task.abort();
    }
}

fn invalid() -> ActrError {
    ActrError::DecodeFailure("invalid external OCI exchange".into())
}

fn abandoned_host_error() -> ActrError {
    ActrError::PermissionDenied("OCI invocation is no longer active".into())
}

fn host_call_timeout(
    business_deadline: actr_framework::ReplyDeadline,
    requested_timeout_ms: i64,
) -> Option<Duration> {
    let remaining =
        business_deadline.saturating_duration_since(actr_framework::ReplyDeadline::now());
    let margin =
        (remaining / 4).clamp(HOST_CALL_DEADLINE_MARGIN_MIN, HOST_CALL_DEADLINE_MARGIN_MAX);
    let budget = remaining.checked_sub(margin)?.min(HOST_CALL_MAX_TIMEOUT);
    if budget.is_zero() {
        return None;
    }
    let requested = if requested_timeout_ms > 0 {
        Duration::from_millis(requested_timeout_ms as u64)
    } else {
        HOST_CALL_MAX_TIMEOUT
    };
    let effective = budget.min(requested);
    (!effective.is_zero()).then_some(effective)
}

async fn startup_exchange(
    stream: &mut UnixStream,
    session: &[u8],
    sequence: u64,
    body: Body,
    gate: &SessionGate,
    gate_revoked: &CancellationToken,
) -> ActrResult<Body> {
    if gate.is_closed() || gate_revoked.is_cancelled() {
        return Err(denied());
    }
    let request = Frame {
        session: session.to_vec(),
        sequence,
        body: Some(body),
    };
    let exchange =
        crate::timer::timeout(crate::timer::ids::OCI_EXTERNAL_IPC_IO, IO_TIMEOUT, async {
            oci::write_frame(stream, &request).await?;
            oci::read_frame(stream).await
        });
    tokio::pin!(exchange);
    let reply = tokio::select! {
        biased;
        _ = gate_revoked.cancelled() => return Err(denied()),
        result = &mut exchange => {
            result
                .map_err(|_| ActrError::TimedOut)?
                .map_err(|_| invalid())?
        }
    };
    if reply.session != request.session || reply.sequence != request.sequence {
        return Err(invalid());
    }
    reply.body.ok_or_else(invalid)
}

async fn startup_invoke(
    stream: &mut UnixStream,
    session: &[u8],
    sequence: u64,
    kind: InvocationKind,
    caller: ActrId,
    gate: &SessionGate,
    gate_revoked: &CancellationToken,
) -> ActrResult<Vec<u8>> {
    let frame = Body::Invoke(Invocation {
        kind: kind as i32,
        caller: Some(caller),
        envelope: None,
        token: Uuid::new_v4().as_bytes().to_vec(),
        request_id: sequence.to_string(),
        expects_response: true,
        observation: None,
        measured_channel: Vec::new(),
        measured_until_ms: 0,
    });
    match startup_exchange(stream, session, sequence, frame, gate, gate_revoked).await {
        Ok(Body::InvokeResult(reply)) if reply.outcome.is_some() => reply.into_actr_result(),
        Err(err @ ActrError::PermissionDenied(_)) => Err(err),
        _ => Err(invalid()),
    }
}

async fn execute_host_call(
    service: &ActrId,
    dependencies: &BTreeMap<String, ExternalDependencyGrant>,
    request: HostRequest,
    ctx: &impl actr_framework::Context,
    business_deadline: actr_framework::ReplyDeadline,
) -> ActrResult<Vec<u8>> {
    if request.payload.len() > HOST_CALL_BODY_LIMIT {
        return Err(ActrError::PermissionDenied(
            "OCI request exceeds the egress payload limit".into(),
        ));
    }
    let grant = dependencies
        .get(&request.alias)
        .ok_or_else(|| ActrError::PermissionDenied("unauthorized OCI dependency".into()))?;
    if grant.target == *service
        || grant.target.realm != service.realm
        || !grant.routes.contains(&request.route)
    {
        return Err(ActrError::PermissionDenied(
            "unauthorized OCI dependency route".into(),
        ));
    }
    let effective =
        host_call_timeout(business_deadline, request.timeout_ms).ok_or(ActrError::TimedOut)?;
    let timeout_ms = i64::try_from(effective.as_millis())
        .unwrap_or(i64::MAX)
        .max(1);
    let response = crate::timer::timeout(
        crate::timer::ids::OCI_EXTERNAL_HOST_CALL,
        effective,
        ctx.call_raw(
            &grant.target,
            &request.route,
            bytes::Bytes::from(request.payload),
            timeout_ms,
        ),
    )
    .await
    .map_err(|_| ActrError::TimedOut)??;
    if response.len() > HOST_CALL_RESPONSE_LIMIT {
        return Err(ActrError::PermissionDenied(
            "OCI Actr response exceeds its limit".into(),
        ));
    }
    Ok(response.to_vec())
}

impl ExternalGuest {
    /// Use the registered identity and the capabilities of the verified manifest.
    pub async fn start(
        stream: UnixStream,
        id: ActrId,
        capabilities: Vec<String>,
        gate: Arc<SessionGate>,
    ) -> ActrResult<Self> {
        Self::start_with_dependencies(stream, id, capabilities, gate, BTreeMap::new()).await
    }

    /// Use the registered identity, verified manifest capabilities, and bound dependency grants.
    pub async fn start_with_dependencies(
        stream: UnixStream,
        id: ActrId,
        capabilities: Vec<String>,
        gate: Arc<SessionGate>,
        dependencies: BTreeMap<String, ExternalDependencyGrant>,
    ) -> ActrResult<Self> {
        Self::start_with_options(
            stream,
            id,
            capabilities,
            gate,
            dependencies,
            oci::DEFAULT_MAX_INFLIGHT,
            DRAIN_TIMEOUT,
        )
        .await
    }

    async fn start_with_options(
        mut stream: UnixStream,
        id: ActrId,
        capabilities: Vec<String>,
        gate: Arc<SessionGate>,
        dependencies: BTreeMap<String, ExternalDependencyGrant>,
        offered_max_inflight: u32,
        drain_timeout: Duration,
    ) -> ActrResult<Self> {
        if !dependencies.is_empty() && !capabilities.iter().any(|cap| cap == "actr.call") {
            return Err(denied());
        }
        for grant in dependencies.values() {
            if grant.target == id || grant.target.realm != id.realm || grant.routes.is_empty() {
                return Err(denied());
            }
        }
        let gate_revoked = gate.revoked();
        if gate.is_closed() || gate_revoked.is_cancelled() {
            return Err(denied());
        }

        let token = Uuid::new_v4().as_bytes().to_vec();
        let hello = oci::Hello {
            major: oci::MAJOR,
            minor: oci::MINOR,
            actr: Some(id.clone()),
            capabilities: capabilities.clone(),
            max_inflight: offered_max_inflight,
        };
        let response = startup_exchange(
            &mut stream,
            &token,
            0,
            Body::Hello(hello),
            &gate,
            &gate_revoked,
        )
        .await?;
        let Body::HelloAck(ack) = response else {
            return Err(invalid());
        };
        if ack.major != oci::MAJOR
            || ack.minor != oci::MINOR
            || ack.capabilities != capabilities
            || ack.max_inflight > offered_max_inflight
        {
            return Err(invalid());
        }
        let max_inflight = if ack.max_inflight == 0 {
            1
        } else {
            ack.max_inflight as usize
        };

        let mut sequence: u64 = 1;
        for kind in [InvocationKind::Start, InvocationKind::Ready] {
            if !startup_invoke(
                &mut stream,
                &token,
                sequence,
                kind,
                id.clone(),
                &gate,
                &gate_revoked,
            )
            .await?
            .is_empty()
            {
                return Err(invalid());
            }
            sequence = sequence.checked_add(1).ok_or_else(invalid)?;
        }

        if gate.is_closed() || gate_revoked.is_cancelled() {
            return Err(denied());
        }

        let (cmd_tx, cmd_rx) = mpsc::channel(COMMAND_QUEUE_CAPACITY);
        let closed = Arc::new(AtomicBool::new(false));
        let closed_notify = CancellationToken::new();
        let shutdown = CancellationToken::new();

        tokio::spawn(run_driver(DriverConfig {
            stream,
            token,
            next_sequence: sequence,
            max_inflight,
            drain_timeout,
            gate: Arc::clone(&gate),
            gate_revoked,
            cmd_rx,
            closed: Arc::clone(&closed),
            closed_notify: closed_notify.clone(),
            shutdown: shutdown.clone(),
        }));

        Ok(Self {
            inner: Arc::new(ExternalGuestInner {
                service: id,
                gate,
                dependencies,
                max_inflight,
                cmd_tx,
                closed,
                closed_notify,
                shutdown,
            }),
        })
    }

    /// Negotiated maximum concurrent in-flight `Dispatch` invocations.
    pub fn max_inflight(&self) -> usize {
        self.inner.max_inflight
    }

    /// Completes once the underlying Guest transport permanently closes.
    pub async fn closed(&self) {
        self.inner.closed_notify.cancelled().await;
    }

    #[cfg(test)]
    pub(super) fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire) || self.inner.cmd_tx.is_closed()
    }

    /// Forward a peer call only after Hyper has authenticated the caller
    /// and applied the Service ACL. Derive the caller from the request context.
    pub async fn dispatch_authenticated(
        &self,
        envelope: RpcEnvelope,
        ctx: &impl actr_framework::Context,
    ) -> ActrResult<Vec<u8>> {
        self.dispatch_with_verifier(envelope, ctx, crate::verifier::measured_inbound)
            .await
    }

    // The verifier is private to this module. The public path always uses the
    // authenticated dispatch context; unit tests can inject controlled facts.
    async fn dispatch_with_verifier<F>(
        &self,
        envelope: RpcEnvelope,
        ctx: &impl actr_framework::Context,
        verify: F,
    ) -> ActrResult<Vec<u8>>
    where
        F: Fn(&ActrId, &ActrId, &RpcEnvelope) -> ActrResult<(Claims, [u8; 32])>,
    {
        let caller = ctx.caller_id().ok_or_else(denied)?;
        if ctx.self_id() != &self.inner.service
            || ctx.request_id() != envelope.request_id
            || caller.realm != self.inner.service.realm
            || caller == &self.inner.service
            || ActrId::from_string_repr(&caller.to_string_repr())
                .as_ref()
                .ok()
                != Some(caller)
        {
            return Err(denied());
        }
        let service = self.inner.service.clone();
        let (claims, binding) = verify(caller, &service, &envelope)?;
        let gate = Arc::clone(&self.inner.gate);
        let gate_revoked = gate.revoked();
        let mut permit = gate.begin(&envelope, &claims)?;
        if self.inner.closed.load(Ordering::Acquire) || self.inner.cmd_tx.is_closed() {
            return Err(ActrError::Unavailable(
                "external OCI Guest is closed".into(),
            ));
        }

        let time_limit = if envelope.direction == Some(Direction::Tell as i32) {
            Duration::from_secs(30)
        } else {
            Duration::from_millis(u64::try_from(envelope.timeout_ms).map_err(|_| denied())?)
        };
        let fallback = actr_framework::ReplyDeadline::now()
            .checked_add(time_limit)
            .ok_or_else(denied)?;
        let business_deadline = ctx
            .reply_deadline()
            .map_or(fallback, |deadline| std::cmp::min(deadline, fallback));
        let request = envelope.clone();
        let request_id = request.request_id.clone();
        let expects_response = envelope.direction != Some(Direction::Tell as i32);
        let measured_until = Arc::new(AtomicU64::new(claims.not_after_ms));

        let check_channel = |permit: &super::session::Permit| -> ActrResult<Claims> {
            if gate.is_closed() {
                return Err(denied());
            }
            let (fresh, scope) = verify(caller, &service, &request)?;
            if scope != binding
                || !permit.matches_stable_scope(&fresh)
                || fresh.not_after_ms <= now_ms()
            {
                return Err(denied());
            }
            measured_until.fetch_max(fresh.not_after_ms, Ordering::Relaxed);
            Ok(fresh)
        };

        // Reserve command-channel capacity without admitting new work past
        // SessionGate expiry, explicit revocation, or the business deadline.
        let cmd_permit = {
            let reserve = self.inner.cmd_tx.reserve();
            tokio::pin!(reserve);
            loop {
                let fresh = match check_channel(&permit) {
                    Ok(fresh) => fresh,
                    Err(_) => return Err(denied()),
                };
                let deadline = match gate.check_host_call(&mut permit, &fresh) {
                    Ok(deadline) => deadline,
                    Err(_) => return Err(denied()),
                };
                let auth_wait = Duration::from_millis(deadline.saturating_sub(now_ms()).min(100));
                if auth_wait.is_zero() {
                    return Err(denied());
                }
                let business_wait = business_deadline
                    .saturating_duration_since(actr_framework::ReplyDeadline::now());
                if business_wait.is_zero() {
                    return Err(ActrError::TimedOut);
                }
                let wait = auth_wait.min(business_wait);
                tokio::select! {
                    biased;
                    _ = gate_revoked.cancelled() => {
                        return Err(denied());
                    }
                    _ = crate::timer::sleep(crate::timer::ids::PEER_RPC_AUTHORIZATION_RECHECK, wait) => {}
                    res = &mut reserve => {
                        match res {
                            Ok(cmd_permit) => break cmd_permit,
                            Err(_) => {
                                if check_channel(&permit)
                                    .and_then(|fresh| gate.check_host_call(&mut permit, &fresh))
                                    .is_err()
                                {
                                    return Err(denied());
                                }
                                return Err(ActrError::Unavailable(
                                    "external OCI Guest is closed".into(),
                                ));
                            }
                        }
                    }
                }
            }
        };

        // Recheck admission authority and deadline one last time before handing
        // the invocation to Driver.
        if check_channel(&permit)
            .and_then(|fresh| gate.check_host_call(&mut permit, &fresh))
            .is_err()
        {
            return Err(denied());
        }
        if business_deadline <= actr_framework::ReplyDeadline::now() {
            return Err(ActrError::TimedOut);
        }

        let claim = Arc::new(AtomicU8::new(CLAIM_QUEUED));
        let claim_guard = CallerClaimGuard(Arc::clone(&claim));

        enum CallerExit {
            Reply(ActrResult<Vec<u8>>),
            TransportClosed,
            TimedOut,
            AuthWithdrawn,
        }

        let exit = {
            let (reply_tx, mut reply_rx) = oneshot::channel();
            let (host_req_tx, mut host_req_rx) = mpsc::channel(oci::MAX_HOST_REQUESTS);
            let (_caller_drop_tx, caller_drop_rx) = oneshot::channel();

            cmd_permit.send(SubmitInvoke {
                caller: caller.clone(),
                envelope,
                request_id: request_id.clone(),
                expects_response,
                measured_channel: binding,
                measured_until_ms: Arc::clone(&measured_until),
                claim,
                reply_tx,
                host_req_tx,
                caller_drop_rx,
            });

            let mut host_calls = FuturesUnordered::new();
            let mut host_req_open = true;
            loop {
                // Once started, an inference is never cancelled by SessionGate
                // renewal rotation or renewal delays. Only explicit revocation,
                // business deadline, or caller channel/scope loss terminates
                // this wait; Host calls separately enforce live SessionGate
                // authorization.
                let channel_deadline = match check_channel(&permit) {
                    Ok(fresh) => fresh.not_after_ms,
                    Err(_) => break CallerExit::AuthWithdrawn,
                };
                let channel_wait =
                    Duration::from_millis(channel_deadline.saturating_sub(now_ms()).min(100));
                if channel_wait.is_zero() {
                    break CallerExit::AuthWithdrawn;
                }
                let business_wait = business_deadline
                    .saturating_duration_since(actr_framework::ReplyDeadline::now());
                if business_wait.is_zero() {
                    break CallerExit::TimedOut;
                }
                let wait = channel_wait.min(business_wait);
                tokio::select! {
                    biased;
                    _ = gate_revoked.cancelled() => {
                        break CallerExit::AuthWithdrawn;
                    }
                    _ = crate::timer::sleep(crate::timer::ids::PEER_RPC_AUTHORIZATION_RECHECK, wait) => {}
                    Some((host_reply, call_result)) = host_calls.next(), if !host_calls.is_empty() => {
                        let host_reply: oneshot::Sender<ActrResult<Vec<u8>>> = host_reply;
                        let Ok(fresh) = check_channel(&permit) else {
                            break CallerExit::AuthWithdrawn;
                        };
                        if business_deadline <= actr_framework::ReplyDeadline::now() {
                            break CallerExit::TimedOut;
                        }
                        if gate.check_host_call(&mut permit, &fresh).is_err() {
                            if gate.is_closed() {
                                break CallerExit::AuthWithdrawn;
                            }
                            let _ = host_reply.send(Err(denied()));
                        } else {
                            let _ = host_reply.send(call_result);
                        }
                    }
                    msg = host_req_rx.recv(), if host_req_open => {
                        match msg {
                            Some(HostCallMessage { request: host_req, reply: host_reply }) => {
                                let Ok(fresh) = check_channel(&permit) else {
                                    break CallerExit::AuthWithdrawn;
                                };
                                if business_deadline <= actr_framework::ReplyDeadline::now() {
                                    break CallerExit::TimedOut;
                                }
                                if gate.check_host_call(&mut permit, &fresh).is_err() {
                                    if gate.is_closed() {
                                        break CallerExit::AuthWithdrawn;
                                    }
                                    let _ = host_reply.send(Err(denied()));
                                    continue;
                                }
                                let service_ref = &self.inner.service;
                                let deps_ref = &self.inner.dependencies;
                                host_calls.push(async move {
                                    let res = execute_host_call(
                                        service_ref,
                                        deps_ref,
                                        host_req,
                                        ctx,
                                        business_deadline,
                                    )
                                    .await;
                                    (host_reply, res)
                                });
                            }
                            None => host_req_open = false,
                        }
                    }
                    reply = &mut reply_rx => {
                        match reply {
                            Ok(guest_result) => {
                                if check_channel(&permit).is_err() {
                                    break CallerExit::AuthWithdrawn;
                                }
                                if business_deadline <= actr_framework::ReplyDeadline::now() {
                                    break CallerExit::TimedOut;
                                }
                                break CallerExit::Reply(guest_result);
                            }
                            Err(_) => {
                                if check_channel(&permit).is_err() {
                                    break CallerExit::AuthWithdrawn;
                                }
                                break CallerExit::TransportClosed;
                            }
                        }
                    }
                }
            }
        };

        // `reply_rx`, `host_req_rx`, `host_calls`, and `_caller_drop_tx` are all
        // dropped before resolving the atomic claim.
        match exit {
            CallerExit::Reply(reply) => reply,
            CallerExit::TimedOut => {
                if !claim_guard.cancel_if_unsent() {
                    Err(ActrError::DeliveryUncertain {
                        operation_id: request_id,
                        cause: "external OCI Guest did not respond before deadline".into(),
                    })
                } else {
                    Err(ActrError::TimedOut)
                }
            }
            CallerExit::AuthWithdrawn => {
                if !claim_guard.cancel_if_unsent() {
                    Err(ActrError::DeliveryUncertain {
                        operation_id: request_id,
                        cause: "external OCI authorization was withdrawn during delivery".into(),
                    })
                } else {
                    Err(denied())
                }
            }
            CallerExit::TransportClosed => {
                if !claim_guard.cancel_if_unsent() {
                    Err(ActrError::DeliveryUncertain {
                        operation_id: request_id,
                        cause: "external OCI Guest did not confirm delivery".into(),
                    })
                } else {
                    Err(ActrError::Unavailable(
                        "external OCI Guest is closed".into(),
                    ))
                }
            }
        }
    }
}

struct DriverConfig {
    stream: UnixStream,
    token: Vec<u8>,
    next_sequence: u64,
    max_inflight: usize,
    drain_timeout: Duration,
    gate: Arc<SessionGate>,
    gate_revoked: CancellationToken,
    cmd_rx: mpsc::Receiver<SubmitInvoke>,
    closed: Arc<AtomicBool>,
    closed_notify: CancellationToken,
    shutdown: CancellationToken,
}

type CallerClosedFut = Pin<Box<dyn Future<Output = u64> + Send>>;
type HostReplyFut = Pin<
    Box<
        dyn Future<
                Output = (
                    u64,
                    u64,
                    Result<ActrResult<Vec<u8>>, oneshot::error::RecvError>,
                ),
            > + Send,
    >,
>;

struct DriverState {
    token: Vec<u8>,
    next_sequence: u64,
    max_inflight: usize,
    drain_timeout: Duration,
    gate: Arc<SessionGate>,
    pending_writes: VecDeque<Frame>,
    max_pending_writes: usize,
    inflight: HashMap<u64, InflightEntry>,
    token_to_seq: HashMap<Vec<u8>, u64>,
    pending_queue: VecDeque<SubmitInvoke>,
    last_guest_sequence: u64,
    caller_closed: FuturesUnordered<CallerClosedFut>,
    pending_host_replies: FuturesUnordered<HostReplyFut>,
}

impl DriverState {
    fn enqueue_frame(&mut self, frame: Frame) -> bool {
        if self.pending_writes.len() >= self.max_pending_writes {
            return false;
        }
        self.pending_writes.push_back(frame);
        true
    }

    fn enqueue_host_result(&mut self, host_seq: u64, result: ActrResult<Vec<u8>>) -> bool {
        let mut frame = Frame {
            session: self.token.clone(),
            sequence: host_seq,
            body: Some(Body::HostResult(result.into())),
        };
        if frame.encoded_len() > oci::MAX_FRAME_BYTES {
            let fallback: ActrResult<Vec<u8>> = Err(ActrError::Internal(
                "OCI HostResult exceeds the IPC frame limit".into(),
            ));
            frame.body = Some(Body::HostResult(fallback.into()));
        }
        self.enqueue_frame(frame)
    }

    fn dispatch_pending(&mut self) -> bool {
        while self.inflight.len() < self.max_inflight
            && self.pending_writes.len() < self.max_pending_writes
        {
            let Some(item) = self.pending_queue.pop_front() else {
                break;
            };
            if item.claim.load(Ordering::Acquire) != CLAIM_QUEUED || item.reply_tx.is_closed() {
                continue;
            }
            if self.gate.is_closed() {
                return false;
            }
            if !self.gate.can_admit(now_ms()) {
                // Reject queued-not-yet-sent work when admission or report is
                // no longer open for new work, without closing the shared Guest
                // or interrupting already-started invocations.
                if item
                    .claim
                    .compare_exchange(
                        CLAIM_QUEUED,
                        CLAIM_CANCELLED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    let _ = item.reply_tx.send(Err(denied()));
                }
                continue;
            }
            let inv_seq = self.next_sequence;
            let Some(next) = self.next_sequence.checked_add(1) else {
                return false;
            };
            let inv_token = Uuid::new_v4().as_bytes().to_vec();
            let frame = Frame {
                session: self.token.clone(),
                sequence: inv_seq,
                body: Some(Body::Invoke(Invocation {
                    kind: InvocationKind::Dispatch as i32,
                    caller: Some(item.caller),
                    envelope: Some(item.envelope),
                    token: inv_token.clone(),
                    request_id: item.request_id,
                    expects_response: item.expects_response,
                    observation: None,
                    measured_channel: item.measured_channel.to_vec(),
                    measured_until_ms: item.measured_until_ms.load(Ordering::Acquire),
                })),
            };
            if frame.encoded_len() > oci::MAX_FRAME_BYTES {
                // Reject oversized requests locally without touching the Guest socket.
                let _ = item.reply_tx.send(Err(ActrError::InvalidArgument(
                    "OCI invocation exceeds the IPC frame limit".into(),
                )));
                continue;
            }
            // Atomically claim the queued invocation before enqueueing so a concurrently
            // exiting Caller can never observe `unsent` once we commit to sending.
            if item
                .claim
                .compare_exchange(
                    CLAIM_QUEUED,
                    CLAIM_SENT,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                continue;
            }
            self.next_sequence = next;
            if !self.enqueue_frame(frame) {
                return false;
            }
            self.token_to_seq.insert(inv_token.clone(), inv_seq);
            self.inflight.insert(
                inv_seq,
                InflightEntry {
                    token: inv_token,
                    active_host_requests: 0,
                    abandoned_host_requests: 0,
                    state: InflightState::Active {
                        reply_tx: item.reply_tx,
                        host_req_tx: item.host_req_tx,
                    },
                },
            );
            let drop_rx = item.caller_drop_rx;
            self.caller_closed.push(Box::pin(async move {
                let _ = drop_rx.await;
                inv_seq
            }));
        }
        true
    }

    fn handle_guest_frame(&mut self, frame: Frame) -> bool {
        if frame.session != self.token {
            return false;
        }
        let Some(body) = frame.body else {
            return false;
        };
        match body {
            Body::InvokeResult(result) if result.outcome.is_some() => {
                let Some(entry) = self.inflight.remove(&frame.sequence) else {
                    return false;
                };
                self.token_to_seq.remove(&entry.token);
                if let InflightState::Active { reply_tx, .. } = entry.state {
                    let _ = reply_tx.send(result.into_actr_result());
                }
                self.dispatch_pending()
            }
            Body::HostRequest(host_req) => {
                if frame.sequence <= self.last_guest_sequence {
                    return false;
                }
                self.last_guest_sequence = frame.sequence;
                if host_req.operation() != HostOperation::Call {
                    return false;
                }
                let Some(&inv_seq) = self.token_to_seq.get(&host_req.token) else {
                    return false;
                };
                let Some(entry) = self.inflight.get_mut(&inv_seq) else {
                    return false;
                };
                if let InflightState::Active { reply_tx, .. } = &entry.state
                    && reply_tx.is_closed()
                {
                    entry.mark_abandoned(self.drain_timeout);
                }
                let send_abandoned = match &entry.state {
                    InflightState::Abandoned { .. } => {
                        if entry.abandoned_host_requests >= oci::MAX_HOST_REQUESTS {
                            return false;
                        }
                        entry.abandoned_host_requests += 1;
                        true
                    }
                    InflightState::Active { host_req_tx, .. } => {
                        if entry.active_host_requests >= oci::MAX_HOST_REQUESTS {
                            return false;
                        }
                        let (reply_tx, reply_rx) = oneshot::channel();
                        match host_req_tx.try_send(HostCallMessage {
                            request: host_req,
                            reply: reply_tx,
                        }) {
                            Ok(()) => {
                                entry.active_host_requests += 1;
                                let host_seq = frame.sequence;
                                self.pending_host_replies.push(Box::pin(async move {
                                    (host_seq, inv_seq, reply_rx.await)
                                }));
                                false
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => {
                                entry.mark_abandoned(self.drain_timeout);
                                if entry.abandoned_host_requests >= oci::MAX_HOST_REQUESTS {
                                    return false;
                                }
                                entry.abandoned_host_requests += 1;
                                true
                            }
                            Err(mpsc::error::TrySendError::Full(_)) => {
                                return false;
                            }
                        }
                    }
                };
                if send_abandoned {
                    self.enqueue_host_result(frame.sequence, Err(abandoned_host_error()))
                } else {
                    true
                }
            }
            _ => false,
        }
    }

    fn nearest_drain_deadline(&self) -> Option<Instant> {
        self.inflight
            .values()
            .filter_map(|entry| match entry.state {
                InflightState::Abandoned { drain_deadline } => Some(drain_deadline),
                InflightState::Active { .. } => None,
            })
            .min()
    }
}

async fn run_driver(config: DriverConfig) {
    let DriverConfig {
        stream,
        token,
        next_sequence,
        max_inflight,
        drain_timeout,
        gate,
        gate_revoked,
        mut cmd_rx,
        closed,
        closed_notify,
        shutdown,
    } = config;

    let (mut read_half, mut write_half) = stream.into_split();
    let reader_cap = max_inflight
        .saturating_add(oci::MAX_HOST_REQUESTS)
        .saturating_add(8);
    let writer_cap = max_inflight
        .saturating_add(oci::MAX_HOST_REQUESTS.saturating_mul(2))
        .saturating_add(32);
    let max_pending_writes = max_inflight
        .saturating_mul(oci::MAX_HOST_REQUESTS.saturating_add(1))
        .saturating_add(64);
    let driver_stop = CancellationToken::new();

    let (reader_tx, mut reader_rx) = mpsc::channel::<io::Result<Frame>>(reader_cap);
    let reader_stop = driver_stop.clone();
    let reader_task = tokio::spawn(async move {
        loop {
            let frame = tokio::select! {
                biased;
                _ = reader_stop.cancelled() => break,
                frame = oci::read_frame(&mut read_half) => frame,
            };
            let stop = frame.is_err();
            if reader_tx.send(frame).await.is_err() || stop {
                break;
            }
        }
    });

    let (write_tx, mut write_rx) = mpsc::channel::<Frame>(writer_cap);
    let (write_err_tx, mut write_err_rx) = oneshot::channel::<()>();
    let writer_stop = driver_stop.clone();
    let writer_gate = Arc::clone(&gate);
    let writer_task = tokio::spawn(async move {
        loop {
            let frame = tokio::select! {
                biased;
                _ = writer_stop.cancelled() => break,
                frame = write_rx.recv() => match frame {
                    Some(frame) => frame,
                    None => break,
                },
            };
            if writer_stop.is_cancelled() || writer_gate.is_closed() {
                break;
            }
            let res = tokio::select! {
                biased;
                _ = writer_stop.cancelled() => break,
                res = crate::timer::timeout(
                    crate::timer::ids::OCI_EXTERNAL_IPC_IO,
                    IO_TIMEOUT,
                    oci::write_frame(&mut write_half, &frame),
                ) => res,
            };
            if !matches!(res, Ok(Ok(()))) {
                let _ = write_err_tx.send(());
                break;
            }
        }
    });

    // Declare `state` BEFORE `cleanup` so Rust drops `cleanup` (closing socket,
    // stopping writer/reader, and setting `closed = true`) BEFORE `state` drops
    // and wakes any waiting callers.
    let mut state = DriverState {
        token,
        next_sequence,
        max_inflight,
        drain_timeout,
        gate,
        pending_writes: VecDeque::new(),
        max_pending_writes,
        inflight: HashMap::new(),
        token_to_seq: HashMap::new(),
        pending_queue: VecDeque::new(),
        last_guest_sequence: 0,
        caller_closed: FuturesUnordered::new(),
        pending_host_replies: FuturesUnordered::new(),
    };

    let cleanup = DriverCleanup {
        closed,
        driver_stop,
        closed_notify,
        reader_task,
        writer_task,
    };

    loop {
        if state.gate.is_closed() || gate_revoked.is_cancelled() {
            break;
        }

        if state.pending_queue.len() >= MAX_PENDING_QUEUE {
            state.pending_queue.retain(|queued| {
                queued.claim.load(Ordering::Acquire) == CLAIM_QUEUED && !queued.reply_tx.is_closed()
            });
        }

        let drain_deadline = state.nearest_drain_deadline();
        if drain_deadline.is_some_and(|deadline| deadline <= Instant::now()) {
            break;
        }

        let drain_sleep = async {
            match drain_deadline {
                Some(deadline) => {
                    crate::timer::sleep_until(
                        crate::timer::ids::OCI_EXTERNAL_DRAIN_TIMEOUT,
                        deadline,
                    )
                    .await;
                }
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            _ = gate_revoked.cancelled() => break,
            _ = &mut write_err_rx => break,
            _ = drain_sleep => break,
            permit = write_tx.reserve(), if !state.pending_writes.is_empty() => {
                let Ok(permit) = permit else {
                    break;
                };
                if let Some(frame) = state.pending_writes.pop_front() {
                    permit.send(frame);
                }
                if !state.dispatch_pending() {
                    break;
                }
            }
            Some(inv_seq) = state.caller_closed.next(), if !state.caller_closed.is_empty() => {
                if let Some(entry) = state.inflight.get_mut(&inv_seq) {
                    entry.mark_abandoned(state.drain_timeout);
                }
            }
            Some((host_seq, inv_seq, outcome)) = state.pending_host_replies.next(), if !state.pending_host_replies.is_empty() && state.pending_writes.len() < state.max_pending_writes => {
                if let Some(entry) = state.inflight.get_mut(&inv_seq) {
                    entry.active_host_requests = entry.active_host_requests.saturating_sub(1);
                    let result = match outcome {
                        Ok(call_result) => call_result,
                        Err(_) => {
                            entry.mark_abandoned(state.drain_timeout);
                            Err(abandoned_host_error())
                        }
                    };
                    if !state.enqueue_host_result(host_seq, result) {
                        break;
                    }
                }
            }
            incoming = reader_rx.recv(), if state.pending_writes.len() < state.max_pending_writes => {
                let Some(Ok(frame)) = incoming else {
                    break;
                };
                if !state.handle_guest_frame(frame) {
                    break;
                }
            }
            cmd = cmd_rx.recv(), if state.pending_queue.len() < MAX_PENDING_QUEUE && state.pending_writes.len() < writer_cap => {
                let Some(submit) = cmd else {
                    break;
                };
                if submit.claim.load(Ordering::Acquire) != CLAIM_QUEUED
                    || submit.reply_tx.is_closed()
                {
                    continue;
                }
                if state.pending_queue.len() >= 64 {
                    state.pending_queue.retain(|queued| {
                        queued.claim.load(Ordering::Acquire) == CLAIM_QUEUED
                            && !queued.reply_tx.is_closed()
                    });
                }
                state.pending_queue.push_back(submit);
                if !state.dispatch_pending() {
                    break;
                }
            }
        }
    }

    drop(cleanup);
    cmd_rx.close();
}

#[cfg(test)]
#[path = "external_tests.rs"]
mod tests;
