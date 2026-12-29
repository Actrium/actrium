//! Native Guest runner for Actr OCI containers.

mod context;
mod observation;
mod streams;

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use actr_protocol::oci as wire;
use actr_protocol::prost::Message as _;
use actr_protocol::{ActrError, ActrResult, ReplyMode};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio::task::JoinSet;

use crate::{MessageDispatcher, Workload};
use context::GuestContext;

const IO_TIMEOUT: Duration = Duration::from_secs(15);

struct Reply {
    invocation: u64,
    sender: Option<oneshot::Sender<ActrResult<Vec<u8>>>>,
    permit: Option<OwnedSemaphorePermit>,
    stream_operation_id: Option<String>,
    unregister: Option<(String, u64)>,
}

impl Reply {
    fn interrupt(&mut self, reason: &ActrError) {
        let error = match self.stream_operation_id.take() {
            Some(operation_id) => ActrError::DeliveryUncertain {
                operation_id,
                cause: format!("OCI Host did not confirm the stream send: {reason}"),
            },
            None => reason.clone(),
        };
        self.complete(Err(error));
    }

    fn complete(&mut self, result: ActrResult<Vec<u8>>) {
        // Return capacity before waking a caller that may issue another request.
        drop(self.permit.take());
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(result);
        }
    }
}

type Outbound = (wire::Frame, oneshot::Sender<io::Result<()>>);

struct Port {
    session: Vec<u8>,
    send: mpsc::Sender<Outbound>,
    pending: Mutex<HashMap<u64, Reply>>,
    sequence: Mutex<u64>,
    streams: streams::Callbacks,
}

impl Port {
    fn enqueue(
        &self,
        sequence: u64,
        body: wire::Body,
        reserved: mpsc::Permit<'_, Outbound>,
    ) -> ActrResult<oneshot::Receiver<io::Result<()>>> {
        let mut frame = wire::Frame {
            session: self.session.clone(),
            sequence,
            body: Some(body),
        };
        if frame.encoded_len() > wire::MAX_FRAME_BYTES {
            if !matches!(frame.body, Some(wire::Body::InvokeResult(_))) {
                return Err(ActrError::InvalidArgument(
                    "OCI Guest frame exceeds the IPC limit".into(),
                ));
            }
            let result: ActrResult<Vec<u8>> = Err(ActrError::Internal(
                "OCI Guest response exceeds the IPC limit".into(),
            ));
            frame.body = Some(wire::Body::InvokeResult(result.into()));
        }
        let (complete, receipt) = oneshot::channel();
        reserved.send((frame, complete));
        Ok(receipt)
    }

    async fn send(&self, sequence: u64, body: wire::Body) -> ActrResult<()> {
        let reserved = self.send.reserve().await.map_err(|_| disconnected())?;
        self.enqueue(sequence, body, reserved)?
            .await
            .map_err(|_| disconnected())?
            .map_err(io_error)
    }
}

/// Connect to the Hyper listener and serve the workload until the host shuts down.
pub async fn run<W: Workload>(workload: W) -> ActrResult<()> {
    let socket = std::env::var_os(wire::SOCKET_ENV)
        .map(PathBuf::from)
        .ok_or_else(|| ActrError::InvalidArgument(format!("missing {}", wire::SOCKET_ENV)))?;
    let stream = UnixStream::connect(socket).await.map_err(io_error)?;
    run_connected(workload, stream).await
}

async fn run_connected<W: Workload>(workload: W, mut stream: UnixStream) -> ActrResult<()> {
    let frame = tokio::time::timeout(IO_TIMEOUT, wire::read_frame(&mut stream))
        .await
        .map_err(|_| ActrError::TimedOut)?
        .map_err(io_error)?;
    let Some(wire::Body::Hello(hello)) = frame.body else {
        return Err(protocol_error());
    };
    if frame.sequence != 0 || hello.major != wire::MAJOR {
        return Err(protocol_error());
    }
    let self_id = hello.actr.ok_or_else(protocol_error)?;
    let (ack_max_inflight, max_inflight) = if hello.max_inflight == 0 {
        (0, 1usize)
    } else {
        let negotiated = hello.max_inflight.min(wire::DEFAULT_MAX_INFLIGHT);
        (negotiated, negotiated as usize)
    };
    let ack = wire::Frame {
        session: frame.session.clone(),
        sequence: 0,
        body: Some(wire::Body::HelloAck(wire::HelloAck {
            major: wire::MAJOR,
            minor: wire::MINOR,
            capabilities: hello.capabilities,
            max_inflight: ack_max_inflight,
        })),
    };
    tokio::time::timeout(IO_TIMEOUT, wire::write_frame(&mut stream, &ack))
        .await
        .map_err(|_| ActrError::TimedOut)?
        .map_err(io_error)?;

    let (read, write) = stream.into_split();
    let outbound_cap = wire::MAX_HOST_REQUESTS + wire::MAX_STREAM_DELIVERIES + max_inflight + 2;
    let incoming_cap = if max_inflight == 1 {
        1
    } else {
        max_inflight + 2
    };
    let (send, outbound) = mpsc::channel(outbound_cap);
    let (enqueue, incoming) = mpsc::channel(incoming_cap);
    let (stream_tx, stream_rx) = mpsc::channel(wire::MAX_STREAM_DELIVERIES);
    let port = Arc::new(Port {
        session: frame.session,
        send,
        pending: Mutex::new(HashMap::new()),
        sequence: Mutex::new(1),
        streams: streams::Callbacks::default(),
    });
    let result = tokio::select! {
        result = receive(read, &port, enqueue, stream_tx) => result,
        result = streams::deliver(&port, stream_rx) => result,
        result = write_frames(write, outbound) => result,
        result = serve(workload, Arc::clone(&port), self_id, incoming, max_inflight) => result,
    };
    // Detached workload tasks can still hold the port after IPC has stopped.
    let reason = result.as_ref().err().cloned().unwrap_or_else(disconnected);
    for (_, mut reply) in port.pending.lock().unwrap().drain() {
        reply.interrupt(&reason);
    }
    result
}

async fn receive(
    mut reader: OwnedReadHalf,
    port: &Port,
    incoming: mpsc::Sender<wire::Frame>,
    streams: mpsc::Sender<(u64, wire::StreamDelivery)>,
) -> ActrResult<()> {
    loop {
        let mut frame = wire::read_frame(&mut reader).await.map_err(io_error)?;
        if frame.session != port.session || frame.sequence == 0 {
            return Err(protocol_error());
        }
        match frame.body.take() {
            Some(wire::Body::HostResult(result)) => {
                let reply = port.pending.lock().unwrap().remove(&frame.sequence);
                if let Some(mut reply) = reply {
                    let result = result.into_actr_result();
                    if result.is_ok()
                        && let Some((stream_id, subscription)) = reply.unregister.take()
                    {
                        port.streams.begin_drain(stream_id, subscription);
                    }
                    reply.complete(result);
                }
            }
            Some(wire::Body::StreamClosed(closed)) => {
                port.streams
                    .finish_drain(&closed.stream_id, closed.subscription);
            }
            Some(wire::Body::StreamDelivery(delivery)) => {
                streams
                    .try_send((frame.sequence, delivery))
                    .map_err(|_| protocol_error())?;
            }
            Some(body @ (wire::Body::Invoke(_) | wire::Body::Shutdown(_))) => {
                frame.body = Some(body);
                incoming.try_send(frame).map_err(|_| protocol_error())?;
            }
            _ => return Err(protocol_error()),
        }
    }
}

async fn write_frames(
    mut writer: OwnedWriteHalf,
    mut outbound: mpsc::Receiver<Outbound>,
) -> ActrResult<()> {
    while let Some((frame, complete)) = outbound.recv().await {
        let sent = tokio::time::timeout(IO_TIMEOUT, wire::write_frame(&mut writer, &frame))
            .await
            .map_err(|_| ActrError::TimedOut)?;
        let failure = sent
            .as_ref()
            .err()
            .map(|error| ActrError::Unavailable(error.to_string()));
        let _ = complete.send(sent);
        if let Some(error) = failure {
            return Err(error);
        }
    }
    Err(disconnected())
}

fn build_context(
    port: &Arc<Port>,
    self_id: &actr_protocol::ActrId,
    sequence: u64,
    invocation: &wire::Invocation,
) -> ActrResult<GuestContext> {
    let measured = match (
        invocation.measured_channel.as_slice(),
        invocation.measured_until_ms,
    ) {
        ([], 0) => None,
        (raw, until)
            if invocation.kind == wire::InvocationKind::Dispatch as i32
                && until > 0
                && raw.len() == 32
                && raw != [0; 32] =>
        {
            Some((raw.try_into().map_err(|_| protocol_error())?, until))
        }
        _ => return Err(protocol_error()),
    };
    Ok(GuestContext {
        measured,
        port: Arc::clone(port),
        slots: Arc::new(Semaphore::new(wire::MAX_HOST_REQUESTS)),
        active: Arc::new(AtomicBool::new(true)),
        token: invocation.token.clone(),
        invocation: sequence,
        self_id: self_id.clone(),
        caller: invocation.caller.clone(),
        request_id: invocation.request_id.clone(),
        expects_response: invocation.expects_response,
    })
}

