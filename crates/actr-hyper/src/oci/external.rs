//! Narrow OCI transport for an independently supervised Guest.
//!
//! The trusted host authenticates the socket peer, grants and caller.
//! Authorization withdrawal, protocol violations, and transport I/O errors
//! irrevocably close the socket. A single business-deadline timeout keeps the
//! persistent frame reader intact, advances the invocation sequence, and
//! tracks the expired invocation so late frames cannot poison later calls.
//! Pending timed-out invocations are drained before another Invoke is sent so
//! the Guest's single-slot incoming queue cannot overflow. Cancelled dispatches
//! use the same cleanup at frame boundaries while authorization remains valid.
use super::session::{Permit, SessionGate, denied};
use actr_protocol::{
    ActrError, ActrId, ActrResult, Direction, RpcEnvelope,
    oci::{self, Body, Frame, HostOperation, HostRequest, Invocation, InvocationKind},
    verifier::{now_ms, rpc::Claims},
};
use futures_util::FutureExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{UnixStream, unix::OwnedWriteHalf},
    sync::mpsc,
    task::JoinHandle,
    time::timeout,
};
use uuid::Uuid;

const HOST_CALL_BODY_LIMIT: usize = 64 * 1024;
const HOST_CALL_RESPONSE_LIMIT: usize = 256 * 1024;
const HOST_CALL_MAX_TIMEOUT: Duration = Duration::from_secs(30);
const HOST_CALL_DEADLINE_MARGIN_MIN: Duration = Duration::from_millis(50);
const HOST_CALL_DEADLINE_MARGIN_MAX: Duration = Duration::from_millis(500);
const HOST_RESULT_TIMEOUT_WRITE_LIMIT: Duration = Duration::from_millis(200);
const MAX_EXPIRED_INVOCATIONS: usize = 64;
const READER_QUEUE_CAPACITY: usize = oci::MAX_HOST_REQUESTS + 1;

/// Explicitly authorized outbound dependency binding for a detached OCI Guest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalDependencyGrant {
    pub target: ActrId,
    pub routes: BTreeSet<String>,
}

struct GuestConnection {
    writer: OwnedWriteHalf,
    reader_rx: mpsc::Receiver<io::Result<Frame>>,
    reader_task: JoinHandle<()>,
}

impl GuestConnection {
    fn new(stream: UnixStream) -> Self {
        let (mut read, write) = stream.into_split();
        let (tx, rx) = mpsc::channel(READER_QUEUE_CAPACITY);
        let reader_task = tokio::spawn(async move {
            loop {
                let frame = oci::read_frame(&mut read).await;
                let stop = frame.is_err();
                if tx.send(frame).await.is_err() || stop {
                    break;
                }
            }
        });
        Self {
            writer: write,
            reader_rx: rx,
            reader_task,
        }
    }

    async fn read_frame(&mut self) -> ActrResult<Frame> {
        self.reader_rx
            .recv()
            .await
            .ok_or_else(invalid)?
            .map_err(|_| invalid())
    }

    async fn write_frame(&mut self, frame: &Frame, limit: Duration) -> ActrResult<()> {
        timeout(limit, oci::write_frame(&mut self.writer, frame))
            .await
            .map_err(|_| ActrError::TimedOut)?
            .map_err(|_| invalid())
    }
}

impl Drop for GuestConnection {
    fn drop(&mut self) {
        self.reader_task.abort();
    }
}

#[derive(Default)]
struct DispatchState {
    invoke_write_started: bool,
    invoke_sent: bool,
    reply_received: bool,
    write_in_progress: bool,
    pending_host_seq: Option<u64>,
}

// Own the socket until dispatch completes. A dropped future cannot await a
// pending HostResult write: only keep the socket if cleanup finishes in one poll.
struct PendingDispatch<'a, F: Fn(&mut Permit) -> ActrResult<u64>> {
    guest: &'a mut ExternalGuest,
    conn: Option<GuestConnection>,
    state: DispatchState,
    permit: Permit,
    check: F,
    sequence: u64,
    token: &'a [u8],
}

impl<F: Fn(&mut Permit) -> ActrResult<u64>> Drop for PendingDispatch<'_, F> {
    fn drop(&mut self) {
        let Some(conn) = self.conn.take() else { return };
        if std::thread::panicking() || (self.check)(&mut self.permit).is_err() {
            return;
        }
        let _ = self
            .guest
            .restore_after_interruption(conn, self.sequence, self.token, &self.state)
            .now_or_never();
    }
}

