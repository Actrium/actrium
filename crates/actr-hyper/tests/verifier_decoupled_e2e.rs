//! End-to-end verification that online Verifier availability is decoupled from
//! live RPC, DataStream, and MediaStream execution while Realm ACL and Tab
//! topology enforcement remain intact.
//!
//! All tests configure a mixed App Profile `VerifierBinding`
//! (`allow_unbound_streams: false`) pointed at a closed local HTTPS port so the
//! Verifier is genuinely configured and completely offline.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use actr_framework::{
    Bytes, Context, Dest, MediaSample, MediaType, MessageDispatcher, WebRtcNetworkPath, Workload,
};
use actr_hyper::test_support::{TestRtcControl, TestSignalingServer};
use actr_hyper::topology::TabTopology;
use actr_hyper::{ActrRef, Hyper, HyperConfig, Node, StaticTrust};
use actr_protocol::acl_rule::{Permission, SourceRealm};
use actr_protocol::verifier::{RealmVerifier, VerifierBinding};
use actr_protocol::{Acl, AclRule, ActrError, ActrType, DataChunk, PayloadType, RpcEnvelope};
use async_trait::async_trait;
use tempfile::TempDir;
use tokio::sync::Notify;

const REALM: &str = "verifier-decoupled@example.test";

fn service_type() -> ActrType {
    ActrType {
        publisher: "test-publisher".into(),
        name: "DecoupledService".into(),
        version: "1.0.0".into(),
    }
}

fn front_type() -> ActrType {
    ActrType {
        publisher: "test-publisher".into(),
        name: "DecoupledFront".into(),
        version: "1.0.0".into(),
    }
}

fn denied_caller_type() -> ActrType {
    ActrType {
        publisher: "test-publisher".into(),
        name: "DeniedCaller".into(),
        version: "1.0.0".into(),
    }
}

/// Build a valid mixed App Profile `VerifierBinding` (`allow_unbound_streams: false`)
/// pointing at an immediately-closed loopback HTTPS port so the Verifier is offline.
fn offline_mixed_verifier_binding() -> VerifierBinding {
    let port = loop {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        if port != 0 && port != 443 {
            break port;
        }
    };
    let signing_key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
    let binding = VerifierBinding {
        config: RealmVerifier {
            url: format!("https://127.0.0.1:{port}"),
            public_key: hex::encode(signing_key.verifying_key().to_bytes()),
            policy_digest: "11".repeat(32),
        },
        profile_sequence: 1,
        allow_unbound_streams: false,
    };
    binding
        .config
        .validate()
        .expect("offline verifier binding must have canonical HTTPS URL");
    binding
}

#[derive(Clone, Default)]
struct TestWorkload {
    tells: Option<tokio::sync::mpsc::UnboundedSender<Vec<u8>>>,
    slow_entered: Option<Arc<Notify>>,
    slow_release: Option<Arc<Notify>>,
}

#[async_trait]
impl Workload for TestWorkload {
    type Dispatcher = TestDispatcher;
}

struct TestDispatcher;

#[async_trait]
impl MessageDispatcher for TestDispatcher {
    type Workload = TestWorkload;

    async fn dispatch<C: Context>(
        workload: &Self::Workload,
        envelope: RpcEnvelope,
        _ctx: &C,
    ) -> actr_protocol::ActrResult<Bytes> {
        let payload = envelope.payload.unwrap_or_default();
        match envelope.route_key.as_str() {
            "echo" => Ok(payload),
            "tell" => {
                if let Some(tells) = &workload.tells {
                    let _ = tells.send(payload.to_vec());
                }
                Ok(Bytes::new())
            }
            "slow" => {
                if let Some(release) = &workload.slow_release {
                    let wait = release.notified();
                    tokio::pin!(wait);
                    wait.as_mut().enable();
                    if let Some(entered) = &workload.slow_entered {
                        entered.notify_waiters();
                    }
                    wait.await;
                } else if let Some(entered) = &workload.slow_entered {
                    entered.notify_waiters();
                }
                Ok(payload)
            }
            other => Err(ActrError::UnknownRoute(other.to_string())),
        }
    }
}