fn reap_dispatch(joined: Result<ActrResult<()>, tokio::task::JoinError>) -> ActrResult<()> {
    match joined {
        Ok(result) => result,
        Err(error) => Err(ActrError::Internal(format!(
            "OCI Guest dispatch task failed: {error}"
        ))),
    }
}

async fn drain_dispatches(
    dispatch_tasks: &mut JoinSet<ActrResult<()>>,
    incoming: &mut mpsc::Receiver<wire::Frame>,
    port: &Arc<Port>,
    previous: &mut u64,
    allow_shutdown: bool,
) -> ActrResult<Option<u64>> {
    let mut pending_shutdown = None;
    while !dispatch_tasks.is_empty() {
        tokio::select! {
            biased;
            Some(joined) = dispatch_tasks.join_next() => {
                reap_dispatch(joined)?;
            }
            frame = incoming.recv() => {
                let frame = frame.ok_or_else(disconnected)?;
                if frame.sequence <= *previous {
                    return Err(protocol_error());
                }
                *previous = frame.sequence;
                match frame.body {
                    Some(wire::Body::Invoke(invocation))
                        if invocation.token.len() == wire::SESSION_BYTES
                            && matches!(
                                invocation.kind(),
                                wire::InvocationKind::Dispatch | wire::InvocationKind::Observe
                            ) =>
                    {
                        let rejected: ActrResult<Vec<u8>> = Err(ActrError::Unavailable(
                            "OCI Guest is shutting down".into(),
                        ));
                        port.send(frame.sequence, wire::Body::InvokeResult(rejected.into()))
                            .await?;
                    }
                    Some(wire::Body::Shutdown(_))
                        if allow_shutdown && pending_shutdown.is_none() =>
                    {
                        pending_shutdown = Some(frame.sequence);
                    }
                    _ => return Err(protocol_error()),
                }
            }
        }
    }
    Ok(pending_shutdown)
}

async fn serve<W: Workload>(
    workload: W,
    port: Arc<Port>,
    self_id: actr_protocol::ActrId,
    mut incoming: mpsc::Receiver<wire::Frame>,
    max_inflight: usize,
) -> ActrResult<()> {
    let workload = Arc::new(workload);
    let mut previous = 0;
    let mut started = false;
    let mut ready = false;
    let mut stopping = false;
    let mut dispatch_tasks: JoinSet<ActrResult<()>> = JoinSet::new();
    loop {
        let frame = tokio::select! {
            biased;
            Some(joined) = dispatch_tasks.join_next(), if !dispatch_tasks.is_empty() => {
                reap_dispatch(joined)?;
                continue;
            }
            frame = incoming.recv() => match frame {
                Some(frame) => frame,
                None => return Err(disconnected()),
            },
        };
        if frame.sequence <= previous {
            return Err(protocol_error());
        }
        previous = frame.sequence;
        match frame.body {
            Some(wire::Body::Invoke(invocation))
                if invocation.token.len() == wire::SESSION_BYTES =>
            {
                let kind = invocation.kind();
                let ctx = build_context(&port, &self_id, frame.sequence, &invocation)?;
                match kind {
                    wire::InvocationKind::Start => {
                        if started || stopping {
                            return Err(protocol_error());
                        }
                        let result = invoke(&*workload, invocation, &ctx).await;
                        ctx.settle().await?;
                        let ok = result.is_ok();
                        port.send(frame.sequence, wire::Body::InvokeResult(result.into()))
                            .await?;
                        if ok {
                            started = true;
                        }
                    }
                    wire::InvocationKind::Ready => {
                        if !started || ready || stopping {
                            return Err(protocol_error());
                        }
                        let result = invoke(&*workload, invocation, &ctx).await;
                        ctx.settle().await?;
                        let ok = result.is_ok();
                        port.send(frame.sequence, wire::Body::InvokeResult(result.into()))
                            .await?;
                        if ok {
                            ready = true;
                        }
                    }
                    wire::InvocationKind::Stop => {
                        if stopping {
                            return Err(protocol_error());
                        }
                        stopping = true;
                        let pending_shutdown = drain_dispatches(
                            &mut dispatch_tasks,
                            &mut incoming,
                            &port,
                            &mut previous,
                            true,
                        )
                        .await?;
                        let result = invoke(&*workload, invocation, &ctx).await;
                        ctx.settle().await?;
                        port.send(frame.sequence, wire::Body::InvokeResult(result.into()))
                            .await?;
                        if let Some(shutdown_seq) = pending_shutdown {
                            return port
                                .send(shutdown_seq, wire::Body::ShutdownAck(wire::Empty {}))
                                .await;
                        }
                    }
                    wire::InvocationKind::Dispatch => {
                        if stopping {
                            let rejected: ActrResult<Vec<u8>> =
                                Err(ActrError::Unavailable("OCI Guest is shutting down".into()));
                            port.send(frame.sequence, wire::Body::InvokeResult(rejected.into()))
                                .await?;
                            continue;
                        }
                        if max_inflight > 1 && started && ready {
                            while dispatch_tasks.len() >= max_inflight {
                                if let Some(joined) = dispatch_tasks.join_next().await {
                                    reap_dispatch(joined)?;
                                }
                            }
                            let workload = Arc::clone(&workload);
                            let port = Arc::clone(&port);
                            let seq = frame.sequence;
                            dispatch_tasks.spawn(async move {
                                let result = invoke(&*workload, invocation, &ctx).await;
                                ctx.settle().await?;
                                port.send(seq, wire::Body::InvokeResult(result.into()))
                                    .await
                            });
                        } else {
                            let result = invoke(&*workload, invocation, &ctx).await;
                            ctx.settle().await?;
                            port.send(frame.sequence, wire::Body::InvokeResult(result.into()))
                                .await?;
                        }
                    }
                    wire::InvocationKind::Observe => {
                        if stopping {
                            let rejected: ActrResult<Vec<u8>> =
                                Err(ActrError::Unavailable("OCI Guest is shutting down".into()));
                            port.send(frame.sequence, wire::Body::InvokeResult(rejected.into()))
                                .await?;
                            continue;
                        }
                        let result = invoke(&*workload, invocation, &ctx).await;
                        ctx.settle().await?;
                        port.send(frame.sequence, wire::Body::InvokeResult(result.into()))
                            .await?;
                    }
                    wire::InvocationKind::Unspecified => return Err(protocol_error()),
                }
            }
            Some(wire::Body::Shutdown(_)) => {
                let _ = drain_dispatches(
                    &mut dispatch_tasks,
                    &mut incoming,
                    &port,
                    &mut previous,
                    false,
                )
                .await?;
                return port
                    .send(frame.sequence, wire::Body::ShutdownAck(wire::Empty {}))
                    .await;
            }
            _ => return Err(protocol_error()),
        }
    }
}

async fn invoke<W: Workload>(
    workload: &W,
    invocation: wire::Invocation,
    context: &GuestContext,
) -> ActrResult<Vec<u8>> {
    match invocation.kind() {
        wire::InvocationKind::Start => workload.on_start(context).await?,
        wire::InvocationKind::Ready => workload.on_ready(context).await?,
        wire::InvocationKind::Stop => workload.on_stop(context).await?,
        wire::InvocationKind::Dispatch => {
            let envelope = invocation.envelope.ok_or_else(protocol_error)?;
            if W::Dispatcher::reply_mode_for_route(&envelope.route_key) != ReplyMode::Return {
                return Err(ActrError::NotImplemented(
                    "OCI requires a RETURN RPC route".into(),
                ));
            }
            return W::Dispatcher::dispatch(workload, envelope, context)
                .await
                .map(|body| body.to_vec());
        }
        wire::InvocationKind::Observe => {
            observation::deliver(
                workload,
                context,
                invocation.observation.ok_or_else(protocol_error)?,
            )
            .await?;
        }
        wire::InvocationKind::Unspecified => return Err(protocol_error()),
    }
    Ok(Vec::new())
}

fn protocol_error() -> ActrError {
    ActrError::DecodeFailure("invalid OCI IPC message".into())
}

fn disconnected() -> ActrError {
    ActrError::Unavailable("OCI IPC disconnected".into())
}

fn io_error(error: io::Error) -> ActrError {
    ActrError::Unavailable(format!("OCI IPC: {error}"))
}

#[cfg(test)]
mod tests {
    use actr_protocol::{ActrId, RpcEnvelope};
    use async_trait::async_trait;
    use bytes::Bytes;

    use super::*;
    use crate::Context;

    struct Probe;

    #[async_trait]
    impl Workload for Probe {
        type Dispatcher = Probe;

        async fn on_start<C: Context>(&self, context: &C) -> ActrResult<()> {
            let response = context
                .https_request("probe", Bytes::from_static(b"request"))
                .await?;
            assert_eq!(response, b"ack"[..]);
            Ok(())
        }
    }

