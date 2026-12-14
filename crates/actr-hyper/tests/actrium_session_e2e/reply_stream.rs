use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use actr_framework::{Bytes, Context, Dest};
use actr_hyper::actrium::{ActriumPeerSession, FrontSessionMetadata};
use actr_hyper::test_support::TestSignalingServer;
use actr_hyper::{ActrRef, FrontEventListener, FrontEventRouter, FrontServiceEvent};
use actr_protocol::{ActrId, ActrResult, DataChunk, PayloadType};
use actrium_runtime::{InMemorySessionService, ServicePolicies};
use tempfile::TempDir;
use tokio::sync::Notify;

use super::{
    AllowPolicies, EchoWorkload, READ, attach_params, front_type, make_service_config,
    register_node, service_type,
};

pub(super) const ROUTE: &str = "echo.stream";
const STREAM_ID: &str = "echo-reply";
const ACK: &[u8] = b"accepted";
const TEXT: &[u8] = b"background reply";
const TERMINAL: &[u8] = b"completed";

struct IgnoreEvents;

impl FrontEventListener for IgnoreEvents {
    fn on_event(&self, _event: FrontServiceEvent) {}
}

pub(super) async fn start_front_node(server: &TestSignalingServer, dir: &TempDir) -> ActrRef {
    let registered = register_node(server, dir, front_type(), EchoWorkload::default()).await;
    let policies = ServicePolicies {
        membership: Arc::new(AllowPolicies),
        authorize_attach: Arc::new(AllowPolicies),
        authorize_takeover: Arc::new(AllowPolicies),
        authorize_request: Arc::new(AllowPolicies),
        privacy: Arc::new(AllowPolicies),
        quota: Arc::new(AllowPolicies),
    };
    let service = InMemorySessionService::new(
        make_service_config(
            &registered.actr_id().to_string_repr(),
            registered.actrium_actr_signing_key().unwrap(),
        ),
        policies,
    )
    .unwrap();
    let router = FrontEventRouter::new([], Arc::new(IgnoreEvents));
    registered
        .with_actrium_front(service, router)
        .start()
        .await
        .unwrap()
}

pub(super) fn dispatch<C: Context>(ctx: &C, reply_ready: Arc<Notify>) -> ActrResult<Bytes> {
    let caller = ctx.caller_id().expect("the reply RPC has a caller").clone();
    let ctx = ctx.clone();
    tokio::spawn(async move {
        // The caller releases this only after receiving the RPC acknowledgement.
        reply_ready.notified().await;
        for (sequence, payload) in [(1, TEXT), (2, TERMINAL)] {
            ctx.send_data_chunk(
                &Dest::Peer(caller.clone()),
                DataChunk {
                    stream_id: STREAM_ID.into(),
                    sequence,
                    payload: Bytes::from_static(payload),
                    ..Default::default()
                },
                PayloadType::StreamReliable,
            )
            .await
            .expect("send the background reply frame");
        }
    });
    Ok(Bytes::from_static(ACK))
}

pub(super) async fn verify(
    front: &ActrRef,
    service: &ActrId,
    session: &Arc<ActriumPeerSession>,
    reply_ready: &Notify,
) {
    let mut receive = register_reply(front, service).await;
    assert_eq!(
        session
            .call(ROUTE, READ, Vec::new(), Duration::from_secs(10))
            .await
            .unwrap(),
        ACK
    );
    reply_ready.notify_one();
    expect_reply(&mut receive, service).await;
    front
        .app_context()
        .await
        .unregister_peer_stream(STREAM_ID)
        .unwrap();
}

async fn register_reply(
    front: &ActrRef,
    service: &ActrId,
) -> tokio::sync::mpsc::Receiver<(DataChunk, ActrId)> {
    let (send, receive) = tokio::sync::mpsc::channel(2);
    let ctx = front.app_context().await;
    ctx.register_peer_stream(
        STREAM_ID.into(),
        service.clone(),
        move |chunk, sender| {
            let send = send.clone();
            Box::pin(async move {
                send.send((chunk, sender))
                    .await
                    .expect("send to the test receiver");
                Ok(())
            })
        },
        || Box::pin(async { panic!("the test stream should not overflow its sequence history") }),
    )
    .unwrap();
    receive
}