fn runtime_config(
    dir: &TempDir,
    server: &TestSignalingServer,
    actr_type: ActrType,
    verifier: VerifierBinding,
    acl: Option<Acl>,
) -> actr_config::RuntimeConfig {
    actr_config::RuntimeConfig {
        package: actr_config::PackageInfo {
            name: actr_type.name.clone(),
            actr_type,
            description: None,
            authors: vec![],
            license: None,
        },
        signaling_url: url::Url::parse(&server.url()).unwrap(),
        realm: REALM.to_string(),
        issuer_endpoint: format!("http://127.0.0.1:{}/issuer", server.port()),
        verifier: Some(verifier),
        realm_client_key: None,
        visible_in_discovery: true,
        acl,
        mailbox_path: None,
        scripts: HashMap::new(),
        webrtc: actr_config::WebRtcConfig::default(),
        observability: actr_config::ObservabilityConfig {
            filter_level: "warn".to_string(),
            tracing_enabled: false,
            tracing_endpoint: String::new(),
            tracing_service_name: "verifier-decoupled-e2e".to_string(),
            logs_enabled: false,
            ca_cert_path: None,
            enforce_public_destination: false,
        },
        config_dir: dir.path().to_path_buf(),
        trust: vec![],
        package_path: None,
        web: None,
        storage_root: None,
        workload_config: Default::default(),
        wasi_data_dir: None,
        wasi_data_access: actr_config::WasiDataAccess::default(),
        oci: None,
        actrium: None,
    }
}

async fn start_node(
    server: &TestSignalingServer,
    dir: &TempDir,
    actr_type: ActrType,
    verifier: VerifierBinding,
    acl: Option<Acl>,
    workload: TestWorkload,
) -> ActrRef {
    let hyper = Hyper::new(HyperConfig::new(
        dir.path(),
        Arc::new(StaticTrust::dev_only()),
    ))
    .await
    .unwrap();
    let config = runtime_config(dir, server, actr_type, verifier, acl);
    Node::from_hyper(hyper, config)
        .link(workload)
        .await
        .unwrap()
        .register(&format!("http://127.0.0.1:{}/issuer", server.port()))
        .await
        .unwrap()
        .start()
        .await
        .unwrap()
}