    #[async_trait]
    impl MessageDispatcher for Probe {
        type Workload = Probe;

        async fn dispatch<C: Context>(
            _: &Probe,
            envelope: RpcEnvelope,
            _: &C,
        ) -> ActrResult<Bytes> {
            Err(ActrError::UnknownRoute(envelope.route_key))
        }
    }

    #[tokio::test]
    async fn handles_guest_callback_while_host_awaits_start() {
        let (guest, mut host) = UnixStream::pair().unwrap();
        let task = tokio::spawn(run_connected(Probe, guest));
        let session = vec![1; wire::SESSION_BYTES];
        let frame = |sequence, body| wire::Frame {
            session: session.clone(),
            sequence,
            body: Some(body),
        };
        wire::write_frame(
            &mut host,
            &frame(
                0,
                wire::Body::Hello(wire::Hello {
                    major: wire::MAJOR,
                    minor: wire::MINOR,
                    actr: Some(ActrId::default()),
                    capabilities: vec!["net.https".into()],
                    max_inflight: 0,
                }),
            ),
        )
        .await
        .unwrap();
        assert!(matches!(
            wire::read_frame(&mut host).await.unwrap().body,
            Some(wire::Body::HelloAck(_))
        ));
        let token = vec![2; wire::SESSION_BYTES];
        wire::write_frame(
            &mut host,
            &frame(
                1,
                wire::Body::Invoke(wire::Invocation {
                    kind: wire::InvocationKind::Start as i32,
                    token: token.clone(),
                    ..Default::default()
                }),
            ),
        )
        .await
        .unwrap();
        let request = wire::read_frame(&mut host).await.unwrap();
        let Some(wire::Body::HostRequest(call)) = request.body else {
            panic!("expected host callback")
        };
        assert_eq!(call.token, token);
        assert_eq!(call.alias, "probe");
        wire::write_frame(
            &mut host,
            &frame(
                request.sequence,
                wire::Body::HostResult(Ok(b"ack".to_vec()).into()),
            ),
        )
        .await
        .unwrap();
        let result = wire::read_frame(&mut host).await.unwrap();
        assert_eq!(result.sequence, 1);
        let Some(wire::Body::InvokeResult(result)) = result.body else {
            panic!("expected startup result")
        };
        assert!(result.into_actr_result().unwrap().is_empty());
        wire::write_frame(&mut host, &frame(2, wire::Body::Shutdown(wire::Empty {})))
            .await
            .unwrap();
        assert!(matches!(
            wire::read_frame(&mut host).await.unwrap().body,
            Some(wire::Body::ShutdownAck(_))
        ));
        task.await.unwrap().unwrap();
    }

    struct PendingStreamSendProbe(Mutex<Option<oneshot::Sender<ActrResult<()>>>>);

    #[async_trait]
    impl Workload for PendingStreamSendProbe {
        type Dispatcher = Self;

        async fn on_start<C: Context>(&self, context: &C) -> ActrResult<()> {
            let outcome = self.0.lock().unwrap().take().unwrap();
            let context = context.clone();
            tokio::spawn(async move {
                let result = context
                    .send_data_chunk(
                        &crate::Dest::Peer(ActrId::default()),
                        actr_protocol::DataChunk {
                            stream_id: "disconnect".into(),
                            sequence: 17,
                            ..Default::default()
                        },
                        actr_protocol::PayloadType::StreamReliable,
                    )
                    .await;
                let _ = outcome.send(result);
            });
            std::future::pending().await
        }
    }

    #[async_trait]
    impl MessageDispatcher for PendingStreamSendProbe {
        type Workload = Self;

        async fn dispatch<C: Context>(_: &Self, envelope: RpcEnvelope, _: &C) -> ActrResult<Bytes> {
            Err(ActrError::UnknownRoute(envelope.route_key))
        }
    }

