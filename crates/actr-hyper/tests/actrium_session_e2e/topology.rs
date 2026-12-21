use super::*;
use actr_hyper::actrium::ActriumPeerSession;
use actr_hyper::topology::TabTopology;
use actr_protocol::DataChunk;
use std::sync::{
    OnceLock,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

const FORWARD_STREAM_ID: &str = "topology-forward-stream";

#[derive(Default, Clone)]
struct Forwarder {
    downstream: Arc<OnceLock<Arc<ActriumPeerSession>>>,
    hits: Arc<AtomicUsize>,
    next_seq: Arc<AtomicU64>,
}

impl Workload for Forwarder {
    type Dispatcher = Self;
}

#[async_trait]
impl MessageDispatcher for Forwarder {
    type Workload = Self;

    async fn dispatch<C: Context>(
        workload: &Self,
        envelope: RpcEnvelope,
        _ctx: &C,
    ) -> actr_protocol::ActrResult<Bytes> {
        workload.hits.fetch_add(1, Ordering::SeqCst);
        let session = workload.downstream.get().unwrap();
        let payload = envelope.payload.unwrap_or_default().to_vec();
        if payload.starts_with(b"tell:") {
            session.tell("echo", READ, payload).await?;
            return Ok(Bytes::from_static(b"told"));
        }
        if payload.starts_with(b"chunk:") {
            let sequence = workload.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
            let chunk = DataChunk {
                stream_id: FORWARD_STREAM_ID.into(),
                sequence,
                payload: payload.into(),
                ..Default::default()
            };
            session
                .send_data_chunk(
                    "echo",
                    READ,
                    chunk,
                    PayloadType::StreamReliable,
                    Duration::from_secs(5),
                )
                .await?;
            return Ok(Bytes::from_static(b"chunked"));
        }
        session
            .call("echo", READ, payload, Duration::from_secs(5))
            .await
            .map(Bytes::from)
    }
}

#[derive(Clone)]
struct SinkWorkload {
    tells: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
}

impl Workload for SinkWorkload {
    type Dispatcher = Self;
}

#[async_trait]
impl MessageDispatcher for SinkWorkload {
    type Workload = Self;

    async fn dispatch<C: Context>(
        workload: &Self,
        envelope: RpcEnvelope,
        _ctx: &C,
    ) -> actr_protocol::ActrResult<Bytes> {
        let payload = envelope.payload.unwrap_or_default();
        if payload.starts_with(b"tell:") {
            let _ = workload.tells.send(payload.to_vec());
        }
        Ok(payload)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn topology_attached_forwarder_inherits_each_request_on_the_same_session() {
    let mut server = TestSignalingServer::start_with_relay().await.unwrap();
    server.pause_forwarding();
    let dirs = [
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
    ];
    let sink_type = ActrType {
        name: "Sink".into(),
        ..service_type()
    };
    let forwarder = Forwarder::default();
    let (tell_tx, mut tell_rx) = tokio::sync::mpsc::unbounded_channel();
    let sink_workload = SinkWorkload { tells: tell_tx };
    let front = start_front_node(&server, &dirs[0], Default::default()).await;
    let (middle, middle_id, _) = start_registered_service(
        register_node(&server, &dirs[1], service_type(), forwarder.clone()).await,
        Duration::from_secs(30),
    )
    .await;
    let (sink, sink_id, _) = start_registered_service(
        register_node(&server, &dirs[2], sink_type.clone(), sink_workload).await,
        Duration::from_secs(30),
    )
    .await;
    let (standalone_sink, standalone_sink_id, _) = start_registered_service(
        register_node(
            &server,
            &dirs[3],
            sink_type.clone(),
            EchoWorkload::default(),
        )
        .await,
        Duration::from_secs(30),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(30), async {
        while server.relay_connection_count() != 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::unbounded_channel();
    sink.app_context()
        .await
        .register_stream(FORWARD_STREAM_ID.into(), move |chunk, _| {
            let chunk_tx = chunk_tx.clone();
            Box::pin(async move {
                let _ = chunk_tx.send(chunk.payload.to_vec());
                Ok(())
            })
        })
        .await
        .unwrap();

    let tab = Arc::new(TabTopology::new(vec![
        (front_type(), service_type()),
        (service_type(), sink_type),
    ]));
    front.bind_tab_topology(tab.clone()).unwrap();
    let downstream = middle
        .attach_actrium(&sink_id, attach_params())
        .await
        .unwrap();
    let standalone_downstream = middle
        .attach_actrium(&standalone_sink_id, attach_params())
        .await
        .unwrap();
    assert!(forwarder.downstream.set(downstream.clone()).is_ok());
    let upstream = front
        .attach_actrium(&middle_id, attach_params())
        .await
        .unwrap();
    let full = tab.edges();
    let restricted = vec![(
        "test-publisher/ActriumFront".into(),
        "test-publisher/ActriumService".into(),
    )];

    // 1. On first contact with sink (no tab, no cached graph for middle),
    //    only A -> B is selected. A -> B must succeed (middle runs) while
    //    B -> C is denied for Call, Tell, and session DataChunk.
    tab.select(restricted.clone()).unwrap();
    let denied_call = upstream
        .call("echo", READ, b"forward".to_vec(), Duration::from_secs(10))
        .await;
    assert!(
        matches!(
            denied_call,
            Err(actr_protocol::ActrError::PermissionDenied(_))
        ),
        "{denied_call:?}"
    );
    assert_eq!(forwarder.hits.load(Ordering::SeqCst), 1);

    assert_eq!(
        upstream
            .call(
                "echo",
                READ,
                b"tell:blocked".to_vec(),
                Duration::from_secs(10)
            )
            .await
            .unwrap(),
        b"told"
    );
    assert_eq!(forwarder.hits.load(Ordering::SeqCst), 2);
    assert_eq!(
        upstream
            .call(
                "echo",
                READ,
                b"chunk:blocked".to_vec(),
                Duration::from_secs(10)
            )
            .await
            .unwrap(),
        b"chunked"
    );
    assert_eq!(forwarder.hits.load(Ordering::SeqCst), 3);

    // Standalone traffic outside any tab-originated invocation stays separate.
    assert_eq!(
        standalone_downstream
            .call(
                "echo",
                READ,
                b"standalone".to_vec(),
                Duration::from_secs(10)
            )
            .await
            .unwrap(),
        b"standalone"
    );

    // 2. Selecting both A -> B and B -> C allows Call, Tell, and DataChunk.
    //    The first Tell and DataChunk received at the sink must be the allowed
    //    ones — proving the blocked ones above were rejected on first contact.
    tab.select(full.clone()).unwrap();
    assert_eq!(
        upstream
            .call("echo", READ, b"forward".to_vec(), Duration::from_secs(10))
            .await
            .unwrap(),
        b"forward"
    );
    assert_eq!(forwarder.hits.load(Ordering::SeqCst), 4);

    assert_eq!(
        upstream
            .call(
                "echo",
                READ,
                b"tell:allowed".to_vec(),
                Duration::from_secs(10)
            )
            .await
            .unwrap(),
        b"told"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), tell_rx.recv())
            .await
            .expect("allowed forwarded tell should arrive at sink"),
        Some(b"tell:allowed".to_vec())
    );
    assert!(tell_rx.try_recv().is_err());

    assert_eq!(
        upstream
            .call(
                "echo",
                READ,
                b"chunk:allowed".to_vec(),
                Duration::from_secs(10)
            )
            .await
            .unwrap(),
        b"chunked"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), chunk_rx.recv())
            .await
            .expect("allowed forwarded stream chunk should arrive at sink"),
        Some(b"chunk:allowed".to_vec())
    );
    assert!(chunk_rx.try_recv().is_err());

    // 3. Deselecting B -> C again denies the next forwarded call.
    tab.select(restricted).unwrap();
    let denied_again = upstream
        .call("echo", READ, b"forward".to_vec(), Duration::from_secs(10))
        .await;
    assert!(
        matches!(
            denied_again,
            Err(actr_protocol::ActrError::PermissionDenied(_))
        ),
        "{denied_again:?}"
    );
    assert_eq!(forwarder.hits.load(Ordering::SeqCst), 7);

    upstream.detach().await.unwrap();
    downstream.detach().await.unwrap();
    standalone_downstream.detach().await.unwrap();
    for node in [front, middle, sink, standalone_sink] {
        node.shutdown();
        node.wait_for_shutdown().await;
    }
    server.shutdown().await;
}

#[derive(Default, Clone)]
struct SpawnForwarder {
    downstream: Arc<OnceLock<Arc<ActriumPeerSession>>>,
    hits: Arc<AtomicUsize>,
    next_seq: Arc<AtomicU64>,
}

impl Workload for SpawnForwarder {
    type Dispatcher = Self;
}

#[async_trait]
impl MessageDispatcher for SpawnForwarder {
    type Workload = Self;

    async fn dispatch<C: Context>(
        workload: &Self,
        envelope: RpcEnvelope,
        ctx: &C,
    ) -> actr_protocol::ActrResult<Bytes> {
        workload.hits.fetch_add(1, Ordering::SeqCst);
        let session = workload.downstream.get().unwrap().clone();
        let payload = envelope.payload.unwrap_or_default().to_vec();

        if payload.starts_with(b"spawn-ctx-inside:") {
            // Move ctx into the spawned task first (leaving INVOCATION_GRAPH)
            // and bind the session explicitly inside the child task.
            let ctx = ctx.clone();
            return tokio::spawn(async move {
                session
                    .for_context(&ctx)
                    .call("echo", READ, payload, Duration::from_secs(5))
                    .await
                    .map(Bytes::from)
            })
            .await
            .map_err(|error| actr_protocol::ActrError::Internal(error.to_string()))?;
        }

        if payload.starts_with(b"spawn-scope:") {
            // Propagate the explicitly bound graph via ScopedActriumPeerSession::scope
            // so even direct session.call(...) inside the spawned task inherits it.
            let scoped = session.for_invocation();
            return tokio::spawn(scoped.scope(async move {
                session
                    .call("echo", READ, payload, Duration::from_secs(5))
                    .await
                    .map(Bytes::from)
            }))
            .await
            .map_err(|error| actr_protocol::ActrError::Internal(error.to_string()))?;
        }

        if payload.starts_with(b"tell:") {
            let forward = session.for_context(ctx);
            return tokio::spawn(async move {
                forward.tell("echo", READ, payload).await?;
                Ok(Bytes::from_static(b"told"))
            })
            .await
            .map_err(|error| actr_protocol::ActrError::Internal(error.to_string()))?;
        }

        if payload.starts_with(b"chunk:") {
            let forward = session.for_context(ctx);
            let sequence = workload.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
            return tokio::spawn(async move {
                let chunk = DataChunk {
                    stream_id: FORWARD_STREAM_ID.into(),
                    sequence,
                    payload: payload.into(),
                    ..Default::default()
                };
                forward
                    .send_data_chunk(
                        "echo",
                        READ,
                        chunk,
                        PayloadType::StreamReliable,
                        Duration::from_secs(5),
                    )
                    .await?;
                Ok(Bytes::from_static(b"chunked"))
            })
            .await
            .map_err(|error| actr_protocol::ActrError::Internal(error.to_string()))?;
        }

        let forward = session.for_context(ctx);
        tokio::spawn(async move {
            forward
                .call("echo", READ, payload, Duration::from_secs(5))
                .await
                .map(Bytes::from)
        })
        .await
        .map_err(|error| actr_protocol::ActrError::Internal(error.to_string()))?
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn topology_attached_forwarder_preserves_graph_across_tokio_spawn() {
    let mut server = TestSignalingServer::start_with_relay().await.unwrap();
    server.pause_forwarding();
    let dirs = [
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
    ];
    let sink_type = ActrType {
        name: "Sink".into(),
        ..service_type()
    };
    let forwarder = SpawnForwarder::default();
    let (tell_tx, mut tell_rx) = tokio::sync::mpsc::unbounded_channel();
    let sink_workload = SinkWorkload { tells: tell_tx };
    let front = start_front_node(&server, &dirs[0], Default::default()).await;
    let (middle, middle_id, _) = start_registered_service(
        register_node(&server, &dirs[1], service_type(), forwarder.clone()).await,
        Duration::from_secs(30),
    )
    .await;
    let (sink, sink_id, _) = start_registered_service(
        register_node(&server, &dirs[2], sink_type.clone(), sink_workload).await,
        Duration::from_secs(30),
    )
    .await;
    let (standalone_sink, standalone_sink_id, _) = start_registered_service(
        register_node(
            &server,
            &dirs[3],
            sink_type.clone(),
            EchoWorkload::default(),
        )
        .await,
        Duration::from_secs(30),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(30), async {
        while server.relay_connection_count() != 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::unbounded_channel();
    sink.app_context()
        .await
        .register_stream(FORWARD_STREAM_ID.into(), move |chunk, _| {
            let chunk_tx = chunk_tx.clone();
            Box::pin(async move {
                let _ = chunk_tx.send(chunk.payload.to_vec());
                Ok(())
            })
        })
        .await
        .unwrap();

    let tab = Arc::new(TabTopology::new(vec![
        (front_type(), service_type()),
        (service_type(), sink_type),
    ]));
    front.bind_tab_topology(tab.clone()).unwrap();
    let downstream = middle
        .attach_actrium(&sink_id, attach_params())
        .await
        .unwrap();
    let standalone_downstream = middle
        .attach_actrium(&standalone_sink_id, attach_params())
        .await
        .unwrap();
    assert!(forwarder.downstream.set(downstream.clone()).is_ok());
    let upstream = front
        .attach_actrium(&middle_id, attach_params())
        .await
        .unwrap();
    let full = tab.edges();
    let restricted = vec![(
        "test-publisher/ActriumFront".into(),
        "test-publisher/ActriumService".into(),
    )];

    // 1. On first contact with sink, only A -> B is selected.
    //    A -> B succeeds and spawns a child task; B -> C must be denied across
    //    tokio::spawn for all explicit binding forms, Tell, and DataChunk.
    tab.select(restricted.clone()).unwrap();
    for (index, payload) in [
        b"spawn-ctx-before:1".as_slice(),
        b"spawn-ctx-inside:1".as_slice(),
        b"spawn-scope:1".as_slice(),
    ]
    .into_iter()
    .enumerate()
    {
        let result = upstream
            .call("echo", READ, payload.to_vec(), Duration::from_secs(10))
            .await;
        assert!(
            matches!(result, Err(actr_protocol::ActrError::PermissionDenied(_))),
            "{result:?}"
        );
        assert_eq!(forwarder.hits.load(Ordering::SeqCst), index + 1);
    }

    assert_eq!(
        upstream
            .call(
                "echo",
                READ,
                b"tell:spawn-blocked".to_vec(),
                Duration::from_secs(10)
            )
            .await
            .unwrap(),
        b"told"
    );
    assert_eq!(
        upstream
            .call(
                "echo",
                READ,
                b"chunk:spawn-blocked".to_vec(),
                Duration::from_secs(10)
            )
            .await
            .unwrap(),
        b"chunked"
    );
    assert_eq!(forwarder.hits.load(Ordering::SeqCst), 5);

    // Standalone spawned forwarding outside any tab invocation stays separate.
    let standalone_forward = standalone_downstream.for_invocation();
    let standalone_reply = tokio::spawn(async move {
        standalone_forward
            .call(
                "echo",
                READ,
                b"standalone-spawn".to_vec(),
                Duration::from_secs(10),
            )
            .await
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(standalone_reply, b"standalone-spawn");

    // 2. Selecting both A -> B and B -> C allows all spawned operations.
    tab.select(full).unwrap();
    for payload in [
        b"spawn-ctx-before:2".as_slice(),
        b"spawn-ctx-inside:2".as_slice(),
        b"spawn-scope:2".as_slice(),
    ] {
        let reply = upstream
            .call("echo", READ, payload.to_vec(), Duration::from_secs(10))
            .await
            .unwrap();
        assert_eq!(reply, payload);
    }

    assert_eq!(
        upstream
            .call(
                "echo",
                READ,
                b"tell:spawn-allowed".to_vec(),
                Duration::from_secs(10)
            )
            .await
            .unwrap(),
        b"told"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), tell_rx.recv())
            .await
            .expect("allowed spawned tell should arrive at sink"),
        Some(b"tell:spawn-allowed".to_vec())
    );
    assert!(tell_rx.try_recv().is_err());

    assert_eq!(
        upstream
            .call(
                "echo",
                READ,
                b"chunk:spawn-allowed".to_vec(),
                Duration::from_secs(10)
            )
            .await
            .unwrap(),
        b"chunked"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), chunk_rx.recv())
            .await
            .expect("allowed spawned stream chunk should arrive at sink"),
        Some(b"chunk:spawn-allowed".to_vec())
    );
    assert!(chunk_rx.try_recv().is_err());

    // 3. Deselecting B -> C denies spawned forwarding again.
    tab.select(restricted).unwrap();
    let denied_again = upstream
        .call(
            "echo",
            READ,
            b"spawn-ctx-inside:3".to_vec(),
            Duration::from_secs(10),
        )
        .await;
    assert!(
        matches!(
            denied_again,
            Err(actr_protocol::ActrError::PermissionDenied(_))
        ),
        "{denied_again:?}"
    );
    assert_eq!(forwarder.hits.load(Ordering::SeqCst), 11);

    upstream.detach().await.unwrap();
    downstream.detach().await.unwrap();
    standalone_downstream.detach().await.unwrap();
    for node in [front, middle, sink, standalone_sink] {
        node.shutdown();
        node.wait_for_shutdown().await;
    }
    server.shutdown().await;
}