enum DispatchOutcome {
    Reply(ActrResult<Vec<u8>>),
    TimedOut,
    Fatal(ActrError),
}

enum ExitReason {
    Completed(DispatchOutcome),
    TimedOut,
    AuthWithdrawn,
}

pub struct ExternalGuest {
    service: ActrId,
    gate: Arc<SessionGate>,
    connection: Option<GuestConnection>,
    token: Vec<u8>,
    sequence: u64,
    dependencies: BTreeMap<String, ExternalDependencyGrant>,
    last_guest_sequence: Option<u64>,
    expired_invocations: BTreeMap<u64, Vec<u8>>,
}

fn invalid() -> ActrError {
    ActrError::DecodeFailure("invalid external OCI exchange".into())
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
        if !dependencies.is_empty() && !capabilities.iter().any(|cap| cap == "actr.call") {
            return Err(denied());
        }
        for grant in dependencies.values() {
            if grant.target == id || grant.target.realm != id.realm || grant.routes.is_empty() {
                return Err(denied());
            }
        }
        let mut guest = Self {
            gate,
            service: id.clone(),
            connection: Some(GuestConnection::new(stream)),
            token: Uuid::new_v4().as_bytes().to_vec(),
            sequence: 0,
            dependencies,
            last_guest_sequence: None,
            expired_invocations: BTreeMap::new(),
        };
        let hello = oci::Hello {
            major: oci::MAJOR,
            minor: oci::MINOR,
            actr: Some(id.clone()),
            capabilities: capabilities.clone(),
        };
        let response = guest.exchange(Body::Hello(hello)).await?;
        if !matches!(response,Body::HelloAck(ack) if ack.major==oci::MAJOR && ack.minor==oci::MINOR && ack.capabilities==capabilities)
        {
            return Err(invalid());
        }
        for kind in [InvocationKind::Start, InvocationKind::Ready] {
            if !guest.invoke(kind, None, id.clone(), None).await?.is_empty() {
                return Err(invalid());
            }
        }
        Ok(guest)
    }
    /// Forward a peer call only after Hyper has authenticated the caller
    /// and applied the Service ACL. Derive the caller from the request context.
    pub async fn dispatch_authenticated(
        &mut self,
        envelope: RpcEnvelope,
        ctx: &impl actr_framework::Context,
    ) -> ActrResult<Vec<u8>> {
        self.dispatch_with_verifier(envelope, ctx, crate::verifier::measured_inbound)
            .await
    }

    // The verifier is private to this module. The public path always uses the
    // authenticated dispatch context; unit tests can inject controlled facts.
    async fn dispatch_with_verifier<F>(
        &mut self,
        envelope: RpcEnvelope,
        ctx: &impl actr_framework::Context,
        verify: F,
    ) -> ActrResult<Vec<u8>>
    where
        F: Fn(&ActrId, &ActrId, &RpcEnvelope) -> ActrResult<(Claims, [u8; 32])>,
    {
        let caller = ctx.caller_id().ok_or_else(denied)?;
        if ctx.self_id() != &self.service
            || ctx.request_id() != envelope.request_id
            || caller.realm != self.service.realm
            || caller == &self.service
            || ActrId::from_string_repr(&caller.to_string_repr())
                .as_ref()
                .ok()
                != Some(caller)
        {
            return Err(denied());
        }
        let service = self.service.clone();
        let (claims, binding) = verify(caller, &service, &envelope)?;
        let gate = Arc::clone(&self.gate);
        let permit = gate.begin(&envelope, &claims)?;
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
        let conn = self
            .connection
            .take()
            .ok_or_else(|| ActrError::Unavailable("external OCI Guest is closed".into()))?;
        let request = envelope.clone();
        let request_id = request.request_id.clone();
        let inv_seq = self.sequence;
        let inv_token = Uuid::new_v4().as_bytes().to_vec();
        let mut pending = PendingDispatch {
            guest: self,
            conn: Some(conn),
            state: DispatchState::default(),
            permit,
            check: |permit: &mut Permit| {
                let (fresh, scope) = verify(caller, &service, &request)?;
                if scope != binding {
                    return Err(denied());
                }
                gate.check(permit, &fresh)
            },
            sequence: inv_seq,
            token: &inv_token,
        };
        let reason = {
            let exchange = pending.guest.invoke_dispatch(
                pending
                    .conn
                    .as_mut()
                    .expect("pending dispatch owns connection"),
                envelope,
                caller.clone(),
                (binding, claims.not_after_ms),
                inv_seq,
                inv_token.clone(),
                ctx,
                business_deadline,
                &mut pending.state,
            );
            tokio::pin!(exchange);
            loop {
                // Check the authenticated channel again, not just its identity
                // at dispatch entry. Polling also covers a transport closing
                // while the Guest is still computing a response.
                let Ok(deadline) = (pending.check)(&mut pending.permit) else {
                    break ExitReason::AuthWithdrawn;
                };
                let auth_wait = Duration::from_millis(deadline.saturating_sub(now_ms()).min(100));
                if auth_wait.is_zero() {
                    break ExitReason::AuthWithdrawn;
                }
                let business_wait = business_deadline
                    .saturating_duration_since(actr_framework::ReplyDeadline::now());
                if business_wait.is_zero() {
                    break ExitReason::TimedOut;
                }
                let wait = auth_wait.min(business_wait);
                tokio::select! {
                    biased;
                    changed = pending.permit.changed.changed() => {
                        if changed.is_err() {
                            break ExitReason::AuthWithdrawn;
                        }
                    }
                    _ = crate::timer::sleep(crate::timer::ids::PEER_RPC_AUTHORIZATION_RECHECK, wait) => {}
                    outcome = &mut exchange => {
                        if (pending.check)(&mut pending.permit).is_err() {
                            break ExitReason::AuthWithdrawn;
                        }
                        if matches!(outcome, DispatchOutcome::Reply(_))
                            && business_deadline <= actr_framework::ReplyDeadline::now()
                        {
                            break ExitReason::TimedOut;
                        }
                        break ExitReason::Completed(outcome);
                    }
                }
            }
        };
        let conn = pending
            .conn
            .take()
            .expect("pending dispatch owns connection");
        let state = std::mem::take(&mut pending.state);
        drop(pending);
        match reason {
            ExitReason::Completed(DispatchOutcome::Reply(reply)) => {
                self.connection = Some(conn);
                reply
            }
            ExitReason::Completed(DispatchOutcome::Fatal(err)) => Err(err),
            ExitReason::Completed(DispatchOutcome::TimedOut) | ExitReason::TimedOut => {
                self.handle_dispatch_timeout(conn, request_id, inv_seq, inv_token, state)
                    .await
            }
            ExitReason::AuthWithdrawn => {
                // Authorization was revoked during delivery. Dropping `conn`
                // closes the transport immediately so a late reply cannot be reused.
                Err(ActrError::DeliveryUncertain {
                    operation_id: request_id,
                    cause: "external OCI authorization was withdrawn during delivery".into(),
                })
            }
        }
    }

    async fn restore_after_interruption(
        &mut self,
        mut conn: GuestConnection,
        inv_seq: u64,
        inv_token: &[u8],
        state: &DispatchState,
    ) {
        // A dropped write may have left a partial frame on the socket.
        if state.write_in_progress {
            return;
        }
        if state.invoke_sent && !state.reply_received {
            if self.expired_invocations.len() >= MAX_EXPIRED_INVOCATIONS {
                return;
            }
            self.expired_invocations.insert(inv_seq, inv_token.to_vec());
        }
        if let Some(host_seq) = state.pending_host_seq {
            let timeout_reply = Frame {
                session: self.token.clone(),
                sequence: host_seq,
                body: Some(Body::HostResult(Err(ActrError::TimedOut).into())),
            };
            if oci::write_frame(&mut conn.writer, &timeout_reply)
                .await
                .is_err()
            {
                return;
            }
        }
        self.connection = Some(conn);
    }

    async fn handle_dispatch_timeout(
        &mut self,
        conn: GuestConnection,
        request_id: String,
        inv_seq: u64,
        inv_token: Vec<u8>,
        state: DispatchState,
    ) -> ActrResult<Vec<u8>> {
        let _ = timeout(
            HOST_RESULT_TIMEOUT_WRITE_LIMIT,
            self.restore_after_interruption(conn, inv_seq, &inv_token, &state),
        )
        .await;
        if state.invoke_sent || state.invoke_write_started {
            Err(ActrError::DeliveryUncertain {
                operation_id: request_id,
                cause: "external OCI Guest did not respond before deadline".into(),
            })
        } else {
            Err(ActrError::TimedOut)
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn invoke_dispatch(
        &mut self,
        conn: &mut GuestConnection,
        envelope: RpcEnvelope,
        caller: ActrId,
        measured: ([u8; 32], u64),
        inv_seq: u64,
        inv_token: Vec<u8>,
        ctx: &impl actr_framework::Context,
        business_deadline: actr_framework::ReplyDeadline,
        state: &mut DispatchState,
    ) -> DispatchOutcome {
        let request_id = envelope.request_id.clone();
        let expects_response = envelope.direction != Some(Direction::Tell as i32);
        let session = self.token.clone();
        let request = Frame {
            session: session.clone(),
            sequence: inv_seq,
            body: Some(Body::Invoke(Invocation {
                kind: InvocationKind::Dispatch as i32,
                caller: Some(caller),
                envelope: Some(envelope),
                token: inv_token.clone(),
                request_id: request_id.clone(),
                expects_response,
                observation: None,
                measured_channel: measured.0.to_vec(),
                measured_until_ms: measured.1,
            })),
        };
        let uncertain = |cause: &str| ActrError::DeliveryUncertain {
            operation_id: request_id.clone(),
            cause: cause.into(),
        };
        loop {
            // Do not send another Invoke until earlier timed-out invocations have
            // settled; the Guest SDK has a single-slot incoming queue and drops
            // the session on try_send overflow.
            if !state.invoke_sent && self.expired_invocations.is_empty() {
                let write_limit = business_deadline
                    .saturating_duration_since(actr_framework::ReplyDeadline::now())
                    .min(Duration::from_secs(30));
                if write_limit.is_zero() {
                    return DispatchOutcome::TimedOut;
                }
                state.invoke_write_started = true;
                state.write_in_progress = true;
                if conn.write_frame(&request, write_limit).await.is_err() {
                    return DispatchOutcome::Fatal(uncertain(
                        "external OCI Guest did not confirm delivery",
                    ));
                }
                state.write_in_progress = false;
                state.invoke_sent = true;
                let Some(next_sequence) = self.sequence.checked_add(1) else {
                    return DispatchOutcome::Fatal(invalid());
                };
                self.sequence = next_sequence;
            }
            let remaining = business_deadline
                .saturating_duration_since(actr_framework::ReplyDeadline::now())
                .min(Duration::from_secs(30));
            if remaining.is_zero() {
                return DispatchOutcome::TimedOut;
            }
            let reply = match timeout(remaining, conn.read_frame()).await {
                Ok(Ok(frame)) => frame,
                Ok(Err(_)) => {
                    return DispatchOutcome::Fatal(uncertain(
                        "external OCI Guest did not confirm delivery",
                    ));
                }
                Err(_) => return DispatchOutcome::TimedOut,
            };
            if reply.session != session {
                return DispatchOutcome::Fatal(uncertain(
                    "external OCI Guest did not confirm delivery",
                ));
            }
            let Some(body) = reply.body else {
                return DispatchOutcome::Fatal(uncertain(
                    "external OCI Guest did not confirm delivery",
                ));
            };
            match body {
                Body::InvokeResult(result) if result.outcome.is_some() => {
                    if state.invoke_sent && reply.sequence == inv_seq {
                        state.reply_received = true;
                        return DispatchOutcome::Reply(result.into_actr_result());
                    }
                    if self.expired_invocations.remove(&reply.sequence).is_some() {
                        // Discard a late result from a previously timed-out invocation.
                        continue;
                    }
                    return DispatchOutcome::Fatal(uncertain(
                        "external OCI Guest did not confirm delivery",
                    ));
                }
                Body::HostRequest(host_req) => {
                    if self
                        .last_guest_sequence
                        .is_some_and(|prev| reply.sequence <= prev)
                    {
                        return DispatchOutcome::Fatal(uncertain(
                            "external OCI Guest did not confirm delivery",
                        ));
                    }
                    self.last_guest_sequence = Some(reply.sequence);
                    if host_req.operation() != HostOperation::Call {
                        return DispatchOutcome::Fatal(uncertain(
                            "external OCI Guest did not confirm delivery",
                        ));
                    }
                    let call_result = if state.invoke_sent && host_req.token == inv_token {
                        state.pending_host_seq = Some(reply.sequence);
                        self.handle_host_call(host_req, ctx, business_deadline)
                            .await
                    } else if self
                        .expired_invocations
                        .values()
                        .any(|expired_token| expired_token == &host_req.token)
                    {
                        // Do not execute a stale call under the current caller's context.
                        state.pending_host_seq = Some(reply.sequence);
                        Err(ActrError::TimedOut)
                    } else {
                        return DispatchOutcome::Fatal(uncertain(
                            "external OCI Guest did not confirm delivery",
                        ));
                    };
                    let host_reply = Frame {
                        session: session.clone(),
                        sequence: reply.sequence,
                        body: Some(Body::HostResult(call_result.into())),
                    };
                    let write_limit = business_deadline
                        .saturating_duration_since(actr_framework::ReplyDeadline::now())
                        .min(Duration::from_secs(30));
                    if write_limit.is_zero() {
                        return DispatchOutcome::TimedOut;
                    }
                    state.write_in_progress = true;
                    if conn.write_frame(&host_reply, write_limit).await.is_err() {
                        return DispatchOutcome::Fatal(uncertain(
                            "external OCI Guest did not confirm delivery",
                        ));
                    }
                    state.write_in_progress = false;
                    state.pending_host_seq = None;
                }
                _ => {
                    return DispatchOutcome::Fatal(uncertain(
                        "external OCI Guest did not confirm delivery",
                    ));
                }
            }
        }
    }

    async fn handle_host_call(
        &self,
        request: HostRequest,
        ctx: &impl actr_framework::Context,
        business_deadline: actr_framework::ReplyDeadline,
    ) -> ActrResult<Vec<u8>> {
        if request.payload.len() > HOST_CALL_BODY_LIMIT {
            return Err(ActrError::PermissionDenied(
                "OCI request exceeds the egress payload limit".into(),
            ));
        }
        let grant = self
            .dependencies
            .get(&request.alias)
            .ok_or_else(|| ActrError::PermissionDenied("unauthorized OCI dependency".into()))?;
        if grant.target == self.service
            || grant.target.realm != self.service.realm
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
        let response = timeout(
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

    async fn invoke(
        &mut self,
        kind: InvocationKind,
        envelope: Option<RpcEnvelope>,
        caller: ActrId,
        measured: Option<([u8; 32], u64)>,
    ) -> ActrResult<Vec<u8>> {
        let request_id = envelope
            .as_ref()
            .map_or_else(|| self.sequence.to_string(), |e| e.request_id.clone());
        let expects_response = envelope
            .as_ref()
            .is_none_or(|e| e.direction != Some(Direction::Tell as i32));
        let frame = Body::Invoke(Invocation {
            kind: kind as i32,
            caller: Some(caller),
            envelope,
            token: Uuid::new_v4().as_bytes().to_vec(),
            request_id: request_id.clone(),
            expects_response,
            observation: None,
            measured_channel: measured.map(|(id, _)| id.to_vec()).unwrap_or_default(),
            measured_until_ms: measured.map_or(0, |(_, until)| until),
        });
        match self.exchange(frame).await {
            Ok(Body::InvokeResult(reply)) if reply.outcome.is_some() => reply.into_actr_result(),
            _ => {
                self.connection = None;
                if kind == InvocationKind::Dispatch {
                    Err(ActrError::DeliveryUncertain {
                        operation_id: request_id,
                        cause: "external OCI Guest did not confirm delivery".into(),
                    })
                } else {
                    Err(invalid())
                }
            }
        }
    }
    async fn exchange(&mut self, body: Body) -> ActrResult<Body> {
        let mut conn = self
            .connection
            .take()
            .ok_or_else(|| ActrError::Unavailable("external OCI Guest is closed".into()))?;
        let request = Frame {
            session: self.token.clone(),
            sequence: self.sequence,
            body: Some(body),
        };
        let reply = async {
            conn.write_frame(&request, Duration::from_secs(30)).await?;
            timeout(Duration::from_secs(30), conn.read_frame())
                .await
                .map_err(|_| ActrError::TimedOut)?
        }
        .await?;
        if reply.session != request.session || reply.sequence != request.sequence {
            return Err(invalid());
        }
        let result = reply.body.ok_or_else(invalid)?;
        self.sequence = self.sequence.checked_add(1).ok_or_else(invalid)?;
        self.connection = Some(conn);
        Ok(result)
    }
}

#[cfg(test)]
#[path = "external_tests.rs"]
mod tests;