fn make_audio_sample(timestamp: u32, size: usize) -> MediaSample {
    let mut data = vec![0xFC_u8]; // Opus TOC byte
    data.resize(size, 0xFF);
    MediaSample {
        data: Bytes::from(data),
        timestamp,
        codec: "OPUS".to_string(),
        media_type: MediaType::Audio,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn offline_mixed_verifier_allows_call_tell_long_running_call_and_reconnect() {
    let mut server = TestSignalingServer::start_with_relay().await.unwrap();
    server.pause_forwarding();
    let verifier = offline_mixed_verifier_binding();

    let service_dir = TempDir::new().unwrap();
    let caller_dir = TempDir::new().unwrap();
    let (tell_tx, mut tell_rx) = tokio::sync::mpsc::unbounded_channel();
    let slow_entered = Arc::new(Notify::new());
    let slow_release = Arc::new(Notify::new());

    let service = start_node(
        &server,
        &service_dir,
        service_type(),
        verifier.clone(),
        None,
        TestWorkload {
            tells: Some(tell_tx),
            slow_entered: Some(slow_entered.clone()),
            slow_release: Some(slow_release.clone()),
        },
    )
    .await;
    let caller = start_node(
        &server,
        &caller_dir,
        front_type(),
        verifier,
        None,
        TestWorkload::default(),
    )
    .await;

    tokio::time::timeout(Duration::from_secs(30), async {
        while server.relay_connection_count() != 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both nodes authenticate their relay sockets");

    let service_id = service.actr_id();
    let target = Dest::Peer(service_id.clone());
    caller.prepare_peer_rpc(&service_id, 15_000).await.unwrap();
    let caller_ctx = caller.app_context().await;

    // 1. New Call and Tell succeed while the Verifier is completely offline.
    let reply = caller_ctx
        .call_raw(
            &target,
            "echo".into(),
            PayloadType::RpcReliable,
            Bytes::from_static(b"call-while-verifier-offline"),
            10_000,
        )
        .await
        .expect("Call succeeds while Verifier is offline");
    assert_eq!(reply, Bytes::from_static(b"call-while-verifier-offline"));

    caller_ctx
        .tell_raw(
            &target,
            "tell".into(),
            PayloadType::RpcReliable,
            Bytes::from_static(b"tell-while-verifier-offline"),
        )
        .await
        .expect("Tell succeeds while Verifier is offline");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), tell_rx.recv())
            .await
            .expect("service receives Tell while Verifier is offline"),
        Some(b"tell-while-verifier-offline".to_vec())
    );

    // 2. Long-running call whose reply arrives after a report window would have
    //    expired completes cleanly without being dropped.
    let entered = slow_entered.notified();
    tokio::pin!(entered);
    entered.as_mut().enable();

    let slow_ctx = caller_ctx.clone();
    let slow_target = target.clone();
    let slow_call = tokio::spawn(async move {
        slow_ctx
            .call_raw(
                &slow_target,
                "slow".into(),
                PayloadType::RpcReliable,
                Bytes::from_static(b"long-running-reply"),
                15_000,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .expect("long-running call reaches service handler");
    tokio::time::sleep(Duration::from_millis(600)).await;
    slow_release.notify_waiters();

    let slow_reply = tokio::time::timeout(Duration::from_secs(10), slow_call)
        .await
        .expect("long-running call resolves promptly")
        .expect("slow call task did not panic")
        .expect("long-running call succeeds while Verifier is offline");
    assert_eq!(slow_reply, Bytes::from_static(b"long-running-reply"));

    // 3. Tear down and reconnect the peer transport while Verifier stays offline,
    //    then verify subsequent Call and Tell succeed on the rebuilt channel.
    let discovery_before = server.relay_discovery_requests();
    server.disconnect_relay_connections();
    tokio::time::timeout(Duration::from_secs(30), async {
        while server.relay_connection_count() != 2
            || server.relay_discovery_requests() < discovery_before + 2
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("both nodes rebuild their authenticated relay sockets");

    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if caller.prepare_peer_rpc(&service_id, 5_000).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("peer channel rebuilds while Verifier is offline");

    let reconnected_ctx = caller.app_context().await;
    let after_reconnect = reconnected_ctx
        .call_raw(
            &target,
            "echo".into(),
            PayloadType::RpcReliable,
            Bytes::from_static(b"after-reconnect-offline"),
            10_000,
        )
        .await
        .expect("Call succeeds after reconnect while Verifier is offline");
    assert_eq!(
        after_reconnect,
        Bytes::from_static(b"after-reconnect-offline")
    );

    reconnected_ctx
        .tell_raw(
            &target,
            "tell".into(),
            PayloadType::RpcReliable,
            Bytes::from_static(b"tell-after-reconnect"),
        )
        .await
        .expect("Tell succeeds after reconnect while Verifier is offline");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), tell_rx.recv())
            .await
            .expect("service receives post-reconnect Tell"),
        Some(b"tell-after-reconnect".to_vec())
    );

    for node in [caller, service] {
        node.shutdown();
        node.wait_for_shutdown().await;
    }
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn offline_mixed_verifier_allows_data_stream_and_media_stream() {
    let mut server = TestSignalingServer::start().await.unwrap();
    let verifier = offline_mixed_verifier_binding();

    let caller_dir = TempDir::new().unwrap();
    let service_dir = TempDir::new().unwrap();

    let caller = start_node(
        &server,
        &caller_dir,
        front_type(),
        verifier.clone(),
        None,
        TestWorkload::default(),
    )
    .await;
    let service = start_node(
        &server,
        &service_dir,
        service_type(),
        verifier,
        None,
        TestWorkload::default(),
    )
    .await;

    let caller_id = caller.actr_id();
    let service_id = service.actr_id();

    let (c2s_tx, mut c2s_rx) = tokio::sync::mpsc::unbounded_channel();
    service
        .app_context()
        .await
        .register_stream("mixed-c2s".into(), move |chunk, sender| {
            let c2s_tx = c2s_tx.clone();
            Box::pin(async move {
                let _ = c2s_tx.send((sender, chunk.sequence, chunk.payload.to_vec()));
                Ok(())
            })
        })
        .await
        .unwrap();

    let (s2c_tx, mut s2c_rx) = tokio::sync::mpsc::unbounded_channel();
    caller
        .app_context()
        .await
        .register_stream("mixed-s2c".into(), move |chunk, sender| {
            let s2c_tx = s2c_tx.clone();
            Box::pin(async move {
                let _ = s2c_tx.send((sender, chunk.sequence, chunk.payload.to_vec()));
                Ok(())
            })
        })
        .await
        .unwrap();

    caller.prepare_peer_rpc(&service_id, 15_000).await.unwrap();
    let caller_ctx = caller.app_context().await;
    assert_eq!(
        caller_ctx
            .call_raw(
                &Dest::Peer(service_id.clone()),
                "echo".into(),
                PayloadType::RpcReliable,
                Bytes::from_static(b"webrtc-ready"),
                10_000,
            )
            .await
            .unwrap(),
        Bytes::from_static(b"webrtc-ready")
    );

    let caller_rtc = TestRtcControl::from_actr(&caller).unwrap();
    let service_rtc = TestRtcControl::from_actr(&service).unwrap();
    for (rtc, peer) in [(&caller_rtc, &service_id), (&service_rtc, &caller_id)] {
        rtc.wait_state(peer, Duration::from_secs(15), |state| {
            state.sendable && state.network_path == WebRtcNetworkPath::Direct
        })
        .await
        .expect("direct WebRTC peer becomes sendable");
    }

    // 1. Bidirectional DataStream succeeds even with `allow_unbound_streams: false`
    //    and an offline Verifier.
    caller_ctx
        .send_data_chunk_with_type(
            &Dest::Peer(service_id.clone()),
            PayloadType::StreamReliable,
            DataChunk {
                stream_id: "mixed-c2s".into(),
                sequence: 1,
                payload: Bytes::from_static(b"stream-c2s-offline"),
                ..Default::default()
            },
        )
        .await
        .expect("caller->service DataChunk succeeds with offline mixed Verifier");
    let (sender, seq, data) = tokio::time::timeout(Duration::from_secs(5), c2s_rx.recv())
        .await
        .expect("service receives DataChunk")
        .unwrap();
    assert_eq!(sender, caller_id);
    assert_eq!(seq, 1);
    assert_eq!(data, b"stream-c2s-offline");

    let service_ctx = service.app_context().await;
    service_ctx
        .send_data_chunk_with_type(
            &Dest::Peer(caller_id.clone()),
            PayloadType::StreamReliable,
            DataChunk {
                stream_id: "mixed-s2c".into(),
                sequence: 1,
                payload: Bytes::from_static(b"stream-s2c-offline"),
                ..Default::default()
            },
        )
        .await
        .expect("service->caller DataChunk succeeds with offline mixed Verifier");
    let (sender, seq, data) = tokio::time::timeout(Duration::from_secs(5), s2c_rx.recv())
        .await
        .expect("caller receives DataChunk")
        .unwrap();
    assert_eq!(sender, service_id);
    assert_eq!(seq, 1);
    assert_eq!(data, b"stream-s2c-offline");

    // 2. WebRTC MediaStream add_media_track / send_media_sample / MediaFrameRegistry
    //    dispatch is not blocked by `allow_unbound_streams: false` or offline Verifier.
    let (offerer, offerer_id, answerer, answerer_id) =
        if caller_id.serial_number < service_id.serial_number {
            (&caller, caller_id.clone(), &service, service_id.clone())
        } else {
            (&service, service_id.clone(), &caller, caller_id.clone())
        };
    let track_id = "offline-mixed-opus";
    let (media_tx, mut media_rx) = tokio::sync::mpsc::unbounded_channel();
    let answerer_ctx = answerer.app_context().await;
    answerer_ctx
        .register_media_track(track_id.into(), move |sample, sender| {
            let media_tx = media_tx.clone();
            Box::pin(async move {
                let _ = media_tx.send((sender, sample));
                Ok(())
            })
        })
        .await
        .unwrap();

    let offerer_ctx = offerer.app_context().await;
    let answerer_dest = Dest::Peer(answerer_id);
    offerer_ctx
        .add_media_track(&answerer_dest, track_id, "OPUS", "audio")
        .await
        .expect("add_media_track succeeds with offline mixed Verifier");

    let (media_sender, received_sample) = tokio::time::timeout(Duration::from_secs(15), async {
        let mut frame_index: u32 = 0;
        loop {
            let sample = make_audio_sample(frame_index.wrapping_mul(960), 160);
            offerer_ctx
                .send_media_sample(&answerer_dest, track_id, sample)
                .await
                .expect("send_media_sample succeeds with offline mixed Verifier");
            frame_index = frame_index.wrapping_add(1);
            tokio::select! {
                received = media_rx.recv() => break received.expect("media channel stays open"),
                _ = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
        }
    })
    .await
    .expect("answerer MediaFrameRegistry receives RTP audio sample while Verifier is offline");

    assert_eq!(media_sender, offerer_id);
    assert_eq!(received_sample.media_type, MediaType::Audio);
    assert!(received_sample.codec.eq_ignore_ascii_case("OPUS"));
    assert!(!received_sample.data.is_empty());

    let _ = offerer_ctx
        .remove_media_track(&answerer_dest, track_id)
        .await;
    for node in [caller, service] {
        node.shutdown();
        node.wait_for_shutdown().await;
    }
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn offline_mixed_verifier_preserves_realm_acl_and_tab_topology_denials() {
    let mut server = TestSignalingServer::start_with_relay().await.unwrap();
    server.pause_forwarding();
    let verifier = offline_mixed_verifier_binding();

    let service_dir = TempDir::new().unwrap();
    let front_dir = TempDir::new().unwrap();
    let denied_dir = TempDir::new().unwrap();

    let service_acl = Some(Acl {
        rules: vec![AclRule {
            permission: Permission::Allow as i32,
            from_type: front_type(),
            source_realm: Some(SourceRealm::Realm(REALM.into())),
        }],
    });

    let service = start_node(
        &server,
        &service_dir,
        service_type(),
        verifier.clone(),
        service_acl,
        TestWorkload::default(),
    )
    .await;
    let allowed_front = start_node(
        &server,
        &front_dir,
        front_type(),
        verifier.clone(),
        None,
        TestWorkload::default(),
    )
    .await;
    let denied_caller = start_node(
        &server,
        &denied_dir,
        denied_caller_type(),
        verifier,
        None,
        TestWorkload::default(),
    )
    .await;

    tokio::time::timeout(Duration::from_secs(30), async {
        while server.relay_connection_count() != 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("all three nodes authenticate their relay sockets");

    let service_id = service.actr_id();
    let front_id = allowed_front.actr_id();
    let service_dest = Dest::Peer(service_id.clone());

    let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::unbounded_channel();
    service
        .app_context()
        .await
        .register_stream("topo-stream".into(), move |chunk, sender| {
            let chunk_tx = chunk_tx.clone();
            Box::pin(async move {
                let _ = chunk_tx.send((sender, chunk.sequence, chunk.payload.to_vec()));
                Ok(())
            })
        })
        .await
        .unwrap();

    // 1. Existing Realm ACL denial still holds even when Verifier is offline.
    denied_caller
        .prepare_peer_rpc(&service_id, 15_000)
        .await
        .unwrap();
    let acl_err = denied_caller
        .app_context()
        .await
        .call_raw(
            &service_dest,
            "echo".into(),
            PayloadType::RpcReliable,
            Bytes::from_static(b"acl-forbidden"),
            10_000,
        )
        .await;
    assert!(
        matches!(acl_err, Err(ActrError::PermissionDenied(ref msg)) if msg.contains("ACL denied")),
        "expected ACL PermissionDenied, got {acl_err:?}"
    );

    // 2. Existing Tab topology enforcement still holds for both Call and DataChunk.
    let tab = Arc::new(TabTopology::new(vec![(front_type(), service_type())]));
    allowed_front.bind_tab_topology(tab.clone()).unwrap();
    let full_edges = tab.edges();

    allowed_front
        .prepare_peer_rpc(&service_id, 15_000)
        .await
        .unwrap();
    let front_ctx = allowed_front.app_context().await;

    // With the edge selected in the active Tab topology, Call and DataChunk succeed.
    assert_eq!(
        front_ctx
            .call_raw(
                &service_dest,
                "echo".into(),
                PayloadType::RpcReliable,
                Bytes::from_static(b"topo-allowed-call"),
                10_000,
            )
            .await
            .unwrap(),
        Bytes::from_static(b"topo-allowed-call")
    );
    front_ctx
        .send_data_chunk_with_type(
            &service_dest,
            PayloadType::StreamReliable,
            DataChunk {
                stream_id: "topo-stream".into(),
                sequence: 1,
                payload: Bytes::from_static(b"topo-allowed-chunk-1"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), chunk_rx.recv())
            .await
            .expect("allowed topology chunk arrives"),
        Some((front_id.clone(), 1, b"topo-allowed-chunk-1".to_vec()))
    );

    // Deselecting the edge rejects both Call and DataChunk outside the active Tab topology.
    tab.select(vec![]).unwrap();
    let denied_call = front_ctx
        .call_raw(
            &service_dest,
            "echo".into(),
            PayloadType::RpcReliable,
            Bytes::from_static(b"topo-blocked-call"),
            10_000,
        )
        .await;
    assert!(
        matches!(
            denied_call,
            Err(ActrError::PermissionDenied(ref msg))
                if msg.contains("outside the active application topology")
        ),
        "expected topology PermissionDenied on Call, got {denied_call:?}"
    );

    let denied_chunk = front_ctx
        .send_data_chunk_with_type(
            &service_dest,
            PayloadType::StreamReliable,
            DataChunk {
                stream_id: "topo-stream".into(),
                sequence: 2,
                payload: Bytes::from_static(b"topo-blocked-chunk"),
                ..Default::default()
            },
        )
        .await;
    assert!(
        matches!(
            denied_chunk,
            Err(ActrError::PermissionDenied(ref msg))
                if msg.contains("outside the active application topology")
        ),
        "expected topology PermissionDenied on DataChunk, got {denied_chunk:?}"
    );
    assert!(
        chunk_rx.try_recv().is_err(),
        "blocked topology chunk must never be delivered"
    );

    // Re-selecting the edge restores both Call and DataChunk.
    tab.select(full_edges).unwrap();
    assert_eq!(
        front_ctx
            .call_raw(
                &service_dest,
                "echo".into(),
                PayloadType::RpcReliable,
                Bytes::from_static(b"topo-reallowed-call"),
                10_000,
            )
            .await
            .unwrap(),
        Bytes::from_static(b"topo-reallowed-call")
    );
    front_ctx
        .send_data_chunk_with_type(
            &service_dest,
            PayloadType::StreamReliable,
            DataChunk {
                stream_id: "topo-stream".into(),
                sequence: 3,
                payload: Bytes::from_static(b"topo-reallowed-chunk-3"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), chunk_rx.recv())
            .await
            .expect("re-allowed topology chunk arrives"),
        Some((front_id, 3, b"topo-reallowed-chunk-3".to_vec()))
    );

    for node in [allowed_front, denied_caller, service] {
        node.shutdown();
        node.wait_for_shutdown().await;
    }
    server.shutdown().await;
}