async fn expect_reply(
    receive: &mut tokio::sync::mpsc::Receiver<(DataChunk, ActrId)>,
    service: &ActrId,
) {
    for (sequence, payload) in [(1, TEXT), (2, TERMINAL)] {
        let (chunk, sender) = tokio::time::timeout(Duration::from_secs(5), receive.recv())
            .await
            .expect("the Front receives the deferred reply frame")
            .unwrap();
        assert_eq!(sender, *service);
        assert_eq!(chunk.payload, Bytes::from_static(payload));
        assert_eq!(chunk.sequence, sequence);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ordinary_relay_replies_after_ack() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();
    let mut server = TestSignalingServer::start_with_relay().await.unwrap();
    server.pause_forwarding();
    let service_dir = TempDir::new().unwrap();
    let front_dir = TempDir::new().unwrap();
    let reply_ready = Arc::new(Notify::new());
    let service = start_ordinary_service(&server, &service_dir, reply_ready.clone()).await;
    let front = register_node(&server, &front_dir, front_type(), EchoWorkload::default())
        .await
        .start()
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while server.relay_connection_count() != 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both nodes connect to Relay");

    let target = service.actr_id();
    front.prepare_peer_rpc(&target, 15_000).await.unwrap();
    let mut receive = register_reply(&front, &target).await;
    let context = front.app_context().await;
    assert_eq!(
        context
            .call_raw(
                &Dest::Peer(target.clone()),
                ROUTE.into(),
                PayloadType::RpcReliable,
                Bytes::new(),
                10_000
            )
            .await
            .unwrap(),
        ACK,
    );
    reply_ready.notify_one();
    expect_reply(&mut receive, &target).await;
    for node in [front, service] {
        node.shutdown();
        node.wait_for_shutdown().await;
    }
    server.shutdown().await;
}

async fn start_ordinary_service(
    server: &TestSignalingServer,
    dir: &TempDir,
    reply_ready: Arc<Notify>,
) -> ActrRef {
    let params = attach_params();
    register_node(server, dir, service_type(), EchoWorkload { reply_ready })
        .await
        .with_ordinary_service_authorization(FrontSessionMetadata {
            service_type: service_type(),
            front_actr_type: front_type(),
            package_digest: params.package_digest,
            guest_digest: params.guest_digest,
            protocol_fingerprint: params.protocol_fingerprint,
            runtime: params.runtime,
            program_capabilities: BTreeSet::from([READ.to_owned()]),
            routes: BTreeMap::from([(ROUTE.to_owned(), BTreeSet::from([READ.to_owned()]))]),
        })
        .start()
        .await
        .unwrap()
}

const UPLOAD_TOTAL_BYTES: usize = 7 * 1024 * 1024;
const UPLOAD_CHUNK_BYTES: usize = 64 * 1024;
const UPLOAD_CHUNKS: usize = UPLOAD_TOTAL_BYTES / UPLOAD_CHUNK_BYTES;
const UPLOAD_STREAM_ID: &str = "attachment-upload-7mib";
const BEGIN_UPLOAD_ROUTE: &str = "upload.BeginUpload";
const FINISH_UPLOAD_ROUTE: &str = "upload.FinishUpload";
const UPLOAD_OK: &[u8] = b"upload-verified";

struct UploadWorkload {
    expected: Arc<Vec<u8>>,
    stalled: Arc<Notify>,
    release_stall: Arc<Notify>,
    received: Arc<std::sync::Mutex<Vec<u8>>>,
    sequences: Arc<std::sync::Mutex<Vec<u64>>>,
    chunks_done: Arc<tokio::sync::watch::Sender<usize>>,
}

#[async_trait::async_trait]
impl actr_framework::Workload for UploadWorkload {
    type Dispatcher = UploadDispatcher;
}

struct UploadDispatcher;

#[async_trait::async_trait]
impl actr_framework::MessageDispatcher for UploadDispatcher {
    type Workload = UploadWorkload;

    async fn dispatch<C: Context>(
        workload: &Self::Workload,
        envelope: actr_protocol::RpcEnvelope,
        ctx: &C,
    ) -> ActrResult<Bytes> {
        match envelope.route_key.as_str() {
            "echo" => Ok(envelope.payload.unwrap_or_default()),
            BEGIN_UPLOAD_ROUTE => {
                let stalled = workload.stalled.clone();
                let release_stall = workload.release_stall.clone();
                let received = workload.received.clone();
                let sequences = workload.sequences.clone();
                let chunks_done = workload.chunks_done.clone();
                ctx.register_stream(UPLOAD_STREAM_ID.into(), move |chunk, _sender| {
                    let stalled = stalled.clone();
                    let release_stall = release_stall.clone();
                    let received = received.clone();
                    let sequences = sequences.clone();
                    let chunks_done = chunks_done.clone();
                    Box::pin(async move {
                        if chunk.sequence == 1 {
                            stalled.notify_one();
                            release_stall.notified().await;
                        }
                        let count = {
                            let mut seqs = sequences.lock().unwrap();
                            seqs.push(chunk.sequence);
                            received.lock().unwrap().extend_from_slice(&chunk.payload);
                            seqs.len()
                        };
                        chunks_done.send_replace(count);
                        Ok(())
                    })
                })
                .await?;
                Ok(Bytes::from_static(ACK))
            }
            FINISH_UPLOAD_ROUTE => {
                let mut progress = workload.chunks_done.subscribe();
                tokio::time::timeout(Duration::from_secs(30), async {
                    while *progress.borrow_and_update() < UPLOAD_CHUNKS {
                        progress.changed().await.map_err(|_| {
                            actr_protocol::ActrError::Internal("upload aborted".into())
                        })?;
                    }
                    Ok::<(), actr_protocol::ActrError>(())
                })
                .await
                .map_err(|_| {
                    actr_protocol::ActrError::Internal("timed out waiting for upload chunks".into())
                })??;
                let expected_seqs: Vec<u64> = (1..=UPLOAD_CHUNKS as u64).collect();
                let actual_seqs = workload.sequences.lock().unwrap().clone();
                if actual_seqs != expected_seqs {
                    return Err(actr_protocol::ActrError::Internal(format!(
                        "out-of-order upload chunks: got {} sequences",
                        actual_seqs.len()
                    )));
                }
                {
                    let actual_bytes = workload.received.lock().unwrap();
                    if actual_bytes.as_slice() != workload.expected.as_slice() {
                        return Err(actr_protocol::ActrError::Internal(format!(
                            "uploaded content mismatch: got {} bytes, expected {}",
                            actual_bytes.len(),
                            workload.expected.len()
                        )));
                    }
                }
                let _ = ctx.unregister_stream(UPLOAD_STREAM_ID).await;
                Ok(Bytes::from_static(UPLOAD_OK))
            }
            other => Err(actr_protocol::ActrError::InvalidArgument(format!(
                "unknown route: {other}"
            ))),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relay_seven_mib_upload_survives_stalled_service_receiver_and_preserves_second_peer() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();
    let mut server = TestSignalingServer::start_with_relay().await.unwrap();
    server.pause_forwarding();

    let payload: Vec<u8> = (0..UPLOAD_TOTAL_BYTES)
        .map(|i| ((i.wrapping_mul(31) ^ (i >> 8)) & 0xff) as u8)
        .collect();
    let expected = Arc::new(payload);
    let stalled = Arc::new(Notify::new());
    let release_stall = Arc::new(Notify::new());
    let (chunks_done, _) = tokio::sync::watch::channel(0usize);

    let service_dir = TempDir::new().unwrap();
    let uploader_dir = TempDir::new().unwrap();
    let second_peer_dir = TempDir::new().unwrap();

    let params = attach_params();
    let service_hyper = actr_hyper::Hyper::new(actr_hyper::HyperConfig::new(
        service_dir.path(),
        Arc::new(actr_hyper::StaticTrust::dev_only()),
    ))
    .await
    .unwrap();
    let service = actr_hyper::Node::from_hyper(
        service_hyper,
        super::runtime_config(&service_dir, &server, service_type()),
    )
    .link(UploadWorkload {
        expected: expected.clone(),
        stalled: stalled.clone(),
        release_stall: release_stall.clone(),
        received: Arc::new(std::sync::Mutex::new(Vec::with_capacity(
            UPLOAD_TOTAL_BYTES,
        ))),
        sequences: Arc::new(std::sync::Mutex::new(Vec::with_capacity(UPLOAD_CHUNKS))),
        chunks_done: Arc::new(chunks_done),
    })
    .await
    .unwrap()
    .register(&format!("http://127.0.0.1:{}/issuer", server.port()))
    .await
    .unwrap()
    .with_ordinary_service_authorization(FrontSessionMetadata {
        service_type: service_type(),
        front_actr_type: front_type(),
        package_digest: params.package_digest,
        guest_digest: params.guest_digest,
        protocol_fingerprint: params.protocol_fingerprint,
        runtime: params.runtime,
        program_capabilities: BTreeSet::from([
            READ.to_owned(),
            "host:service-stream.send".to_owned(),
        ]),
        routes: BTreeMap::from([
            (
                BEGIN_UPLOAD_ROUTE.to_owned(),
                BTreeSet::from([READ.to_owned()]),
            ),
            (
                FINISH_UPLOAD_ROUTE.to_owned(),
                BTreeSet::from([READ.to_owned()]),
            ),
            ("echo".to_owned(), BTreeSet::from([READ.to_owned()])),
        ]),
    })
    .start()
    .await
    .unwrap();

    let uploader = register_node(
        &server,
        &uploader_dir,
        front_type(),
        EchoWorkload::default(),
    )
    .await
    .start()
    .await
    .unwrap();
    let second_peer = register_node(
        &server,
        &second_peer_dir,
        front_type(),
        EchoWorkload::default(),
    )
    .await
    .start()
    .await
    .unwrap();

    tokio::time::timeout(Duration::from_secs(30), async {
        while server.relay_connection_count() != 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("all three nodes connect to Relay");

    let target = service.actr_id();
    uploader.prepare_peer_rpc(&target, 15_000).await.unwrap();
    second_peer.prepare_peer_rpc(&target, 15_000).await.unwrap();

    let uploader_ctx = uploader.app_context().await;
    let second_ctx = second_peer.app_context().await;

    assert_eq!(
        uploader_ctx
            .call_raw(
                &Dest::Peer(target.clone()),
                BEGIN_UPLOAD_ROUTE.into(),
                PayloadType::RpcReliable,
                Bytes::new(),
                10_000,
            )
            .await
            .unwrap(),
        ACK
    );

    // Stream all 7 MiB (112 x 64 KiB chunks > 16) over Relay while the Service
    // receiver is stalled on chunk 1.
    let (sent_tx, mut sent_rx) = tokio::sync::watch::channel(0usize);
    let send_ctx = uploader_ctx.clone();
    let send_target = target.clone();
    let send_payload = expected.clone();
    let sender = tokio::spawn(async move {
        for index in 0..UPLOAD_CHUNKS {
            let start = index * UPLOAD_CHUNK_BYTES;
            let end = start + UPLOAD_CHUNK_BYTES;
            send_ctx
                .send_data_chunk(
                    &Dest::Peer(send_target.clone()),
                    DataChunk {
                        stream_id: UPLOAD_STREAM_ID.into(),
                        sequence: (index + 1) as u64,
                        payload: Bytes::copy_from_slice(&send_payload[start..end]),
                        ..Default::default()
                    },
                    PayloadType::StreamReliable,
                )
                .await
                .expect("send upload chunk over Relay");
            let _ = sent_tx.send(index + 1);
        }
    });

    tokio::time::timeout(Duration::from_secs(10), stalled.notified())
        .await
        .expect("Service receiver should stall on chunk 1");

    // Wait until the uploader has pushed more than 16 chunks while the Service
    // stream callback is still stalled. With default node capacities (64 stream
    // worker slots + 100 lane slots), downstream queues can absorb these chunks;
    // Relay-queue backlog past 16 slots is exercised deterministically by the
    // 200-frame unit test in `wire/relay_tests.rs`, while this E2E test verifies
    // 7 MiB Relay upload integrity, ordered delivery, `FinishUpload`, and
    // concurrent second-peer RPC progress.
    tokio::time::timeout(Duration::from_secs(10), async {
        while *sent_rx.borrow_and_update() < 32 {
            sent_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("uploader should push more than 16 chunks while receiver is stalled");

    // Second peer continues making progress over the shared Relay while upload is stalled.
    assert_eq!(
        second_ctx
            .call_raw(
                &Dest::Peer(target.clone()),
                "echo".into(),
                PayloadType::RpcReliable,
                Bytes::from_static(b"second-peer-during-stall"),
                10_000,
            )
            .await
            .unwrap(),
        Bytes::from_static(b"second-peer-during-stall")
    );

    release_stall.notify_one();
    tokio::time::timeout(Duration::from_secs(30), sender)
        .await
        .expect("7 MiB upload sender should finish")
        .unwrap();

    assert_eq!(
        uploader_ctx
            .call_raw(
                &Dest::Peer(target.clone()),
                FINISH_UPLOAD_ROUTE.into(),
                PayloadType::RpcReliable,
                Bytes::new(),
                30_000,
            )
            .await
            .unwrap(),
        UPLOAD_OK
    );

    assert_eq!(
        second_ctx
            .call_raw(
                &Dest::Peer(target.clone()),
                "echo".into(),
                PayloadType::RpcReliable,
                Bytes::from_static(b"second-peer-after-upload"),
                10_000,
            )
            .await
            .unwrap(),
        Bytes::from_static(b"second-peer-after-upload")
    );

    for node in [uploader, second_peer, service] {
        node.shutdown();
        node.wait_for_shutdown().await;
    }
    server.shutdown().await;
}