    async fn stream_send_error_after_host_receives_request(host_replies: bool) -> ActrError {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (guest, mut host) = UnixStream::pair().unwrap();
            let (outcome, result) = oneshot::channel();
            let task = tokio::spawn(run_connected(
                PendingStreamSendProbe(Mutex::new(Some(outcome))),
                guest,
            ));
            let frame = |sequence, body| wire::Frame {
                session: vec![12; wire::SESSION_BYTES],
                sequence,
                body: Some(body),
            };
            let hello = wire::Hello {
                major: wire::MAJOR,
                minor: wire::MINOR,
                actr: Some(ActrId::default()),
                capabilities: vec!["actr.stream.send".into()],
                max_inflight: 0,
            };
            wire::write_frame(&mut host, &frame(0, wire::Body::Hello(hello)))
                .await
                .unwrap();
            assert!(matches!(
                wire::read_frame(&mut host).await.unwrap().body,
                Some(wire::Body::HelloAck(_))
            ));
            let invocation = wire::Invocation {
                kind: wire::InvocationKind::Start as i32,
                token: vec![13; wire::SESSION_BYTES],
                ..Default::default()
            };
            wire::write_frame(&mut host, &frame(1, wire::Body::Invoke(invocation)))
                .await
                .unwrap();
            let request = wire::read_frame(&mut host).await.unwrap();
            let sequence = request.sequence;
            let Some(wire::Body::HostRequest(request)) = request.body else {
                panic!("missing host request");
            };
            assert_eq!(request.operation(), wire::HostOperation::SendStream);
            let error = if host_replies {
                let timed_out = Err::<Vec<u8>, _>(ActrError::TimedOut);
                wire::write_frame(
                    &mut host,
                    &frame(sequence, wire::Body::HostResult(timed_out.into())),
                )
                .await
                .unwrap();
                let error = result.await.unwrap().unwrap_err();
                drop(host);
                error
            } else {
                // The Host has the full request and might have sent the chunk.
                drop(host);
                result.await.unwrap().unwrap_err()
            };
            assert!(task.await.unwrap().is_err());
            error
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn disconnect_after_host_receives_stream_send_is_uncertain() {
        use actr_protocol::Classify as _;

        let error = stream_send_error_after_host_receives_request(false).await;
        assert!(
            matches!(&error, ActrError::DeliveryUncertain { operation_id, .. } if operation_id == "disconnect#17"),
            "{error}"
        );
        assert!(!error.is_retryable());
    }

    #[tokio::test]
    async fn confirmed_stream_send_timeout_remains_retryable() {
        use actr_protocol::Classify as _;

        let error = stream_send_error_after_host_receives_request(true).await;
        assert!(matches!(error, ActrError::TimedOut), "{error}");
        assert!(error.is_retryable());
    }

    struct StreamProbe {
        cancel_unregistration: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl Workload for StreamProbe {
        type Dispatcher = StreamProbe;

        async fn on_start<C: Context>(&self, context: &C) -> ActrResult<()> {
            context
                .register_stream("reply".into(), |chunk, _| {
                    assert_eq!(chunk.payload, b"early output"[..]);
                    Box::pin(async { Ok(()) })
                })
                .await?;
            context
                .send_data_chunk(
                    &crate::Dest::Peer(ActrId::default()),
                    actr_protocol::DataChunk {
                        stream_id: "out".into(),
                        payload: Bytes::from_static(b"outbound"),
                        ..Default::default()
                    },
                    actr_protocol::PayloadType::StreamLatencyFirst,
                )
                .await?;
            let unregister = context.unregister_stream("reply");
            tokio::pin!(unregister);
            assert!(futures_util::poll!(&mut unregister).is_pending());
            self.cancel_unregistration.notified().await;
            Ok(())
        }

        async fn on_ready<C: Context>(&self, context: &C) -> ActrResult<()> {
            context
                .register_stream("reply".into(), |_, _| {
                    Box::pin(async { panic!("a draining chunk reached the replacement callback") })
                })
                .await
        }
    }

    #[async_trait]
    impl MessageDispatcher for StreamProbe {
        type Workload = Self;

        async fn dispatch<C: Context>(_: &Self, envelope: RpcEnvelope, _: &C) -> ActrResult<Bytes> {
            Err(ActrError::UnknownRoute(envelope.route_key))
        }
    }

    #[tokio::test]
    async fn receives_stream_while_waiting_for_a_host_result() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (guest, mut host) = UnixStream::pair().unwrap();
            let cancel_unregistration = Arc::new(tokio::sync::Notify::new());
            let task = tokio::spawn(run_connected(
                StreamProbe {
                    cancel_unregistration: Arc::clone(&cancel_unregistration),
                },
                guest,
            ));
            let session = vec![2; wire::SESSION_BYTES];
            let frame = |sequence, body| wire::Frame {
                session: session.clone(),
                sequence,
                body: Some(body),
            };
            wire::write_frame(
                &mut host,
                &frame(
                    0,
                    wire::Body::Hello(wire::Hello {
                        major: wire::MAJOR,
                        minor: wire::MINOR,
                        actr: Some(ActrId::default()),
                        capabilities: vec!["actr.stream.receive".into(), "actr.stream.send".into()],
                        max_inflight: 0,
                    }),
                ),
            )
            .await
            .unwrap();
            assert!(matches!(
                wire::read_frame(&mut host).await.unwrap().body,
                Some(wire::Body::HelloAck(_))
            ));
            wire::write_frame(
                &mut host,
                &frame(
                    1,
                    wire::Body::Invoke(wire::Invocation {
                        token: vec![3; wire::SESSION_BYTES],
                        kind: wire::InvocationKind::Start as i32,
                        ..Default::default()
                    }),
                ),
            )
            .await
            .unwrap();

            let register = wire::read_frame(&mut host).await.unwrap();
            let Some(wire::Body::HostRequest(request)) = register.body else {
                panic!("missing stream registration");
            };
            assert_eq!(request.operation(), wire::HostOperation::RegisterStream);
            assert_eq!(request.stream_id, "reply");
            let subscription = request.subscription;
            let delivery = |id| {
                wire::Body::StreamDelivery(wire::StreamDelivery {
                    subscription: id,
                    sender: Some(ActrId::default()),
                    chunk: Some(actr_protocol::DataChunk {
                        stream_id: "reply".into(),
                        payload: Bytes::from_static(b"early output"),
                        ..Default::default()
                    }),
                })
            };
            wire::write_frame(&mut host, &frame(1, delivery(subscription)))
                .await
                .unwrap();
            let result = wire::read_frame(&mut host).await.unwrap();
            let Some(wire::Body::StreamResult(result)) = result.body else {
                panic!("stream callback was blocked by the pending registration");
            };
            assert!(result.into_actr_result().unwrap().is_empty());

            let ok = || wire::Body::HostResult(Ok::<_, ActrError>(Vec::new()).into());
            wire::write_frame(&mut host, &frame(register.sequence, ok()))
                .await
                .unwrap();
            let send = wire::read_frame(&mut host).await.unwrap();
            let Some(wire::Body::HostRequest(request)) = send.body else {
                panic!("missing outbound stream chunk");
            };
            assert_eq!(request.operation(), wire::HostOperation::SendStream);
            assert_eq!(
                request.payload_type,
                actr_protocol::PayloadType::StreamLatencyFirst as i32
            );
            assert_eq!(
                actr_protocol::DataChunk::decode(request.payload.as_slice())
                    .unwrap()
                    .payload,
                b"outbound"[..]
            );
            wire::write_frame(&mut host, &frame(send.sequence, ok()))
                .await
                .unwrap();

            let unregister = wire::read_frame(&mut host).await.unwrap();
            let Some(wire::Body::HostRequest(request)) = unregister.body else {
                panic!("missing stream unregistration");
            };
            assert_eq!(request.operation(), wire::HostOperation::UnregisterStream);
            assert_eq!(request.subscription, subscription);
            // The Guest drops the unregistration future before the Host
            // sends its result.
            cancel_unregistration.notify_one();
            assert!(matches!(
                wire::read_frame(&mut host).await.unwrap().body,
                Some(wire::Body::InvokeResult(_))
            ));
            wire::write_frame(&mut host, &frame(unregister.sequence, ok()))
                .await
                .unwrap();
            wire::write_frame(
                &mut host,
                &frame(
                    2,
                    wire::Body::Invoke(wire::Invocation {
                        token: vec![4; wire::SESSION_BYTES],
                        kind: wire::InvocationKind::Ready as i32,
                        ..Default::default()
                    }),
                ),
            )
            .await
            .unwrap();
            let register = wire::read_frame(&mut host).await.unwrap();
            let Some(wire::Body::HostRequest(request)) = register.body else {
                panic!("the cancelled unregistration left the old callback active");
            };
            assert_eq!(request.operation(), wire::HostOperation::RegisterStream);
            assert_eq!(request.stream_id, "reply");
            assert_ne!(request.subscription, subscription);
            wire::write_frame(&mut host, &frame(register.sequence, ok()))
                .await
                .unwrap();
            assert!(matches!(
                wire::read_frame(&mut host).await.unwrap().body,
                Some(wire::Body::InvokeResult(_))
            ));

            wire::write_frame(&mut host, &frame(2, delivery(subscription)))
                .await
                .unwrap();
            let result = wire::read_frame(&mut host).await.unwrap();
            let Some(wire::Body::StreamResult(result)) = result.body else {
                panic!("missing draining-subscription result");
            };
            assert!(result.into_actr_result().unwrap().is_empty());
            let closed = wire::StreamClosed {
                stream_id: "reply".into(),
                subscription,
            };
            wire::write_frame(&mut host, &frame(3, wire::Body::StreamClosed(closed)))
                .await
                .unwrap();
            wire::write_frame(&mut host, &frame(4, delivery(subscription)))
                .await
                .unwrap();
            let result = wire::read_frame(&mut host).await.unwrap();
            let Some(wire::Body::StreamResult(result)) = result.body else {
                panic!("missing closed-subscription result");
            };
            assert!(matches!(
                result.into_actr_result(),
                Err(ActrError::NotFound(_))
            ));

            wire::write_frame(&mut host, &frame(3, wire::Body::Shutdown(wire::Empty {})))
                .await
                .unwrap();
            assert!(matches!(
                wire::read_frame(&mut host).await.unwrap().body,
                Some(wire::Body::ShutdownAck(_))
            ));
            task.await.unwrap().unwrap();
        })
        .await
        .unwrap();
    }

    struct CancelledRegistrationProbe {
        cancel: Arc<tokio::sync::Notify>,
        unregister_explicitly: bool,
    }

    #[async_trait]
    impl Workload for CancelledRegistrationProbe {
        type Dispatcher = Self;

        async fn on_start<C: Context>(&self, context: &C) -> ActrResult<()> {
            {
                let registration = context.register_stream("cancelled".into(), |_, _| {
                    Box::pin(async { panic!("abandoned registration callback must not run") })
                });
                tokio::pin!(registration);
                assert!(futures_util::poll!(&mut registration).is_pending());
                assert!(matches!(
                    context.unregister_stream("cancelled").await,
                    Err(ActrError::Unavailable(_))
                ));
                tokio::select! {
                    _ = self.cancel.notified() => {}
                    result = &mut registration => {
                        panic!("registration completed before cancellation: {result:?}")
                    }
                }
            }
            if self.unregister_explicitly {
                context.unregister_stream("cancelled").await?;
            }
            Ok(())
        }
    }

    #[async_trait]
    impl MessageDispatcher for CancelledRegistrationProbe {
        type Workload = Self;

        async fn dispatch<C: Context>(_: &Self, envelope: RpcEnvelope, _: &C) -> ActrResult<Bytes> {
            Err(ActrError::UnknownRoute(envelope.route_key))
        }
    }

    #[tokio::test]
    async fn cancelled_stream_registration_unregisters_before_invocation_returns() {
        tokio::time::timeout(Duration::from_secs(5), async {
            for unregister_explicitly in [false, true] {
                let (guest, mut host) = UnixStream::pair().unwrap();
                let cancel = Arc::new(tokio::sync::Notify::new());
                let task = tokio::spawn(run_connected(
                    CancelledRegistrationProbe {
                        cancel: Arc::clone(&cancel),
                        unregister_explicitly,
                    },
                    guest,
                ));
                let session = vec![7; wire::SESSION_BYTES];
                let frame = |sequence, body| wire::Frame {
                    session: session.clone(),
                    sequence,
                    body: Some(body),
                };
                wire::write_frame(
                    &mut host,
                    &frame(
                        0,
                        wire::Body::Hello(wire::Hello {
                            major: wire::MAJOR,
                            minor: wire::MINOR,
                            actr: Some(ActrId::default()),
                            capabilities: vec!["actr.stream.receive".into()],
                            max_inflight: 0,
                        }),
                    ),
                )
                .await
                .unwrap();
                assert!(matches!(
                    wire::read_frame(&mut host).await.unwrap().body,
                    Some(wire::Body::HelloAck(_))
                ));
                let token = vec![8; wire::SESSION_BYTES];
                wire::write_frame(
                    &mut host,
                    &frame(
                        1,
                        wire::Body::Invoke(wire::Invocation {
                            token: token.clone(),
                            kind: wire::InvocationKind::Start as i32,
                            ..Default::default()
                        }),
                    ),
                )
                .await
                .unwrap();

                let register_frame = wire::read_frame(&mut host).await.unwrap();
                let Some(wire::Body::HostRequest(register)) = register_frame.body else {
                    panic!("missing stream registration");
                };
                assert_eq!(register.operation(), wire::HostOperation::RegisterStream);
                assert_eq!(register.stream_id, "cancelled");
                // The Host has accepted the registration but has not sent its result.
                cancel.notify_one();

                let unregister_frame = wire::read_frame(&mut host).await.unwrap();
                let Some(wire::Body::HostRequest(unregister)) = unregister_frame.body else {
                    panic!("the invocation ended before unregistering the abandoned stream");
                };
                assert_eq!(
                    unregister.operation(),
                    wire::HostOperation::UnregisterStream
                );
                assert_eq!(unregister.token, token);
                assert_eq!(unregister.stream_id, register.stream_id);
                assert_eq!(unregister.subscription, register.subscription);

                let ok = || wire::Body::HostResult(Ok::<_, ActrError>(Vec::new()).into());
                wire::write_frame(&mut host, &frame(register_frame.sequence, ok()))
                    .await
                    .unwrap();
                wire::write_frame(
                    &mut host,
                    &frame(
                        1,
                        wire::Body::StreamDelivery(wire::StreamDelivery {
                            subscription: register.subscription,
                            sender: Some(ActrId::default()),
                            chunk: Some(actr_protocol::DataChunk {
                                stream_id: register.stream_id,
                                ..Default::default()
                            }),
                        }),
                    ),
                )
                .await
                .unwrap();
                let stream_result = wire::read_frame(&mut host).await.unwrap();
                let Some(wire::Body::StreamResult(result)) = stream_result.body else {
                    panic!("missing result for a chunk on an abandoned stream");
                };
                assert!(matches!(
                    result.into_actr_result(),
                    Err(ActrError::NotFound(_))
                ));

                wire::write_frame(&mut host, &frame(unregister_frame.sequence, ok()))
                    .await
                    .unwrap();
                let result = wire::read_frame(&mut host).await.unwrap();
                assert_eq!(result.sequence, 1);
                let Some(wire::Body::InvokeResult(result)) = result.body else {
                    panic!("missing invocation result after stream cleanup");
                };
                assert!(result.into_actr_result().unwrap().is_empty());
                wire::write_frame(&mut host, &frame(2, wire::Body::Shutdown(wire::Empty {})))
                    .await
                    .unwrap();
                assert!(matches!(
                    wire::read_frame(&mut host).await.unwrap().body,
                    Some(wire::Body::ShutdownAck(_))
                ));
                task.await.unwrap().unwrap();
            }
        })
        .await
        .unwrap();
    }

    struct SaturatedCleanupProbe {
        outcomes: mpsc::UnboundedSender<ActrResult<()>>,
    }

    #[async_trait]
    impl Workload for SaturatedCleanupProbe {
        type Dispatcher = Self;

        async fn on_start<C: Context>(&self, context: &C) -> ActrResult<()> {
            // Each registration has entered the wire queue when it is dropped.
            for stream_id in ["first", "second"] {
                let registration =
                    context.register_stream(stream_id.into(), |_, _| Box::pin(async { Ok(()) }));
                tokio::pin!(registration);
                assert!(futures_util::poll!(&mut registration).is_pending());
            }

            // Wait for both registration replies to cross IPC without
            // reviving the two abandoned registrations.
            context.https_request("barrier", Bytes::new()).await?;

            let (started, mut starts) = mpsc::unbounded_channel();
            for sequence in 0..wire::MAX_HOST_REQUESTS as u64 {
                let context = context.clone();
                let started = started.clone();
                let outcomes = self.outcomes.clone();
                tokio::spawn(async move {
                    let request = Self::send(&context, sequence);
                    tokio::pin!(request);
                    assert!(futures_util::poll!(&mut request).is_pending());
                    started.send(()).unwrap();
                    outcomes.send(request.await).unwrap();
                });
            }
            for _ in 0..wire::MAX_HOST_REQUESTS {
                starts.recv().await.unwrap();
            }
            assert!(matches!(
                context.https_request("overflow", Bytes::new()).await,
                Err(ActrError::Unavailable(_))
            ));
            Ok(())
        }

        async fn on_ready<C: Context>(&self, context: &C) -> ActrResult<()> {
            Self::send(context, wire::MAX_HOST_REQUESTS as u64).await
        }
    }

    impl SaturatedCleanupProbe {
        async fn send<C: Context>(context: &C, sequence: u64) -> ActrResult<()> {
            context
                .send_data_chunk(
                    &crate::Dest::Peer(ActrId::default()),
                    actr_protocol::DataChunk {
                        stream_id: "output".into(),
                        sequence,
                        ..Default::default()
                    },
                    actr_protocol::PayloadType::StreamReliable,
                )
                .await
        }
    }

    #[async_trait]
    impl MessageDispatcher for SaturatedCleanupProbe {
        type Workload = Self;

        async fn dispatch<C: Context>(_: &Self, envelope: RpcEnvelope, _: &C) -> ActrResult<Bytes> {
            Err(ActrError::UnknownRoute(envelope.route_key))
        }
    }

    #[tokio::test]
    async fn next_invocation_can_send_when_the_host_drops_old_calls() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (guest, mut host) = UnixStream::pair().unwrap();
            let (send_outcomes, mut outcomes) = mpsc::unbounded_channel();
            let task = tokio::spawn(run_connected(
                SaturatedCleanupProbe {
                    outcomes: send_outcomes,
                },
                guest,
            ));
            let session = vec![9; wire::SESSION_BYTES];
            let frame = |sequence, body| wire::Frame {
                session: session.clone(),
                sequence,
                body: Some(body),
            };
            let ok = || wire::Body::HostResult(Ok::<_, ActrError>(Vec::new()).into());
            wire::write_frame(
                &mut host,
                &frame(
                    0,
                    wire::Body::Hello(wire::Hello {
                        major: wire::MAJOR,
                        minor: wire::MINOR,
                        actr: Some(ActrId::default()),
                        capabilities: vec!["actr.stream.receive".into()],
                        max_inflight: 0,
                    }),
                ),
            )
            .await
            .unwrap();
            assert!(matches!(
                wire::read_frame(&mut host).await.unwrap().body,
                Some(wire::Body::HelloAck(_))
            ));
            wire::write_frame(
                &mut host,
                &frame(
                    1,
                    wire::Body::Invoke(wire::Invocation {
                        token: vec![10; wire::SESSION_BYTES],
                        kind: wire::InvocationKind::Start as i32,
                        ..Default::default()
                    }),
                ),
            )
            .await
            .unwrap();

            for stream_id in ["first", "second"] {
                let registration = wire::read_frame(&mut host).await.unwrap();
                let Some(wire::Body::HostRequest(request)) = registration.body else {
                    panic!("missing stream registration");
                };
                assert_eq!(request.operation(), wire::HostOperation::RegisterStream);
                assert_eq!(request.stream_id, stream_id);
                wire::write_frame(&mut host, &frame(registration.sequence, ok()))
                    .await
                    .unwrap();
            }
            let barrier = wire::read_frame(&mut host).await.unwrap();
            let Some(wire::Body::HostRequest(request)) = barrier.body else {
                panic!("missing registration barrier");
            };
            assert_eq!(request.alias, "barrier");
            wire::write_frame(&mut host, &frame(barrier.sequence, ok()))
                .await
                .unwrap();

            let mut pending = Vec::new();
            for _ in 0..wire::MAX_HOST_REQUESTS {
                let call = wire::read_frame(&mut host).await.unwrap();
                let Some(wire::Body::HostRequest(request)) = call.body else {
                    panic!("missing pending host request");
                };
                assert_eq!(request.operation(), wire::HostOperation::SendStream);
                pending.push(call.sequence);
            }

            let mut cleaned = Vec::new();
            for _ in 0..2 {
                let unregister = wire::read_frame(&mut host).await.unwrap();
                let Some(wire::Body::HostRequest(request)) = unregister.body else {
                    panic!("missing cleanup request");
                };
                assert_eq!(request.operation(), wire::HostOperation::UnregisterStream);
                cleaned.push(request.stream_id);
                wire::write_frame(&mut host, &frame(unregister.sequence, ok()))
                    .await
                    .unwrap();
            }
            cleaned.sort();
            assert_eq!(cleaned, ["first", "second"]);
            let result = wire::read_frame(&mut host).await.unwrap();
            let Some(wire::Body::InvokeResult(result)) = result.body else {
                panic!("missing invocation result");
            };
            result.into_actr_result().unwrap();

            // Match OciWorkload::invoke: abandon the old calls on InvokeResult.
            let next_token = vec![11; wire::SESSION_BYTES];
            let ready = wire::Invocation {
                token: next_token.clone(),
                kind: wire::InvocationKind::Ready as i32,
                ..Default::default()
            };
            wire::write_frame(&mut host, &frame(2, wire::Body::Invoke(ready)))
                .await
                .unwrap();
            let send = wire::read_frame(&mut host).await.unwrap();
            let Some(wire::Body::HostRequest(request)) = send.body else {
                panic!("next invocation could not send: {:?}", send.body);
            };
            assert_eq!(request.operation(), wire::HostOperation::SendStream);
            assert_eq!(request.token, next_token);
            // A stale failure must not complete the new send.
            let stale = Err::<Vec<u8>, _>(ActrError::PermissionDenied("old request".into()));
            wire::write_frame(
                &mut host,
                &frame(pending[0], wire::Body::HostResult(stale.into())),
            )
            .await
            .unwrap();
            wire::write_frame(&mut host, &frame(send.sequence, ok()))
                .await
                .unwrap();
            let completed = wire::read_frame(&mut host).await.unwrap();
            assert_eq!(completed.sequence, 2);
            let Some(wire::Body::InvokeResult(result)) = completed.body else {
                panic!("missing second invocation result");
            };
            result.into_actr_result().unwrap();

            let mut uncertain = std::collections::HashSet::new();
            for _ in 0..wire::MAX_HOST_REQUESTS {
                let Some(Err(ActrError::DeliveryUncertain { operation_id, .. })) =
                    outcomes.recv().await
                else {
                    panic!("an old send lost its uncertain delivery status");
                };
                assert!(uncertain.insert(operation_id));
            }
            for sequence in 0..wire::MAX_HOST_REQUESTS {
                assert!(uncertain.contains(&format!("output#{sequence}")));
            }

            wire::write_frame(&mut host, &frame(3, wire::Body::Shutdown(wire::Empty {})))
                .await
                .unwrap();
            assert!(matches!(
                wire::read_frame(&mut host).await.unwrap().body,
                Some(wire::Body::ShutdownAck(_))
            ));
            task.await.unwrap().unwrap();
        })
        .await
        .unwrap();
    }

    struct ConcurrentProbe {
        burst_barrier: Arc<tokio::sync::Barrier>,
        slow_release: Arc<tokio::sync::Notify>,
        slow_entered: Arc<tokio::sync::Notify>,
        dispatched_after_stop: Arc<AtomicBool>,
        stop_seen: Arc<AtomicBool>,
    }

    #[async_trait]
    impl Workload for ConcurrentProbe {
        type Dispatcher = Self;

        async fn on_stop<C: Context>(&self, _: &C) -> ActrResult<()> {
            self.stop_seen
                .store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    #[async_trait]
    impl MessageDispatcher for ConcurrentProbe {
        type Workload = Self;

        fn reply_mode_for_route(_: &str) -> ReplyMode {
            ReplyMode::Return
        }

        async fn dispatch<C: Context>(
            workload: &Self,
            envelope: RpcEnvelope,
            ctx: &C,
        ) -> ActrResult<Bytes> {
            match envelope.route_key.as_str() {
                "probe.HostCall" => {
                    let reply = ctx
                        .call_dependency("search", "search.Run", Bytes::from_static(b"q"))
                        .await?;
                    Ok(reply)
                }
                "probe.Fast" => Ok(Bytes::from(envelope.request_id.into_bytes())),
                "probe.Burst" => {
                    workload.burst_barrier.wait().await;
                    Ok(Bytes::from(envelope.request_id.into_bytes()))
                }
                "probe.Hold" => {
                    workload.slow_entered.notify_one();
                    workload.slow_release.notified().await;
                    Ok(Bytes::from_static(b"held-done"))
                }
                "probe.AfterStop" => {
                    workload
                        .dispatched_after_stop
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    Ok(Bytes::from_static(b"should-not-run"))
                }
                other => Err(ActrError::UnknownRoute(other.into())),
            }
        }
    }

    #[tokio::test]
    async fn concurrent_dispatches_avoid_head_of_line_blocking_and_write_queue_overflow() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let burst = wire::DEFAULT_MAX_INFLIGHT as usize;
            let (guest, mut host) = UnixStream::pair().unwrap();
            let probe = ConcurrentProbe {
                burst_barrier: Arc::new(tokio::sync::Barrier::new(burst)),
                slow_release: Arc::new(tokio::sync::Notify::new()),
                slow_entered: Arc::new(tokio::sync::Notify::new()),
                dispatched_after_stop: Arc::new(AtomicBool::new(false)),
                stop_seen: Arc::new(AtomicBool::new(false)),
            };
            let task = tokio::spawn(run_connected(probe, guest));
            let session = vec![21; wire::SESSION_BYTES];
            let frame = |sequence, body| wire::Frame {
                session: session.clone(),
                sequence,
                body: Some(body),
            };
            wire::write_frame(
                &mut host,
                &frame(
                    0,
                    wire::Body::Hello(wire::Hello {
                        major: wire::MAJOR,
                        minor: wire::MINOR,
                        actr: Some(ActrId::default()),
                        capabilities: vec!["actr.call".into(), "actr.receive".into()],
                        max_inflight: wire::DEFAULT_MAX_INFLIGHT,
                    }),
                ),
            )
            .await
            .unwrap();
            let ack = wire::read_frame(&mut host).await.unwrap();
            let Some(wire::Body::HelloAck(ack)) = ack.body else {
                panic!("expected HelloAck");
            };
            assert_eq!(ack.max_inflight, wire::DEFAULT_MAX_INFLIGHT);

            // Start & Ready barrier before concurrent Dispatch.
            for (seq, kind) in [
                (1u64, wire::InvocationKind::Start),
                (2u64, wire::InvocationKind::Ready),
            ] {
                wire::write_frame(
                    &mut host,
                    &frame(
                        seq,
                        wire::Body::Invoke(wire::Invocation {
                            token: vec![seq as u8; wire::SESSION_BYTES],
                            kind: kind as i32,
                            ..Default::default()
                        }),
                    ),
                )
                .await
                .unwrap();
                let res = wire::read_frame(&mut host).await.unwrap();
                assert_eq!(res.sequence, seq);
                let Some(wire::Body::InvokeResult(op)) = res.body else {
                    panic!("expected InvokeResult");
                };
                assert!(op.into_actr_result().unwrap().is_empty());
            }

            // 1. Send A blocked on a HostRequest, then B/C/D fast RPCs.
            wire::write_frame(
                &mut host,
                &frame(
                    3,
                    wire::Body::Invoke(wire::Invocation {
                        token: vec![3; wire::SESSION_BYTES],
                        kind: wire::InvocationKind::Dispatch as i32,
                        request_id: "slow-a".into(),
                        expects_response: true,
                        envelope: Some(RpcEnvelope {
                            route_key: "probe.HostCall".into(),
                            request_id: "slow-a".into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                ),
            )
            .await
            .unwrap();
            let host_req = wire::read_frame(&mut host).await.unwrap();
            let host_req_seq = host_req.sequence;
            assert!(matches!(host_req.body, Some(wire::Body::HostRequest(_))));

            for (offset, id) in ["fast-b", "fast-c", "fast-d"].into_iter().enumerate() {
                let seq = 4 + offset as u64;
                wire::write_frame(
                    &mut host,
                    &frame(
                        seq,
                        wire::Body::Invoke(wire::Invocation {
                            token: vec![seq as u8; wire::SESSION_BYTES],
                            kind: wire::InvocationKind::Dispatch as i32,
                            request_id: id.into(),
                            expects_response: true,
                            envelope: Some(RpcEnvelope {
                                route_key: "probe.Fast".into(),
                                request_id: id.into(),
                                ..Default::default()
                            }),
                            ..Default::default()
                        }),
                    ),
                )
                .await
                .unwrap();
            }

            // B, C, D must all finish promptly while A is still blocked on HostRequest.
            let mut fast_results = std::collections::BTreeMap::new();
            let fast_start = tokio::time::Instant::now();
            for _ in 0..3 {
                let res = wire::read_frame(&mut host).await.unwrap();
                let Some(wire::Body::InvokeResult(op)) = res.body else {
                    panic!("expected fast InvokeResult");
                };
                fast_results.insert(res.sequence, op.into_actr_result().unwrap());
            }
            assert!(
                fast_start.elapsed() < Duration::from_millis(200),
                "fast RPCs were blocked by slow HostRequest"
            );
            assert_eq!(fast_results[&4], b"fast-b");
            assert_eq!(fast_results[&5], b"fast-c");
            assert_eq!(fast_results[&6], b"fast-d");

            // Unblock A and verify its reply.
            wire::write_frame(
                &mut host,
                &frame(
                    host_req_seq,
                    wire::Body::HostResult(Ok::<_, ActrError>(b"search-res".to_vec()).into()),
                ),
            )
            .await
            .unwrap();
            let res_a = wire::read_frame(&mut host).await.unwrap();
            assert_eq!(res_a.sequence, 3);
            let Some(wire::Body::InvokeResult(op_a)) = res_a.body else {
                panic!("expected InvokeResult A");
            };
            assert_eq!(op_a.into_actr_result().unwrap(), b"search-res");

            // 2. Burst `max_inflight` concurrent dispatches that all release at one barrier
            // and reply simultaneously, ensuring outbound write queue never overflows.
            let base_seq = 10u64;
            for i in 0..burst {
                let seq = base_seq + i as u64;
                let id = format!("burst-{i}");
                wire::write_frame(
                    &mut host,
                    &frame(
                        seq,
                        wire::Body::Invoke(wire::Invocation {
                            token: vec![(i + 1) as u8; wire::SESSION_BYTES],
                            kind: wire::InvocationKind::Dispatch as i32,
                            request_id: id.clone(),
                            expects_response: true,
                            envelope: Some(RpcEnvelope {
                                route_key: "probe.Burst".into(),
                                request_id: id,
                                ..Default::default()
                            }),
                            ..Default::default()
                        }),
                    ),
                )
                .await
                .unwrap();
            }
            let mut burst_replies = std::collections::HashSet::new();
            for _ in 0..burst {
                let res = wire::read_frame(&mut host).await.unwrap();
                let Some(wire::Body::InvokeResult(op)) = res.body else {
                    panic!("expected burst InvokeResult");
                };
                let bytes = op.into_actr_result().unwrap();
                let expected = format!("burst-{}", res.sequence - base_seq);
                assert_eq!(bytes, expected.as_bytes());
                assert!(burst_replies.insert(res.sequence));
            }
            assert_eq!(burst_replies.len(), burst);

            wire::write_frame(
                &mut host,
                &frame(
                    base_seq + burst as u64,
                    wire::Body::Shutdown(wire::Empty {}),
                ),
            )
            .await
            .unwrap();
            assert!(matches!(
                wire::read_frame(&mut host).await.unwrap().body,
                Some(wire::Body::ShutdownAck(_))
            ));
            task.await.unwrap().unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn stop_and_shutdown_reject_new_dispatches_and_drain_in_flight() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (guest, mut host) = UnixStream::pair().unwrap();
            let slow_release = Arc::new(tokio::sync::Notify::new());
            let slow_entered = Arc::new(tokio::sync::Notify::new());
            let dispatched_after_stop = Arc::new(AtomicBool::new(false));
            let stop_seen = Arc::new(AtomicBool::new(false));
            let probe = ConcurrentProbe {
                burst_barrier: Arc::new(tokio::sync::Barrier::new(1)),
                slow_release: Arc::clone(&slow_release),
                slow_entered: Arc::clone(&slow_entered),
                dispatched_after_stop: Arc::clone(&dispatched_after_stop),
                stop_seen: Arc::clone(&stop_seen),
            };
            let task = tokio::spawn(run_connected(probe, guest));
            let session = vec![22; wire::SESSION_BYTES];
            let frame = |sequence, body| wire::Frame {
                session: session.clone(),
                sequence,
                body: Some(body),
            };
            wire::write_frame(
                &mut host,
                &frame(
                    0,
                    wire::Body::Hello(wire::Hello {
                        major: wire::MAJOR,
                        minor: wire::MINOR,
                        actr: Some(ActrId::default()),
                        capabilities: vec!["actr.receive".into()],
                        max_inflight: 16,
                    }),
                ),
            )
            .await
            .unwrap();
            let ack = wire::read_frame(&mut host).await.unwrap();
            let Some(wire::Body::HelloAck(ack)) = ack.body else {
                panic!("expected HelloAck");
            };
            assert_eq!(ack.max_inflight, 16);

            for (seq, kind) in [
                (1u64, wire::InvocationKind::Start),
                (2u64, wire::InvocationKind::Ready),
            ] {
                wire::write_frame(
                    &mut host,
                    &frame(
                        seq,
                        wire::Body::Invoke(wire::Invocation {
                            token: vec![seq as u8; wire::SESSION_BYTES],
                            kind: kind as i32,
                            ..Default::default()
                        }),
                    ),
                )
                .await
                .unwrap();
                assert!(matches!(
                    wire::read_frame(&mut host).await.unwrap().body,
                    Some(wire::Body::InvokeResult(_))
                ));
            }

            // Start an in-flight Dispatch (seq 3).
            wire::write_frame(
                &mut host,
                &frame(
                    3,
                    wire::Body::Invoke(wire::Invocation {
                        token: vec![3; wire::SESSION_BYTES],
                        kind: wire::InvocationKind::Dispatch as i32,
                        request_id: "hold".into(),
                        expects_response: true,
                        envelope: Some(RpcEnvelope {
                            route_key: "probe.Hold".into(),
                            request_id: "hold".into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                ),
            )
            .await
            .unwrap();
            slow_entered.notified().await;

            // Send Stop (seq 4) while seq 3 is still in flight, followed by a new Dispatch (seq 5).
            wire::write_frame(
                &mut host,
                &frame(
                    4,
                    wire::Body::Invoke(wire::Invocation {
                        token: vec![4; wire::SESSION_BYTES],
                        kind: wire::InvocationKind::Stop as i32,
                        ..Default::default()
                    }),
                ),
            )
            .await
            .unwrap();
            wire::write_frame(
                &mut host,
                &frame(
                    5,
                    wire::Body::Invoke(wire::Invocation {
                        token: vec![5; wire::SESSION_BYTES],
                        kind: wire::InvocationKind::Dispatch as i32,
                        request_id: "late".into(),
                        expects_response: true,
                        envelope: Some(RpcEnvelope {
                            route_key: "probe.AfterStop".into(),
                            request_id: "late".into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                ),
            )
            .await
            .unwrap();

            // Seq 5 must be rejected immediately without invoking dispatch, and Stop must not complete yet.
            let res5 = wire::read_frame(&mut host).await.unwrap();
            assert_eq!(res5.sequence, 5);
            let Some(wire::Body::InvokeResult(op5)) = res5.body else {
                panic!("expected rejected InvokeResult for seq 5");
            };
            assert!(matches!(
                op5.into_actr_result(),
                Err(ActrError::Unavailable(_))
            ));
            assert!(!dispatched_after_stop.load(std::sync::atomic::Ordering::SeqCst));
            assert!(!stop_seen.load(std::sync::atomic::Ordering::SeqCst));

            // Release in-flight seq 3; it must finish before Stop finishes.
            slow_release.notify_one();
            let res3 = wire::read_frame(&mut host).await.unwrap();
            assert_eq!(res3.sequence, 3);
            let Some(wire::Body::InvokeResult(op3)) = res3.body else {
                panic!("expected InvokeResult for seq 3");
            };
            assert_eq!(op3.into_actr_result().unwrap(), b"held-done");

            let res4 = wire::read_frame(&mut host).await.unwrap();
            assert_eq!(res4.sequence, 4);
            let Some(wire::Body::InvokeResult(op4)) = res4.body else {
                panic!("expected InvokeResult for Stop");
            };
            assert!(op4.into_actr_result().unwrap().is_empty());
            assert!(stop_seen.load(std::sync::atomic::Ordering::SeqCst));

            // Any Dispatch arriving after Stop is also rejected before ShutdownAck.
            wire::write_frame(
                &mut host,
                &frame(
                    6,
                    wire::Body::Invoke(wire::Invocation {
                        token: vec![6; wire::SESSION_BYTES],
                        kind: wire::InvocationKind::Dispatch as i32,
                        request_id: "after-stop".into(),
                        expects_response: true,
                        envelope: Some(RpcEnvelope {
                            route_key: "probe.AfterStop".into(),
                            request_id: "after-stop".into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                ),
            )
            .await
            .unwrap();
            let res6 = wire::read_frame(&mut host).await.unwrap();
            assert_eq!(res6.sequence, 6);
            let Some(wire::Body::InvokeResult(op6)) = res6.body else {
                panic!("expected rejected InvokeResult for seq 6");
            };
            assert!(matches!(
                op6.into_actr_result(),
                Err(ActrError::Unavailable(_))
            ));
            assert!(!dispatched_after_stop.load(std::sync::atomic::Ordering::SeqCst));

            wire::write_frame(&mut host, &frame(7, wire::Body::Shutdown(wire::Empty {})))
                .await
                .unwrap();
            assert!(matches!(
                wire::read_frame(&mut host).await.unwrap().body,
                Some(wire::Body::ShutdownAck(_))
            ));
            task.await.unwrap().unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn shutdown_directly_drains_in_flight_dispatches_before_ack() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (guest, mut host) = UnixStream::pair().unwrap();
            let slow_release = Arc::new(tokio::sync::Notify::new());
            let slow_entered = Arc::new(tokio::sync::Notify::new());
            let probe = ConcurrentProbe {
                burst_barrier: Arc::new(tokio::sync::Barrier::new(1)),
                slow_release: Arc::clone(&slow_release),
                slow_entered: Arc::clone(&slow_entered),
                dispatched_after_stop: Arc::new(AtomicBool::new(false)),
                stop_seen: Arc::new(AtomicBool::new(false)),
            };
            let task = tokio::spawn(run_connected(probe, guest));
            let session = vec![23; wire::SESSION_BYTES];
            let frame = |sequence, body| wire::Frame {
                session: session.clone(),
                sequence,
                body: Some(body),
            };
            wire::write_frame(
                &mut host,
                &frame(
                    0,
                    wire::Body::Hello(wire::Hello {
                        major: wire::MAJOR,
                        minor: wire::MINOR,
                        actr: Some(ActrId::default()),
                        capabilities: vec!["actr.receive".into()],
                        max_inflight: 16,
                    }),
                ),
            )
            .await
            .unwrap();
            let _ = wire::read_frame(&mut host).await.unwrap();
            for (seq, kind) in [
                (1u64, wire::InvocationKind::Start),
                (2u64, wire::InvocationKind::Ready),
            ] {
                wire::write_frame(
                    &mut host,
                    &frame(
                        seq,
                        wire::Body::Invoke(wire::Invocation {
                            token: vec![seq as u8; wire::SESSION_BYTES],
                            kind: kind as i32,
                            ..Default::default()
                        }),
                    ),
                )
                .await
                .unwrap();
                let _ = wire::read_frame(&mut host).await.unwrap();
            }

            wire::write_frame(
                &mut host,
                &frame(
                    3,
                    wire::Body::Invoke(wire::Invocation {
                        token: vec![3; wire::SESSION_BYTES],
                        kind: wire::InvocationKind::Dispatch as i32,
                        request_id: "hold".into(),
                        expects_response: true,
                        envelope: Some(RpcEnvelope {
                            route_key: "probe.Hold".into(),
                            request_id: "hold".into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                ),
            )
            .await
            .unwrap();
            slow_entered.notified().await;

            // Send Shutdown directly while seq 3 is in flight.
            wire::write_frame(&mut host, &frame(4, wire::Body::Shutdown(wire::Empty {})))
                .await
                .unwrap();
            // ShutdownAck must not arrive until seq 3 finishes.
            assert!(
                tokio::time::timeout(Duration::from_millis(50), wire::read_frame(&mut host))
                    .await
                    .is_err()
            );

            slow_release.notify_one();
            let res3 = wire::read_frame(&mut host).await.unwrap();
            assert_eq!(res3.sequence, 3);
            assert!(matches!(res3.body, Some(wire::Body::InvokeResult(_))));
            let ack = wire::read_frame(&mut host).await.unwrap();
            assert_eq!(ack.sequence, 4);
            assert!(matches!(ack.body, Some(wire::Body::ShutdownAck(_))));
            task.await.unwrap().unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn more_than_max_host_requests_concurrent_dispatches_can_each_call_host() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let count = wire::MAX_HOST_REQUESTS + 8; // 40 > 32
            let (guest, mut host) = UnixStream::pair().unwrap();
            let probe = ConcurrentProbe {
                burst_barrier: Arc::new(tokio::sync::Barrier::new(1)),
                slow_release: Arc::new(tokio::sync::Notify::new()),
                slow_entered: Arc::new(tokio::sync::Notify::new()),
                dispatched_after_stop: Arc::new(AtomicBool::new(false)),
                stop_seen: Arc::new(AtomicBool::new(false)),
            };
            let task = tokio::spawn(run_connected(probe, guest));
            let session = vec![24; wire::SESSION_BYTES];
            let frame = |sequence, body| wire::Frame {
                session: session.clone(),
                sequence,
                body: Some(body),
            };
            wire::write_frame(
                &mut host,
                &frame(
                    0,
                    wire::Body::Hello(wire::Hello {
                        major: wire::MAJOR,
                        minor: wire::MINOR,
                        actr: Some(ActrId::default()),
                        capabilities: vec!["actr.call".into(), "actr.receive".into()],
                        max_inflight: wire::DEFAULT_MAX_INFLIGHT,
                    }),
                ),
            )
            .await
            .unwrap();
            let _ = wire::read_frame(&mut host).await.unwrap();
            for (seq, kind) in [
                (1u64, wire::InvocationKind::Start),
                (2u64, wire::InvocationKind::Ready),
            ] {
                wire::write_frame(
                    &mut host,
                    &frame(
                        seq,
                        wire::Body::Invoke(wire::Invocation {
                            token: vec![seq as u8; wire::SESSION_BYTES],
                            kind: kind as i32,
                            ..Default::default()
                        }),
                    ),
                )
                .await
                .unwrap();
                let _ = wire::read_frame(&mut host).await.unwrap();
            }

            let base_seq = 10u64;
            for i in 0..count {
                let seq = base_seq + i as u64;
                let id = format!("hc-{i}");
                wire::write_frame(
                    &mut host,
                    &frame(
                        seq,
                        wire::Body::Invoke(wire::Invocation {
                            token: vec![(i + 1) as u8; wire::SESSION_BYTES],
                            kind: wire::InvocationKind::Dispatch as i32,
                            request_id: id.clone(),
                            expects_response: true,
                            envelope: Some(RpcEnvelope {
                                route_key: "probe.HostCall".into(),
                                request_id: id,
                                ..Default::default()
                            }),
                            ..Default::default()
                        }),
                    ),
                )
                .await
                .unwrap();
            }

            let mut host_req_seqs = Vec::with_capacity(count);
            for _ in 0..count {
                let req = wire::read_frame(&mut host).await.unwrap();
                assert!(
                    matches!(req.body, Some(wire::Body::HostRequest(_))),
                    "expected all {count} concurrent dispatches to issue HostRequest, got {:?}",
                    req.body
                );
                host_req_seqs.push(req.sequence);
            }
            for seq in host_req_seqs {
                wire::write_frame(
                    &mut host,
                    &frame(
                        seq,
                        wire::Body::HostResult(Ok::<_, ActrError>(b"ok".to_vec()).into()),
                    ),
                )
                .await
                .unwrap();
            }
            for _ in 0..count {
                let res = wire::read_frame(&mut host).await.unwrap();
                let Some(wire::Body::InvokeResult(op)) = res.body else {
                    panic!("expected InvokeResult");
                };
                assert_eq!(op.into_actr_result().unwrap(), b"ok");
            }

            wire::write_frame(
                &mut host,
                &frame(
                    base_seq + count as u64,
                    wire::Body::Shutdown(wire::Empty {}),
                ),
            )
            .await
            .unwrap();
            assert!(matches!(
                wire::read_frame(&mut host).await.unwrap().body,
                Some(wire::Body::ShutdownAck(_))
            ));
            task.await.unwrap().unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn pipelined_shutdown_during_stop_drain_completes_cleanly() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (guest, mut host) = UnixStream::pair().unwrap();
            let slow_release = Arc::new(tokio::sync::Notify::new());
            let slow_entered = Arc::new(tokio::sync::Notify::new());
            let stop_seen = Arc::new(AtomicBool::new(false));
            let probe = ConcurrentProbe {
                burst_barrier: Arc::new(tokio::sync::Barrier::new(1)),
                slow_release: Arc::clone(&slow_release),
                slow_entered: Arc::clone(&slow_entered),
                dispatched_after_stop: Arc::new(AtomicBool::new(false)),
                stop_seen: Arc::clone(&stop_seen),
            };
            let task = tokio::spawn(run_connected(probe, guest));
            let session = vec![25; wire::SESSION_BYTES];
            let frame = |sequence, body| wire::Frame {
                session: session.clone(),
                sequence,
                body: Some(body),
            };
            wire::write_frame(
                &mut host,
                &frame(
                    0,
                    wire::Body::Hello(wire::Hello {
                        major: wire::MAJOR,
                        minor: wire::MINOR,
                        actr: Some(ActrId::default()),
                        capabilities: vec!["actr.receive".into()],
                        max_inflight: 16,
                    }),
                ),
            )
            .await
            .unwrap();
            let _ = wire::read_frame(&mut host).await.unwrap();
            for (seq, kind) in [
                (1u64, wire::InvocationKind::Start),
                (2u64, wire::InvocationKind::Ready),
            ] {
                wire::write_frame(
                    &mut host,
                    &frame(
                        seq,
                        wire::Body::Invoke(wire::Invocation {
                            token: vec![seq as u8; wire::SESSION_BYTES],
                            kind: kind as i32,
                            ..Default::default()
                        }),
                    ),
                )
                .await
                .unwrap();
                let _ = wire::read_frame(&mut host).await.unwrap();
            }

            wire::write_frame(
                &mut host,
                &frame(
                    3,
                    wire::Body::Invoke(wire::Invocation {
                        token: vec![3; wire::SESSION_BYTES],
                        kind: wire::InvocationKind::Dispatch as i32,
                        request_id: "hold".into(),
                        expects_response: true,
                        envelope: Some(RpcEnvelope {
                            route_key: "probe.Hold".into(),
                            request_id: "hold".into(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                ),
            )
            .await
            .unwrap();
            slow_entered.notified().await;

            wire::write_frame(
                &mut host,
                &frame(
                    4,
                    wire::Body::Invoke(wire::Invocation {
                        token: vec![4; wire::SESSION_BYTES],
                        kind: wire::InvocationKind::Stop as i32,
                        ..Default::default()
                    }),
                ),
            )
            .await
            .unwrap();
            wire::write_frame(&mut host, &frame(5, wire::Body::Shutdown(wire::Empty {})))
                .await
                .unwrap();

            slow_release.notify_one();
            let res3 = wire::read_frame(&mut host).await.unwrap();
            assert_eq!(res3.sequence, 3);
            assert!(matches!(res3.body, Some(wire::Body::InvokeResult(_))));
            let res4 = wire::read_frame(&mut host).await.unwrap();
            assert_eq!(res4.sequence, 4);
            assert!(matches!(res4.body, Some(wire::Body::InvokeResult(_))));
            assert!(stop_seen.load(std::sync::atomic::Ordering::SeqCst));
            let ack5 = wire::read_frame(&mut host).await.unwrap();
            assert_eq!(ack5.sequence, 5);
            assert!(matches!(ack5.body, Some(wire::Body::ShutdownAck(_))));
            task.await.unwrap().unwrap();
        })
        .await
        .unwrap();
    }
}
