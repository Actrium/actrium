//! Exercise both the relay server and native clients on real loopback sockets.
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relay_rotations_preserve_session_and_inflight_rpc() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();
    let mut server = TestSignalingServer::start_with_relay().await.unwrap();
    server.set_actr_channel_certificate_ttl(12);
    server.pause_forwarding();
    let service_dir = TempDir::new().unwrap();
    let front_dir = TempDir::new().unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let registered = register_node(
        &server,
        &service_dir,
        service_type(),
        EchoWorkload {
            slow_entered: Some(entered.clone()),
            slow_release: Some(release.clone()),
            ..Default::default()
        },
    )
    .await;
    let (service, service_id, registry) =
        start_registered_service(registered, Duration::from_secs(60)).await;
    let front = start_front_node(&server, &front_dir, Default::default()).await;
    wait_for_sockets(&server).await;
    let session = front
        .attach_actrium(&service_id, attach_params())
        .await
        .unwrap();
    let id = session.session_id().await;
    let first = registry.session(&id).await.unwrap();
    let physical = first.channel_id.parse::<u64>().expect("relay route");
    let wait = entered.notified();
    tokio::pin!(wait);
    wait.as_mut().enable();
    let call = session.clone();
    let payload = b"across relay rotations".to_vec();
    let request = EchoRequest {
        payload: payload.clone(),
    }
    .encode_to_vec();
    let inflight = tokio::spawn(async move {
        call.call(SLOW_ECHO, READ, request, Duration::from_secs(45))
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .unwrap();
    assert_eq!(server.relay_identity_requests(), 2);
    let mut previous = first.channel_id;
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(16), async {
            loop {
                let record = registry.session(&id).await.unwrap();
                if record.channel_id != previous
                    && session.lease_epoch().await == record.lease_epoch
                {
                    assert!(record.channel_id.starts_with(&format!("{physical}:")));
                    previous = record.channel_id;
                    break;
                }
                // Exercise the submission barrier during the exchange too.
                assert_eq!(
                    session
                        .call("echo", READ, payload.clone(), Duration::from_secs(4))
                        .await
                        .unwrap(),
                    payload
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("relay session lease migrated on the same route");
        assert_eq!(
            session
                .call("echo", READ, payload.clone(), Duration::from_secs(4))
                .await
                .unwrap(),
            payload
        );
    }
    release.notify_one();
    let response = inflight.await.unwrap().expect("original pinned reply");
    assert_eq!(
        EchoResponse::decode(response.as_slice()).unwrap().payload,
        payload
    );
    assert_eq!(server.relay_sockets_opened(), 2);
    assert_eq!(
        server.relay_identity_requests(),
        6,
        "one mint per endpoint per cycle"
    );
    session.detach().await.unwrap();
    for node in [front, service] {
        node.shutdown();
        node.wait_for_shutdown().await;
    }
    server.shutdown().await;
}

async fn wait_for_sockets(server: &TestSignalingServer) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while server.relay_connection_count() != 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("both relay sockets connected");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relay_rotations_share_direct_webrtc_enrollment() {
    let mut server = TestSignalingServer::start_with_relay().await.unwrap();
    server.set_actr_channel_certificate_ttl(15);
    let service_dir = TempDir::new().unwrap();
    let front_dir = TempDir::new().unwrap();
    let (service, service_id, _) = start_service_node(
        &server,
        &service_dir,
        Default::default(),
        Duration::from_secs(60),
        Arc::new(tokio::sync::Notify::new()),
    )
    .await;
    let front = start_front_node(&server, &front_dir, Default::default()).await;
    wait_for_sockets(&server).await;
    front.prepare_peer_rpc(&service_id, 15_000).await.unwrap();
    let rtc = TestRtcControl::from_actr(&front).unwrap();
    let pc = rtc
        .wait_state(&service_id, Duration::from_secs(15), |s| {
            s.sendable && s.network_path == WebRtcNetworkPath::Direct
        })
        .await
        .unwrap()
        .pc_generation;
    let initial = rtc.verified_channel(&service_id).await.unwrap();
    let count = server.relay_identity_requests();
    tokio::time::timeout(Duration::from_secs(24), async {
        loop {
            if let Some(channel) = rtc.verified_channel(&service_id).await
                && channel.channel_generation >= initial.channel_generation + 2
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        server.relay_identity_requests() - count,
        4,
        "only both WebRTC peers' two refreshes"
    );
    assert_eq!(server.relay_sockets_opened(), 2);
    assert_eq!(
        rtc.wait_state(&service_id, Duration::from_secs(2), |s| s.sendable
            && s.network_path == WebRtcNetworkPath::Direct)
            .await
            .unwrap()
            .pc_generation,
        pc
    );
    for node in [front, service] {
        node.shutdown();
        node.wait_for_shutdown().await;
    }
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn relay_rotations_retry_then_expire_and_recover() {
    let mut server = TestSignalingServer::start_with_relay().await.unwrap();
    server.set_actr_channel_certificate_ttl(15);
    server.pause_forwarding();
    let service_dir = TempDir::new().unwrap();
    let front_dir = TempDir::new().unwrap();
    let (service, service_id, _) = start_service_node(
        &server,
        &service_dir,
        Default::default(),
        Duration::from_secs(60),
        Arc::new(tokio::sync::Notify::new()),
    )
    .await;
    let front = start_front_node(&server, &front_dir, Default::default()).await;
    wait_for_sockets(&server).await;
    let session = front
        .attach_actrium(&service_id, attach_params())
        .await
        .unwrap();
    let epoch = session.lease_epoch().await;
    server.pause_relay_enrollment();
    tokio::time::timeout(Duration::from_secs(16), async {
        while server.relay_identity_requests() == 2 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("observed renewal during Issuer outage");
    assert_eq!(
        session
            .call("echo", READ, vec![1], Duration::from_secs(3))
            .await
            .unwrap(),
        vec![1]
    );
    server.resume_relay_enrollment();
    tokio::time::timeout(Duration::from_secs(8), async {
        while session.lease_epoch().await == epoch {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("retry before expiry");
    assert_eq!(server.relay_sockets_opened(), 2);
    server.pause_relay_enrollment();
    tokio::time::timeout(Duration::from_secs(20), async {
        while server.relay_connection_count() != 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("old routing and channel credentials expired");
    assert!(
        session
            .call("echo", READ, vec![2], Duration::from_secs(1))
            .await
            .is_err()
    );
    server.resume_relay_enrollment();
    wait_for_sockets(&server).await;
    // A lease is bounded by the previous credential. After a real gap,
    // require a fresh Attach instead of resurrecting an expired lease.
    assert!(session.resume().await.is_err());
    let prior_id = session.session_id().await;
    let session = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Ok(new) = front.attach_actrium(&service_id, attach_params()).await {
                return new;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("fresh Attach after Issuer recovery");
    assert_ne!(session.session_id().await, prior_id);
    assert_eq!(
        session
            .call("echo", READ, vec![3], Duration::from_secs(4))
            .await
            .unwrap(),
        vec![3]
    );
    session.detach().await.unwrap();
    for node in [front, service] {
        node.shutdown();
        node.wait_for_shutdown().await;
    }
    server.shutdown().await;
}
