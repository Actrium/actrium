use super::*;
use actr_framework::test_support::DummyContext;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::{io::AsyncReadExt, sync::oneshot};

fn fixture() -> (ActrId, ActrId, Claims, RpcEnvelope, Arc<SessionGate>) {
    let service = ActrId::from_string_repr("2.service@example.test").unwrap();
    let peer = ActrId::from_string_repr("3.service@example.test").unwrap();
    let instance = Uuid::from_u128(1);
    let now = now_ms();
    let claims = Claims {
        instance: instance.to_string(),
        admission: vec![2; 16],
        launch_digest: vec![3; 32],
        lease_generation: 4,
        request_digest: vec![5; 32],
        deployment_digest: vec![6; 32],
        guest_digest: vec![7; 32],
        profile_digest: vec![8; 32],
        authority_digest: vec![9; 32],
        issued_at_ms: now - 1,
        not_after_ms: now + 4_000,
        measured: true,
        ..Default::default()
    };
    let env = RpcEnvelope {
        direction: Some(Direction::Request as i32),
        timeout_ms: 1000,
        route_key: "example.Service.Call".into(),
        request_id: "one".into(),
        payload: Some(vec![1, 2, 3].into()),
        ..Default::default()
    };
    let gate = Arc::new(SessionGate::default());
    gate.admit(instance, [3; 32], [2; 16], None, now + 30_000, 4)
        .unwrap();
    gate.set_report_deadline(now + 25_000).unwrap();
    (service, peer, claims, env, gate)
}

async fn acknowledge_start_with_max_inflight(
    server: &mut UnixStream,
    service: &ActrId,
    ack_max_inflight: u32,
) {
    let mut frame = oci::read_frame(server).await.unwrap();
    let Some(Body::Hello(hello)) = frame.body.take() else {
        panic!("expected Hello")
    };
    assert_eq!(hello.actr.as_ref(), Some(service));
    let session = frame.session.clone();
    assert_eq!(session.len(), oci::SESSION_BYTES);
    assert_eq!(frame.sequence, 0);
    frame.body = Some(Body::HelloAck(oci::HelloAck {
        major: hello.major,
        minor: hello.minor,
        capabilities: hello.capabilities,
        max_inflight: ack_max_inflight,
    }));
    oci::write_frame(server, &frame).await.unwrap();
    for (sequence, kind) in [(1, InvocationKind::Start), (2, InvocationKind::Ready)] {
        let mut frame = oci::read_frame(server).await.unwrap();
        assert_eq!(frame.session, session);
        assert_eq!(frame.sequence, sequence);
        let Some(Body::Invoke(call)) = frame.body.take() else {
            panic!("expected invocation")
        };
        assert_eq!(call.kind, kind as i32);
        assert_eq!(call.caller.as_ref(), Some(service));
        assert_eq!(call.token.len(), oci::SESSION_BYTES);
        assert!(call.envelope.is_none());
        frame.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(vec![]))));
        oci::write_frame(server, &frame).await.unwrap();
    }
}

async fn acknowledge_start(server: &mut UnixStream, service: &ActrId) {
    // Legacy Guest replies with max_inflight = 0 (single-slot serial behavior).
    acknowledge_start_with_max_inflight(server, service, 0).await;
}

async fn wait_for_closed(guest: &ExternalGuest) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !guest.is_closed() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("ExternalGuest did not transition to closed");
}

#[tokio::test]
async fn accepts_standard_guest_bytes_only_after_verified_dispatch() {
    let (service, peer, claims, env, gate) = fixture();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let expected_peer = peer.clone();
    let task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        for (sequence, payload, response, expects_response) in [
            (3, vec![1, 2, 3], vec![7, 8], true),
            (4, vec![], vec![], true),
            (5, vec![9], vec![], false),
        ] {
            let mut frame = oci::read_frame(&mut server).await.unwrap();
            assert_eq!(frame.sequence, sequence);
            let Some(Body::Invoke(call)) = frame.body.take() else {
                panic!("expected invocation")
            };
            assert_eq!(call.kind, InvocationKind::Dispatch as i32);
            assert_eq!(call.caller.as_ref(), Some(&expected_peer));
            assert_eq!(call.token.len(), oci::SESSION_BYTES);
            assert_eq!(call.expects_response, expects_response);
            assert_eq!(call.measured_channel, [11; 32]);
            assert!(call.measured_until_ms > now_ms());
            assert_eq!(call.envelope.unwrap().payload.unwrap().to_vec(), payload);
            frame.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(response))));
            oci::write_frame(&mut server, &frame).await.unwrap();
        }
    });
    let live = ExternalGuest::start(
        client,
        service.clone(),
        vec!["actr.receive".into()],
        gate.clone(),
    )
    .await
    .unwrap();
    assert_eq!(live.max_inflight(), 1);
    let ctx = DummyContext::new(service.clone()).with_request_id("one");
    let real = ctx.clone().with_caller_id(peer.clone());
    // A local context without an authenticated channel is insufficient.
    assert!(
        live.dispatch_authenticated(env.clone(), &real)
            .await
            .is_err()
    );
    let legacy = RpcEnvelope {
        payload: Some(vec![1; 72].into()),
        ..env.clone()
    };
    assert!(live.dispatch_authenticated(legacy, &real).await.is_err());
    for bad in [
        ctx.clone(),
        ctx.clone().with_caller_id(service),
        ctx.clone()
            .with_caller_id(ActrId::from_string_repr("3.other@example.test").unwrap()),
        real.clone().with_request_id("two"),
        DummyContext::new(peer.clone())
            .with_request_id("one")
            .with_caller_id(peer.clone()),
    ] {
        assert!(matches!(
            live.dispatch_with_verifier(env.clone(), &bad, |_, _, _| Ok((
                claims.clone(),
                [11; 32]
            )))
            .await,
            Err(ActrError::PermissionDenied(_))
        ));
    }
    assert_eq!(
        live.dispatch_with_verifier(env.clone(), &real, |_, _, _| Ok((claims.clone(), [11; 32])))
            .await
            .unwrap(),
        vec![7, 8]
    );
    let empty = RpcEnvelope {
        request_id: "two".into(),
        payload: Some(Vec::new().into()),
        ..env.clone()
    };
    assert!(
        live.dispatch_with_verifier(empty, &real.clone().with_request_id("two"), |_, _, _| {
            Ok((claims.clone(), [11; 32]))
        })
        .await
        .unwrap()
        .is_empty()
    );
    let tell = RpcEnvelope {
        direction: Some(Direction::Tell as i32),
        timeout_ms: 0,
        request_id: "three".into(),
        payload: Some(vec![9].into()),
        ..env.clone()
    };
    assert!(
        live.dispatch_with_verifier(tell, &real.with_request_id("three"), |_, _, _| {
            Ok((claims.clone(), [11; 32]))
        })
        .await
        .unwrap()
        .is_empty()
    );
    gate.close().unwrap();
    wait_for_closed(&live).await;
    assert!(matches!(
        live.dispatch_with_verifier(env, &ctx.with_caller_id(peer), |_, _, _| Ok((
            claims.clone(),
            [11; 32]
        )))
        .await,
        Err(ActrError::PermissionDenied(_))
    ));
    task.await.unwrap();
}

#[tokio::test]
async fn close_cancels_in_flight_exchange_and_closes_socket() {
    let (service, peer, claims, env, gate) = fixture();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected = service.clone();
    let (sent, received) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected).await;
        let frame = oci::read_frame(&mut server).await.unwrap();
        assert!(matches!(frame.body, Some(Body::Invoke(_))));
        sent.send(()).unwrap();
        let mut byte = [0; 1];
        assert_eq!(server.read(&mut byte).await.unwrap(), 0);
    });
    let guest = ExternalGuest::start(client, service.clone(), vec![], gate.clone())
        .await
        .unwrap();
    let ctx = DummyContext::new(service)
        .with_request_id("one")
        .with_caller_id(peer);
    let guest_clone = guest.clone();
    let call = tokio::spawn(async move {
        guest_clone
            .dispatch_with_verifier(env, &ctx, |_, _, _| Ok((claims.clone(), [11; 32])))
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), received)
        .await
        .unwrap()
        .unwrap();
    gate.close().unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(ActrError::DeliveryUncertain { .. })));
    tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .unwrap()
        .unwrap();
    wait_for_closed(&guest).await;
}

#[tokio::test]
async fn dead_channel_cancels_only_that_call_and_keeps_socket_alive() {
    let (service, peer, claims, env, gate) = fixture();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected = service.clone();
    let (sent, received) = oneshot::channel();
    let (release_late_tx, release_late_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected).await;
        let mut frame1 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame1.sequence, 3);
        sent.send(()).unwrap();
        release_late_rx.await.unwrap();
        // Late InvokeResult for caller A must be discarded.
        frame1.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(
            b"late-a".to_vec(),
        ))));
        oci::write_frame(&mut server, &frame1).await.unwrap();

        // Caller B proceeds on the same surviving socket.
        let mut frame2 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame2.sequence, 4);
        frame2.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(
            b"ok-b".to_vec()
        ))));
        oci::write_frame(&mut server, &frame2).await.unwrap();
        let _ = oci::read_frame(&mut server).await;
    });
    let guest = ExternalGuest::start(client, service.clone(), vec![], gate)
        .await
        .unwrap();
    let base_ctx = DummyContext::new(service).with_caller_id(peer);
    let ctx_a = base_ctx.clone().with_request_id("one");
    let alive = Arc::new(AtomicBool::new(true));
    let checker = alive.clone();
    let guest_a = guest.clone();
    let claims_a = claims.clone();
    let env_a = env.clone();
    let call_a = tokio::spawn(async move {
        guest_a
            .dispatch_with_verifier(env_a, &ctx_a, |_, _, _| {
                if checker.load(Ordering::SeqCst) {
                    Ok((claims_a.clone(), [11; 32]))
                } else {
                    Err(denied())
                }
            })
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), received)
        .await
        .unwrap()
        .unwrap();
    // Only caller A's channel dies; SessionGate remains open.
    alive.store(false, Ordering::SeqCst);
    let result_a = tokio::time::timeout(Duration::from_secs(2), call_a)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result_a, Err(ActrError::DeliveryUncertain { .. })));
    assert!(!guest.is_closed());

    // Release A's late reply and verify B succeeds on the live socket.
    release_late_tx.send(()).unwrap();
    let env_b = RpcEnvelope {
        request_id: "two".into(),
        ..env
    };
    let reply_b = guest
        .dispatch_with_verifier(env_b, &base_ctx.with_request_id("two"), |_, _, _| {
            Ok((claims.clone(), [12; 32]))
        })
        .await
        .unwrap();
    assert_eq!(reply_b, b"ok-b");
    assert!(!guest.is_closed());
    drop(guest);
    tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn report_expiry_blocks_new_work_and_host_calls_without_cancelling_inflight_or_closing_guest()
{
    let (service, peer, claims, mut env, _) = fixture();
    env.timeout_ms = 5_000;
    let (_, deps) = search_deps();
    let gate = Arc::new(SessionGate::default());
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected = service.clone();
    let (started_tx, started_rx) = oneshot::channel();
    let (after_expiry_tx, after_expiry_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected).await;
        let frame = oci::read_frame(&mut server).await.unwrap();
        let session = frame.session.clone();
        let inv_seq = frame.sequence;
        let Some(Body::Invoke(inv)) = frame.body else {
            panic!("expected Invoke");
        };
        started_tx.send(()).unwrap();
        after_expiry_rx.await.unwrap();
        // A HostRequest after report expiry must be denied without closing Guest.
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 1,
                body: Some(Body::HostRequest(HostRequest {
                    token: inv.token.clone(),
                    operation: HostOperation::Call as i32,
                    alias: "search".into(),
                    route: "actrium.websearch.v1.WebSearchService.Search".into(),
                    payload: b"query-after-report-expiry".to_vec(),
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        let host_res = oci::read_frame(&mut server).await.unwrap();
        let Some(Body::HostResult(op)) = host_res.body else {
            panic!("expected HostResult");
        };
        assert!(matches!(
            op.into_actr_result(),
            Err(ActrError::PermissionDenied(_))
        ));
        // The already-started invocation still finishes and delivers its reply.
        oci::write_frame(
            &mut server,
            &Frame {
                session,
                sequence: inv_seq,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"inflight-finished".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();
        let _ = oci::read_frame(&mut server).await;
    });
    let now = now_ms();
    gate.admit(Uuid::from_u128(1), [3; 32], [2; 16], None, now + 30_000, 4)
        .unwrap();
    let guest = ExternalGuest::start_with_dependencies(
        client,
        service.clone(),
        vec!["actr.call".into(), "actr.receive".into()],
        gate.clone(),
        deps,
    )
    .await
    .unwrap();
    gate.set_report_deadline(now_ms() + 350).unwrap();
    let calls = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let ctx = RecordingCallContext {
        inner: DummyContext::new(service.clone())
            .with_request_id("one")
            .with_caller_id(peer.clone()),
        calls: calls.clone(),
    };
    let guest_clone = guest.clone();
    let claims_clone = claims.clone();
    let env_clone = env.clone();
    let call = tokio::spawn(async move {
        guest_clone
            .dispatch_with_verifier(env_clone, &ctx, |_, _, _| {
                Ok((claims_clone.clone(), [11; 32]))
            })
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), started_rx)
        .await
        .unwrap()
        .unwrap();
    // Wait until report_deadline expires without explicit gate.close().
    tokio::time::timeout(Duration::from_secs(2), async {
        while gate.can_admit(now_ms()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("report deadline must expire");
    assert!(!guest.is_closed());
    // New work must be rejected while report is expired.
    let new_ctx = DummyContext::new(service)
        .with_request_id("two")
        .with_caller_id(peer);
    let new_env = RpcEnvelope {
        request_id: "two".into(),
        ..env
    };
    let rejected = guest
        .dispatch_with_verifier(new_env, &new_ctx, |_, _, _| Ok((claims.clone(), [12; 32])))
        .await;
    assert!(matches!(rejected, Err(ActrError::PermissionDenied(_))));
    assert!(!guest.is_closed());

    after_expiry_tx.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(result, b"inflight-finished");
    assert!(
        calls.lock().await.is_empty(),
        "HostRequest after report expiry must never execute ctx.call_raw"
    );
    assert!(!guest.is_closed());
    drop(guest);
    tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn admission_expiry_blocks_new_work_and_host_calls_without_cancelling_inflight_or_closing_guest()
 {
    let (service, peer, mut claims, mut env, _) = fixture();
    env.timeout_ms = 5_000;
    let (_, deps) = search_deps();
    let gate = Arc::new(SessionGate::default());
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected = service.clone();
    let (started_tx, started_rx) = oneshot::channel();
    let (after_expiry_tx, after_expiry_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected).await;
        let frame = oci::read_frame(&mut server).await.unwrap();
        let session = frame.session.clone();
        let inv_seq = frame.sequence;
        let Some(Body::Invoke(inv)) = frame.body else {
            panic!("expected Invoke");
        };
        started_tx.send(()).unwrap();
        after_expiry_rx.await.unwrap();
        // Host call after admission expiry must be rejected without closing Guest.
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 1,
                body: Some(Body::HostRequest(HostRequest {
                    token: inv.token.clone(),
                    operation: HostOperation::Call as i32,
                    alias: "search".into(),
                    route: "actrium.websearch.v1.WebSearchService.Search".into(),
                    payload: b"query-after-admission-expiry".to_vec(),
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        let host_res = oci::read_frame(&mut server).await.unwrap();
        let Some(Body::HostResult(op)) = host_res.body else {
            panic!("expected HostResult");
        };
        assert!(matches!(
            op.into_actr_result(),
            Err(ActrError::PermissionDenied(_))
        ));
        oci::write_frame(
            &mut server,
            &Frame {
                session,
                sequence: inv_seq,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"inflight-survived-delay".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();
        let _ = oci::read_frame(&mut server).await;
    });
    let now = now_ms();
    let admission_until = now + 450;
    claims.not_after_ms = admission_until;
    gate.admit(
        Uuid::from_u128(1),
        [3; 32],
        [2; 16],
        None,
        admission_until,
        4,
    )
    .unwrap();
    gate.set_report_deadline(now + 30_000).unwrap();
    let guest = ExternalGuest::start_with_dependencies(
        client,
        service.clone(),
        vec!["actr.call".into(), "actr.receive".into()],
        gate.clone(),
        deps,
    )
    .await
    .unwrap();
    let calls = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let ctx = RecordingCallContext {
        inner: DummyContext::new(service.clone())
            .with_request_id("one")
            .with_caller_id(peer.clone()),
        calls: calls.clone(),
    };
    let live_channel_claims = Arc::new(std::sync::RwLock::new(claims.clone()));
    let verify_claims = live_channel_claims.clone();
    let guest_clone = guest.clone();
    let env_clone = env.clone();
    let call = tokio::spawn(async move {
        guest_clone
            .dispatch_with_verifier(env_clone, &ctx, |_, _, _| {
                Ok((verify_claims.read().unwrap().clone(), [11; 32]))
            })
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), started_rx)
        .await
        .unwrap()
        .unwrap();
    // Simulate a live channel proof while SessionGate admission expires due to
    // a delayed or failed local renewal attempt (without explicit gate.close()).
    {
        let mut refreshed = live_channel_claims.write().unwrap();
        refreshed.issued_at_ms = now_ms();
        refreshed.not_after_ms = now_ms() + 4_000;
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while gate.can_admit(now_ms()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("admission deadline must expire");
    assert!(!guest.is_closed());
    // New work must be rejected once admission expires.
    let new_ctx = DummyContext::new(service)
        .with_request_id("two")
        .with_caller_id(peer);
    let new_env = RpcEnvelope {
        request_id: "two".into(),
        ..env
    };
    let rejected = guest
        .dispatch_with_verifier(new_env, &new_ctx, |_, _, _| {
            Ok((live_channel_claims.read().unwrap().clone(), [12; 32]))
        })
        .await;
    assert!(matches!(rejected, Err(ActrError::PermissionDenied(_))));
    assert!(!guest.is_closed());

    after_expiry_tx.send(()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(result, b"inflight-survived-delay");
    assert!(
        calls.lock().await.is_empty(),
        "HostRequest after admission expiry must never execute ctx.call_raw"
    );
    assert!(!guest.is_closed());
    // Explicit revocation still closes the shared Guest immediately.
    gate.close().unwrap();
    wait_for_closed(&guest).await;
    tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn fresh_channel_proof_keeps_a_call_alive() {
    use std::sync::RwLock;

    let (service, peer, mut claims, mut env, gate) = fixture();
    let now = now_ms();
    claims.issued_at_ms = now - 1;
    claims.not_after_ms = now + 500;
    env.timeout_ms = 1_500;
    let shared_claims = Arc::new(RwLock::new(claims.clone()));
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected = service.clone();
    let (started, received) = oneshot::channel();
    let (finish, released) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected).await;
        let mut frame = oci::read_frame(&mut server).await.unwrap();
        assert!(matches!(frame.body, Some(Body::Invoke(_))));
        started.send(()).unwrap();
        released.await.unwrap();
        frame.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(vec![9]))));
        oci::write_frame(&mut server, &frame).await.unwrap();
    });
    let guest = ExternalGuest::start(client, service.clone(), vec![], gate)
        .await
        .unwrap();
    let ctx = DummyContext::new(service)
        .with_request_id("one")
        .with_caller_id(peer);
    let current = shared_claims.clone();
    let call = tokio::spawn(async move {
        guest
            .dispatch_with_verifier(env, &ctx, |_, _, _| {
                Ok((current.read().unwrap().clone(), [11; 32]))
            })
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), received)
        .await
        .unwrap()
        .unwrap();
    claims.issued_at_ms = now;
    claims.not_after_ms = now + 4_000;
    claims.request_digest = vec![8; 32];
    *shared_claims.write().unwrap() = claims;
    tokio::time::sleep(Duration::from_millis(700)).await;
    finish.send(()).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), call)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        vec![9]
    );
    server_task.await.unwrap();
}

#[tokio::test]
async fn channel_proof_does_not_extend_request_timeout_and_keeps_socket_alive() {
    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 250;
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected = service.clone();
    let (sent, received) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected).await;
        let mut frame1 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame1.sequence, 3);
        sent.send(()).unwrap();
        release_rx.await.unwrap();
        frame1.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(
            b"late-1".to_vec(),
        ))));
        oci::write_frame(&mut server, &frame1).await.unwrap();

        let mut frame2 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame2.sequence, 4);
        frame2.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(
            b"fresh-2".to_vec(),
        ))));
        oci::write_frame(&mut server, &frame2).await.unwrap();
        let _ = oci::read_frame(&mut server).await;
    });
    let guest = ExternalGuest::start(client, service.clone(), vec![], gate)
        .await
        .unwrap();
    let base_ctx = DummyContext::new(service).with_caller_id(peer);
    let ctx1 = base_ctx.clone().with_request_id("one");
    let guest_clone = guest.clone();
    let claims1 = claims.clone();
    let env1 = env.clone();
    let call = tokio::spawn(async move {
        guest_clone
            .dispatch_with_verifier(env1, &ctx1, |_, _, _| Ok((claims1.clone(), [11; 32])))
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), received)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), call)
            .await
            .unwrap()
            .unwrap(),
        Err(ActrError::DeliveryUncertain { .. })
    ));
    assert!(!guest.is_closed());
    release_tx.send(()).unwrap();

    let env2 = RpcEnvelope {
        request_id: "two".into(),
        timeout_ms: 2_000,
        ..env
    };
    let reply2 = guest
        .dispatch_with_verifier(env2, &base_ctx.with_request_id("two"), |_, _, _| {
            Ok((claims.clone(), [11; 32]))
        })
        .await
        .unwrap();
    assert_eq!(reply2, b"fresh-2");
    assert!(!guest.is_closed());
    drop(guest);
    tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn guest_cannot_make_host_requests_with_bogus_op_or_token() {
    let (service, peer, claims, env, gate) = fixture();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected = service.clone();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected).await;
        let mut frame = oci::read_frame(&mut server).await.unwrap();
        frame.sequence = 1;
        frame.body = Some(Body::HostRequest(oci::HostRequest::default()));
        oci::write_frame(&mut server, &frame).await.unwrap();
        let mut byte = [0; 1];
        assert_eq!(server.read(&mut byte).await.unwrap(), 0);
    });
    let guest = ExternalGuest::start(client, service.clone(), vec![], gate)
        .await
        .unwrap();
    let ctx = DummyContext::new(service)
        .with_request_id("one")
        .with_caller_id(peer);
    assert!(matches!(
        guest
            .dispatch_with_verifier(env, &ctx, |_, _, _| Ok((claims.clone(), [11; 32])))
            .await,
        Err(ActrError::DeliveryUncertain { .. })
    ));
    server_task.await.unwrap();
    wait_for_closed(&guest).await;
}

#[tokio::test]
async fn wrong_sequence_irrevocably_closes_a_session() {
    let (client, mut server) = UnixStream::pair().unwrap();
    let task = tokio::spawn(async move {
        let mut call = oci::read_frame(&mut server).await.unwrap();
        call.sequence += 1;
        oci::write_frame(&mut server, &call).await.unwrap()
    });
    assert!(
        ExternalGuest::start(
            client,
            ActrId::from_string_repr("2.service@example.test").unwrap(),
            vec![],
            Arc::default(),
        )
        .await
        .is_err()
    );
    task.await.unwrap();
}

#[tokio::test]
async fn wrong_session_token_irrevocably_closes_a_session() {
    let (service, peer, claims, env, gate) = fixture();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected = service.clone();
    let task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected).await;
        let mut call = oci::read_frame(&mut server).await.unwrap();
        call.session[0] ^= 1;
        call.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(vec![]))));
        oci::write_frame(&mut server, &call).await.unwrap();
        let mut byte = [0; 1];
        assert_eq!(server.read(&mut byte).await.unwrap(), 0);
    });
    let guest = ExternalGuest::start(client, service.clone(), vec![], gate)
        .await
        .unwrap();
    let ctx = DummyContext::new(service)
        .with_request_id("one")
        .with_caller_id(peer);
    assert!(matches!(
        guest
            .dispatch_with_verifier(env, &ctx, |_, _, _| Ok((claims.clone(), [11; 32])))
            .await,
        Err(ActrError::DeliveryUncertain { .. })
    ));
    task.await.unwrap();
    wait_for_closed(&guest).await;
}

#[tokio::test]
async fn rejects_changed_capabilities_before_start() {
    let (stream, mut peer) = UnixStream::pair().unwrap();
    let worker = tokio::spawn(async move {
        let mut call = oci::read_frame(&mut peer).await.unwrap();
        call.body = Some(Body::HelloAck(oci::HelloAck {
            major: oci::MAJOR,
            minor: oci::MINOR,
            capabilities: vec!["other".into()],
            max_inflight: 0,
        }));
        oci::write_frame(&mut peer, &call).await.unwrap();
    });
    assert!(
        ExternalGuest::start(
            stream,
            ActrId::from_string_repr("2.service@example.test").unwrap(),
            vec!["actr.receive".into()],
            Arc::default(),
        )
        .await
        .is_err()
    );
    worker.await.unwrap();
}

#[tokio::test]
async fn rejects_max_inflight_exceeding_host_offer_before_start() {
    let (stream, mut peer) = UnixStream::pair().unwrap();
    let worker = tokio::spawn(async move {
        let mut call = oci::read_frame(&mut peer).await.unwrap();
        let Some(Body::Hello(hello)) = call.body.take() else {
            panic!("expected Hello");
        };
        call.body = Some(Body::HelloAck(oci::HelloAck {
            major: oci::MAJOR,
            minor: oci::MINOR,
            capabilities: hello.capabilities,
            max_inflight: hello.max_inflight + 1,
        }));
        oci::write_frame(&mut peer, &call).await.unwrap();
    });
    assert!(
        ExternalGuest::start(
            stream,
            ActrId::from_string_repr("2.service@example.test").unwrap(),
            vec!["actr.receive".into()],
            Arc::default(),
        )
        .await
        .is_err()
    );
    worker.await.unwrap();
}

type RecordedCalls = Arc<tokio::sync::Mutex<Vec<(ActrId, String, Vec<u8>)>>>;

#[derive(Clone)]
struct RecordingCallContext {
    inner: DummyContext,
    calls: RecordedCalls,
}

#[async_trait::async_trait]
impl actr_framework::Context for RecordingCallContext {
    fn self_id(&self) -> &ActrId {
        self.inner.self_id()
    }
    fn caller_id(&self) -> Option<&ActrId> {
        self.inner.caller_id()
    }
    fn request_id(&self) -> &str {
        self.inner.request_id()
    }
    async fn call<R: actr_protocol::RpcRequest>(
        &self,
        target: &actr_framework::Dest,
        request: R,
        timeout_ms: i64,
    ) -> ActrResult<R::Response> {
        self.inner.call(target, request, timeout_ms).await
    }
    async fn tell<R: actr_protocol::RpcRequest>(
        &self,
        target: &actr_framework::Dest,
        message: R,
    ) -> ActrResult<()> {
        self.inner.tell(target, message).await
    }
    async fn register_stream<F>(&self, stream_id: String, callback: F) -> ActrResult<()>
    where
        F: Fn(
                actr_protocol::DataChunk,
                ActrId,
            ) -> actr_framework::MaybeSendBoxFuture<'static, ActrResult<()>>
            + actr_framework::MaybeSendSync
            + 'static,
    {
        self.inner.register_stream(stream_id, callback).await
    }
    async fn unregister_stream(&self, stream_id: &str) -> ActrResult<()> {
        self.inner.unregister_stream(stream_id).await
    }
    async fn send_data_chunk(
        &self,
        target: &actr_framework::Dest,
        chunk: actr_protocol::DataChunk,
        payload_type: actr_protocol::PayloadType,
    ) -> ActrResult<()> {
        self.inner
            .send_data_chunk(target, chunk, payload_type)
            .await
    }
    async fn discover_route_candidate(
        &self,
        target_type: &actr_protocol::ActrType,
    ) -> ActrResult<ActrId> {
        self.inner.discover_route_candidate(target_type).await
    }
    async fn call_raw(
        &self,
        target: &ActrId,
        route_key: &str,
        payload: bytes::Bytes,
        _timeout_ms: i64,
    ) -> ActrResult<bytes::Bytes> {
        self.calls
            .lock()
            .await
            .push((target.clone(), route_key.to_owned(), payload.to_vec()));
        Ok(bytes::Bytes::from_static(b"search-ok"))
    }
    async fn register_media_track<F>(&self, track_id: String, callback: F) -> ActrResult<()>
    where
        F: Fn(
                actr_framework::MediaSample,
                ActrId,
            ) -> futures_util::future::BoxFuture<'static, ActrResult<()>>
            + Send
            + Sync
            + 'static,
    {
        self.inner.register_media_track(track_id, callback).await
    }
    async fn unregister_media_track(&self, track_id: &str) -> ActrResult<()> {
        self.inner.unregister_media_track(track_id).await
    }
    async fn send_media_sample(
        &self,
        target: &actr_framework::Dest,
        track_id: &str,
        sample: actr_framework::MediaSample,
    ) -> ActrResult<()> {
        self.inner.send_media_sample(target, track_id, sample).await
    }
    async fn add_media_track(
        &self,
        target: &actr_framework::Dest,
        track_id: &str,
        codec: &str,
        media_type: &str,
    ) -> ActrResult<()> {
        self.inner
            .add_media_track(target, track_id, codec, media_type)
            .await
    }
    async fn remove_media_track(
        &self,
        target: &actr_framework::Dest,
        track_id: &str,
    ) -> ActrResult<()> {
        self.inner.remove_media_track(target, track_id).await
    }
}

fn search_deps() -> (ActrId, BTreeMap<String, ExternalDependencyGrant>) {
    let target = ActrId::from_string_repr("4.service@example.test").unwrap();
    let deps = BTreeMap::from([(
        "search".to_owned(),
        ExternalDependencyGrant {
            target: target.clone(),
            routes: BTreeSet::from(["actrium.websearch.v1.WebSearchService.Search".to_owned()]),
        },
    )]);
    (target, deps)
}

#[tokio::test]
async fn forwards_authorized_host_call_and_denies_unauthorized_alias_or_route() {
    let (service, peer, claims, env, gate) = fixture();
    let (search_target, deps) = search_deps();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        let frame = oci::read_frame(&mut server).await.unwrap();
        let session = frame.session.clone();
        let inv_seq = frame.sequence;
        let Some(Body::Invoke(inv)) = frame.body else {
            panic!("expected Invoke");
        };
        // 1. Authorized Call succeeds
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 1,
                body: Some(Body::HostRequest(HostRequest {
                    token: inv.token.clone(),
                    operation: HostOperation::Call as i32,
                    alias: "search".into(),
                    route: "actrium.websearch.v1.WebSearchService.Search".into(),
                    payload: b"query".to_vec(),
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        let res = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(res.sequence, 1);
        let Some(Body::HostResult(op)) = res.body else {
            panic!("expected HostResult");
        };
        assert_eq!(op.into_actr_result().unwrap(), b"search-ok");
        // 2. Unauthorized alias returns PermissionDenied without closing socket
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 2,
                body: Some(Body::HostRequest(HostRequest {
                    token: inv.token.clone(),
                    operation: HostOperation::Call as i32,
                    alias: "other".into(),
                    route: "actrium.websearch.v1.WebSearchService.Search".into(),
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        let res = oci::read_frame(&mut server).await.unwrap();
        let Some(Body::HostResult(op)) = res.body else {
            panic!("expected HostResult");
        };
        assert!(matches!(
            op.into_actr_result(),
            Err(ActrError::PermissionDenied(_))
        ));
        // 3. Unauthorized route returns PermissionDenied without closing socket
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 3,
                body: Some(Body::HostRequest(HostRequest {
                    token: inv.token.clone(),
                    operation: HostOperation::Call as i32,
                    alias: "search".into(),
                    route: "actrium.websearch.v1.WebSearchService.Other".into(),
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        let res = oci::read_frame(&mut server).await.unwrap();
        let Some(Body::HostResult(op)) = res.body else {
            panic!("expected HostResult");
        };
        assert!(matches!(
            op.into_actr_result(),
            Err(ActrError::PermissionDenied(_))
        ));
        // Finally reply to Dispatch
        oci::write_frame(
            &mut server,
            &Frame {
                session,
                sequence: inv_seq,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"done".to_vec()
                )))),
            },
        )
        .await
        .unwrap();
    });
    let guest = ExternalGuest::start_with_dependencies(
        client,
        service.clone(),
        vec!["actr.call".into(), "actr.receive".into()],
        gate,
        deps,
    )
    .await
    .unwrap();
    let calls = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let ctx = RecordingCallContext {
        inner: DummyContext::new(service)
            .with_request_id("one")
            .with_caller_id(peer),
        calls: calls.clone(),
    };
    let reply = guest
        .dispatch_with_verifier(env, &ctx, |_, _, _| Ok((claims.clone(), [11; 32])))
        .await
        .unwrap();
    assert_eq!(reply, b"done");
    let recorded = calls.lock().await;
    assert_eq!(
        *recorded,
        vec![(
            search_target,
            "actrium.websearch.v1.WebSearchService.Search".to_owned(),
            b"query".to_vec(),
        )]
    );
    server_task.await.unwrap();
}

async fn assert_host_request_closes_socket(bad_case: u8) {
    let (service, peer, claims, env, gate) = fixture();
    let (_, deps) = search_deps();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        let frame = oci::read_frame(&mut server).await.unwrap();
        let session = frame.session.clone();
        let Some(Body::Invoke(inv)) = frame.body else {
            panic!("expected Invoke");
        };
        if bad_case == 1 {
            // Prime sequence 2 first, then replay sequence 2
            oci::write_frame(
                &mut server,
                &Frame {
                    session: session.clone(),
                    sequence: 2,
                    body: Some(Body::HostRequest(HostRequest {
                        token: inv.token.clone(),
                        operation: HostOperation::Call as i32,
                        alias: "search".into(),
                        route: "actrium.websearch.v1.WebSearchService.Search".into(),
                        ..Default::default()
                    })),
                },
            )
            .await
            .unwrap();
            let _ = oci::read_frame(&mut server).await.unwrap();
        }
        let (seq, token, op) = match bad_case {
            0 => (1, vec![0; 16], HostOperation::Call),
            1 => (2, inv.token.clone(), HostOperation::Call),
            _ => (1, inv.token.clone(), HostOperation::Https),
        };
        oci::write_frame(
            &mut server,
            &Frame {
                session,
                sequence: seq,
                body: Some(Body::HostRequest(HostRequest {
                    token,
                    operation: op as i32,
                    alias: "search".into(),
                    route: "actrium.websearch.v1.WebSearchService.Search".into(),
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        let mut byte = [0; 1];
        assert_eq!(server.read(&mut byte).await.unwrap(), 0);
    });
    let guest = ExternalGuest::start_with_dependencies(
        client,
        service.clone(),
        vec!["actr.call".into(), "actr.receive".into()],
        gate,
        deps,
    )
    .await
    .unwrap();
    let ctx = RecordingCallContext {
        inner: DummyContext::new(service)
            .with_request_id("one")
            .with_caller_id(peer),
        calls: Arc::default(),
    };
    let res = guest
        .dispatch_with_verifier(env, &ctx, |_, _, _| Ok((claims.clone(), [11; 32])))
        .await;
    assert!(matches!(res, Err(ActrError::DeliveryUncertain { .. })));
    server_task.await.unwrap();
    wait_for_closed(&guest).await;
}

#[tokio::test]
async fn wrong_token_non_monotonic_sequence_and_https_op_close_socket() {
    assert_host_request_closes_socket(0).await;
    assert_host_request_closes_socket(1).await;
    assert_host_request_closes_socket(2).await;
}

#[tokio::test]
async fn rejects_dependencies_without_actr_call_capability() {
    let (service, _, _, _, gate) = fixture();
    let (_, deps) = search_deps();
    let (client, _server) = UnixStream::pair().unwrap();
    let err = match ExternalGuest::start_with_dependencies(
        client,
        service,
        vec!["actr.receive".into()],
        gate,
        deps,
    )
    .await
    {
        Ok(_) => panic!("expected PermissionDenied"),
        Err(err) => err,
    };
    assert!(matches!(err, ActrError::PermissionDenied(_)), "{err:?}");
}

#[tokio::test]
async fn guest_error_reply_propagates_and_keeps_connection_alive() {
    let (service, peer, claims, env, gate) = fixture();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        let mut frame1 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame1.sequence, 3);
        frame1.body = Some(Body::InvokeResult(oci::OperationResult::from(Err(
            ActrError::PermissionDenied("rejected by guest".into()),
        ))));
        oci::write_frame(&mut server, &frame1).await.unwrap();

        let mut frame2 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame2.sequence, 4);
        frame2.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(vec![
            42, 7,
        ]))));
        oci::write_frame(&mut server, &frame2).await.unwrap();
    });
    let guest = ExternalGuest::start(client, service.clone(), vec![], gate)
        .await
        .unwrap();
    let ctx = DummyContext::new(service)
        .with_request_id("one")
        .with_caller_id(peer);
    let err = guest
        .dispatch_with_verifier(env.clone(), &ctx, |_, _, _| Ok((claims.clone(), [11; 32])))
        .await
        .unwrap_err();
    assert!(
        matches!(err, ActrError::PermissionDenied(ref msg) if msg == "rejected by guest"),
        "unexpected error: {err:?}"
    );
    assert!(!guest.is_closed());

    let next_env = RpcEnvelope {
        request_id: "two".into(),
        ..env
    };
    let ok = guest
        .dispatch_with_verifier(next_env, &ctx.with_request_id("two"), |_, _, _| {
            Ok((claims.clone(), [11; 32]))
        })
        .await
        .unwrap();
    assert_eq!(ok, vec![42, 7]);
    server_task.await.unwrap();
}

#[derive(Clone)]
struct ControlledCallContext {
    inner: DummyContext,
    delay: Duration,
    timeouts: Arc<tokio::sync::Mutex<Vec<i64>>>,
    calls: Arc<tokio::sync::Mutex<usize>>,
}

#[async_trait::async_trait]
impl actr_framework::Context for ControlledCallContext {
    fn self_id(&self) -> &ActrId {
        self.inner.self_id()
    }
    fn caller_id(&self) -> Option<&ActrId> {
        self.inner.caller_id()
    }
    fn request_id(&self) -> &str {
        self.inner.request_id()
    }
    async fn call<R: actr_protocol::RpcRequest>(
        &self,
        target: &actr_framework::Dest,
        request: R,
        timeout_ms: i64,
    ) -> ActrResult<R::Response> {
        self.inner.call(target, request, timeout_ms).await
    }
    async fn tell<R: actr_protocol::RpcRequest>(
        &self,
        target: &actr_framework::Dest,
        message: R,
    ) -> ActrResult<()> {
        self.inner.tell(target, message).await
    }
    async fn register_stream<F>(&self, stream_id: String, callback: F) -> ActrResult<()>
    where
        F: Fn(
                actr_protocol::DataChunk,
                ActrId,
            ) -> actr_framework::MaybeSendBoxFuture<'static, ActrResult<()>>
            + actr_framework::MaybeSendSync
            + 'static,
    {
        self.inner.register_stream(stream_id, callback).await
    }
    async fn unregister_stream(&self, stream_id: &str) -> ActrResult<()> {
        self.inner.unregister_stream(stream_id).await
    }
    async fn send_data_chunk(
        &self,
        target: &actr_framework::Dest,
        chunk: actr_protocol::DataChunk,
        payload_type: actr_protocol::PayloadType,
    ) -> ActrResult<()> {
        self.inner
            .send_data_chunk(target, chunk, payload_type)
            .await
    }
    async fn discover_route_candidate(
        &self,
        target_type: &actr_protocol::ActrType,
    ) -> ActrResult<ActrId> {
        self.inner.discover_route_candidate(target_type).await
    }
    async fn call_raw(
        &self,
        _target: &ActrId,
        _route_key: &str,
        _payload: bytes::Bytes,
        timeout_ms: i64,
    ) -> ActrResult<bytes::Bytes> {
        *self.calls.lock().await += 1;
        self.timeouts.lock().await.push(timeout_ms);
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        Ok(bytes::Bytes::from_static(b"slow-ok"))
    }
    async fn register_media_track<F>(&self, track_id: String, callback: F) -> ActrResult<()>
    where
        F: Fn(
                actr_framework::MediaSample,
                ActrId,
            ) -> futures_util::future::BoxFuture<'static, ActrResult<()>>
            + Send
            + Sync
            + 'static,
    {
        self.inner.register_media_track(track_id, callback).await
    }
    async fn unregister_media_track(&self, track_id: &str) -> ActrResult<()> {
        self.inner.unregister_media_track(track_id).await
    }
    async fn send_media_sample(
        &self,
        target: &actr_framework::Dest,
        track_id: &str,
        sample: actr_framework::MediaSample,
    ) -> ActrResult<()> {
        self.inner.send_media_sample(target, track_id, sample).await
    }
    async fn add_media_track(
        &self,
        target: &actr_framework::Dest,
        track_id: &str,
        codec: &str,
        media_type: &str,
    ) -> ActrResult<()> {
        self.inner
            .add_media_track(target, track_id, codec, media_type)
            .await
    }
    async fn remove_media_track(
        &self,
        target: &actr_framework::Dest,
        track_id: &str,
    ) -> ActrResult<()> {
        self.inner.remove_media_track(target, track_id).await
    }
}

#[tokio::test]
async fn slow_host_call_times_out_before_business_deadline_and_keeps_connection_alive() {
    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 600;
    let (_, deps) = search_deps();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        let frame1 = oci::read_frame(&mut server).await.unwrap();
        let session = frame1.session.clone();
        let inv1_seq = frame1.sequence;
        let Some(Body::Invoke(inv1)) = frame1.body else {
            panic!("expected Invoke");
        };
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 1,
                body: Some(Body::HostRequest(HostRequest {
                    token: inv1.token,
                    operation: HostOperation::Call as i32,
                    alias: "search".into(),
                    route: "actrium.websearch.v1.WebSearchService.Search".into(),
                    payload: b"query".to_vec(),
                    timeout_ms: 30_000,
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        let host_res = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(host_res.sequence, 1);
        let Some(Body::HostResult(op)) = host_res.body else {
            panic!("expected HostResult");
        };
        assert!(matches!(op.into_actr_result(), Err(ActrError::TimedOut)));
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: inv1_seq,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"fallback".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();

        let frame2 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame2.sequence, inv1_seq + 1);
        oci::write_frame(
            &mut server,
            &Frame {
                session,
                sequence: frame2.sequence,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"next-ok".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();
    });
    let guest = ExternalGuest::start_with_dependencies(
        client,
        service.clone(),
        vec!["actr.call".into(), "actr.receive".into()],
        gate,
        deps,
    )
    .await
    .unwrap();
    let timeouts = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let calls = Arc::new(tokio::sync::Mutex::new(0));
    let ctx = ControlledCallContext {
        inner: DummyContext::new(service)
            .with_request_id("one")
            .with_caller_id(peer),
        delay: Duration::from_secs(5),
        timeouts: timeouts.clone(),
        calls: calls.clone(),
    };
    let reply1 = guest
        .dispatch_with_verifier(env.clone(), &ctx, |_, _, _| Ok((claims.clone(), [11; 32])))
        .await
        .unwrap();
    assert_eq!(reply1, b"fallback");
    assert!(!guest.is_closed());
    assert_eq!(*calls.lock().await, 1);
    let recorded_timeouts = timeouts.lock().await;
    assert_eq!(recorded_timeouts.len(), 1);
    assert!(
        recorded_timeouts[0] <= 460,
        "expected clamped timeout <= 460ms, got {}ms",
        recorded_timeouts[0]
    );
    drop(recorded_timeouts);

    let env2 = RpcEnvelope {
        request_id: "two".into(),
        ..env
    };
    let ctx2 = ControlledCallContext {
        inner: ctx.inner.with_request_id("two"),
        delay: Duration::ZERO,
        timeouts,
        calls,
    };
    let reply2 = guest
        .dispatch_with_verifier(env2, &ctx2, |_, _, _| Ok((claims.clone(), [11; 32])))
        .await
        .unwrap();
    assert_eq!(reply2, b"next-ok");
    server_task.await.unwrap();
}

#[tokio::test]
async fn host_call_without_margin_returns_timed_out_immediately() {
    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 40;
    let (_, deps) = search_deps();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        let frame = oci::read_frame(&mut server).await.unwrap();
        let session = frame.session.clone();
        let inv_seq = frame.sequence;
        let Some(Body::Invoke(inv)) = frame.body else {
            panic!("expected Invoke");
        };
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 1,
                body: Some(Body::HostRequest(HostRequest {
                    token: inv.token,
                    operation: HostOperation::Call as i32,
                    alias: "search".into(),
                    route: "actrium.websearch.v1.WebSearchService.Search".into(),
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        let host_res = oci::read_frame(&mut server).await.unwrap();
        let Some(Body::HostResult(op)) = host_res.body else {
            panic!("expected HostResult");
        };
        assert!(matches!(op.into_actr_result(), Err(ActrError::TimedOut)));
        oci::write_frame(
            &mut server,
            &Frame {
                session,
                sequence: inv_seq,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"no-dep-call".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();
        let _ = oci::read_frame(&mut server).await;
    });
    let guest = ExternalGuest::start_with_dependencies(
        client,
        service.clone(),
        vec!["actr.call".into(), "actr.receive".into()],
        gate,
        deps,
    )
    .await
    .unwrap();
    let calls = Arc::new(tokio::sync::Mutex::new(0));
    let ctx = ControlledCallContext {
        inner: DummyContext::new(service)
            .with_request_id("one")
            .with_caller_id(peer),
        delay: Duration::from_secs(5),
        timeouts: Arc::default(),
        calls: calls.clone(),
    };
    let reply = guest
        .dispatch_with_verifier(env, &ctx, |_, _, _| Ok((claims.clone(), [11; 32])))
        .await
        .unwrap();
    assert_eq!(reply, b"no-dep-call");
    assert_eq!(*calls.lock().await, 0);
    assert!(!guest.is_closed());
    drop(guest);
    server_task.await.unwrap();
}

#[tokio::test]
async fn single_rpc_timeout_keeps_connection_alive_denies_abandoned_host_calls_and_isolates_late_frames()
 {
    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 200;
    let (_, deps) = search_deps();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let (rpc1_timed_out_tx, rpc1_timed_out_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        // RPC 1 (seq 3): Guest holds off past the 200ms deadline.
        let frame1 = oci::read_frame(&mut server).await.unwrap();
        let session = frame1.session.clone();
        let Some(Body::Invoke(inv1)) = frame1.body else {
            panic!("expected Invoke 1");
        };
        assert_eq!(frame1.sequence, 3);
        rpc1_timed_out_rx.await.unwrap();

        // Guest sends a late HostRequest for abandoned inv1 -> Host must immediately
        // reply PermissionDenied without calling ctx.call_raw().
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 1,
                body: Some(Body::HostRequest(HostRequest {
                    token: inv1.token.clone(),
                    operation: HostOperation::Call as i32,
                    alias: "search".into(),
                    route: "actrium.websearch.v1.WebSearchService.Search".into(),
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        let late_host_res = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(late_host_res.sequence, 1);
        let Some(Body::HostResult(op)) = late_host_res.body else {
            panic!("expected HostResult");
        };
        assert!(matches!(
            op.into_actr_result(),
            Err(ActrError::PermissionDenied(_))
        ));

        // Late InvokeResult for seq 3 must be discarded, not returned to RPC 2.
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 3,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"stale-1".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();

        // Only now does Driver send Invoke 2 (seq 4) to the 1-slot legacy Guest.
        let frame2 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame2.sequence, 4);
        assert!(matches!(frame2.body, Some(Body::Invoke(_))));

        // Real InvokeResult for seq 4 completes RPC 2 cleanly.
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 4,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"fresh-2".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();

        // RPC 3 (seq 5): reusing the now-settled inv1 token must close the socket.
        let frame3 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame3.sequence, 5);
        oci::write_frame(
            &mut server,
            &Frame {
                session,
                sequence: 2,
                body: Some(Body::HostRequest(HostRequest {
                    token: inv1.token,
                    operation: HostOperation::Call as i32,
                    alias: "search".into(),
                    route: "actrium.websearch.v1.WebSearchService.Search".into(),
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        let mut byte = [0; 1];
        assert_eq!(server.read(&mut byte).await.unwrap(), 0);
    });
    let guest = ExternalGuest::start_with_dependencies(
        client,
        service.clone(),
        vec!["actr.call".into(), "actr.receive".into()],
        gate,
        deps,
    )
    .await
    .unwrap();
    let calls = Arc::new(tokio::sync::Mutex::new(0));
    let ctx1 = ControlledCallContext {
        inner: DummyContext::new(service)
            .with_request_id("one")
            .with_caller_id(peer),
        delay: Duration::ZERO,
        timeouts: Arc::default(),
        calls: calls.clone(),
    };
    let err1 = guest
        .dispatch_with_verifier(env.clone(), &ctx1, |_, _, _| Ok((claims.clone(), [11; 32])))
        .await
        .unwrap_err();
    assert!(matches!(err1, ActrError::DeliveryUncertain { .. }));
    assert!(!guest.is_closed());
    rpc1_timed_out_tx.send(()).unwrap();

    let env2 = RpcEnvelope {
        request_id: "two".into(),
        timeout_ms: 2_000,
        ..env.clone()
    };
    let ctx2 = ControlledCallContext {
        inner: ctx1.inner.clone().with_request_id("two"),
        delay: Duration::ZERO,
        timeouts: Arc::default(),
        calls: calls.clone(),
    };
    let reply2 = guest
        .dispatch_with_verifier(env2, &ctx2, |_, _, _| Ok((claims.clone(), [11; 32])))
        .await
        .unwrap();
    assert_eq!(reply2, b"fresh-2");
    assert_eq!(*calls.lock().await, 0);
    assert!(!guest.is_closed());

    let env3 = RpcEnvelope {
        request_id: "three".into(),
        timeout_ms: 2_000,
        ..env
    };
    let ctx3 = ControlledCallContext {
        inner: ctx1.inner.with_request_id("three"),
        delay: Duration::ZERO,
        timeouts: Arc::default(),
        calls,
    };
    let err3 = guest
        .dispatch_with_verifier(env3, &ctx3, |_, _, _| Ok((claims.clone(), [11; 32])))
        .await
        .unwrap_err();
    assert!(matches!(err3, ActrError::DeliveryUncertain { .. }));
    server_task.await.unwrap();
    wait_for_closed(&guest).await;
}

#[tokio::test]
async fn in_flight_host_call_unblocks_guest_with_permission_denied_when_caller_is_dropped() {
    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 5_000;
    let (_, deps) = search_deps();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let (host_call_started_tx, host_call_started_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        let frame1 = oci::read_frame(&mut server).await.unwrap();
        let session = frame1.session.clone();
        let Some(Body::Invoke(inv1)) = frame1.body else {
            panic!("expected Invoke 1");
        };
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 1,
                body: Some(Body::HostRequest(HostRequest {
                    token: inv1.token,
                    operation: HostOperation::Call as i32,
                    alias: "search".into(),
                    route: "actrium.websearch.v1.WebSearchService.Search".into(),
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        // Once the caller is dropped, Driver immediately sends PermissionDenied to unblock Guest.
        let host_res = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(host_res.sequence, 1);
        let Some(Body::HostResult(op)) = host_res.body else {
            panic!("expected HostResult");
        };
        assert!(matches!(
            op.into_actr_result(),
            Err(ActrError::PermissionDenied(_))
        ));
        // Guest finishes inv1 cleanly; Driver discards it.
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: frame1.sequence,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"abandoned-1".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();

        // Next caller B succeeds on the intact socket.
        let frame2 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame2.sequence, frame1.sequence + 1);
        oci::write_frame(
            &mut server,
            &Frame {
                session,
                sequence: frame2.sequence,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"healthy-2".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();
        let _ = oci::read_frame(&mut server).await;
    });

    #[derive(Clone)]
    struct BlockingCallContext {
        inner: DummyContext,
        started: Arc<tokio::sync::Mutex<Option<oneshot::Sender<()>>>>,
    }
    #[async_trait::async_trait]
    impl actr_framework::Context for BlockingCallContext {
        fn self_id(&self) -> &ActrId {
            self.inner.self_id()
        }
        fn caller_id(&self) -> Option<&ActrId> {
            self.inner.caller_id()
        }
        fn request_id(&self) -> &str {
            self.inner.request_id()
        }
        async fn call<R: actr_protocol::RpcRequest>(
            &self,
            target: &actr_framework::Dest,
            request: R,
            timeout_ms: i64,
        ) -> ActrResult<R::Response> {
            self.inner.call(target, request, timeout_ms).await
        }
        async fn tell<R: actr_protocol::RpcRequest>(
            &self,
            target: &actr_framework::Dest,
            message: R,
        ) -> ActrResult<()> {
            self.inner.tell(target, message).await
        }
        async fn register_stream<F>(&self, stream_id: String, callback: F) -> ActrResult<()>
        where
            F: Fn(
                    actr_protocol::DataChunk,
                    ActrId,
                ) -> actr_framework::MaybeSendBoxFuture<'static, ActrResult<()>>
                + actr_framework::MaybeSendSync
                + 'static,
        {
            self.inner.register_stream(stream_id, callback).await
        }
        async fn unregister_stream(&self, stream_id: &str) -> ActrResult<()> {
            self.inner.unregister_stream(stream_id).await
        }
        async fn send_data_chunk(
            &self,
            target: &actr_framework::Dest,
            chunk: actr_protocol::DataChunk,
            payload_type: actr_protocol::PayloadType,
        ) -> ActrResult<()> {
            self.inner
                .send_data_chunk(target, chunk, payload_type)
                .await
        }
        async fn discover_route_candidate(
            &self,
            target_type: &actr_protocol::ActrType,
        ) -> ActrResult<ActrId> {
            self.inner.discover_route_candidate(target_type).await
        }
        async fn call_raw(
            &self,
            _target: &ActrId,
            _route_key: &str,
            _payload: bytes::Bytes,
            _timeout_ms: i64,
        ) -> ActrResult<bytes::Bytes> {
            if let Some(tx) = self.started.lock().await.take() {
                let _ = tx.send(());
            }
            std::future::pending().await
        }
        async fn register_media_track<F>(&self, track_id: String, callback: F) -> ActrResult<()>
        where
            F: Fn(
                    actr_framework::MediaSample,
                    ActrId,
                ) -> futures_util::future::BoxFuture<'static, ActrResult<()>>
                + Send
                + Sync
                + 'static,
        {
            self.inner.register_media_track(track_id, callback).await
        }
        async fn unregister_media_track(&self, track_id: &str) -> ActrResult<()> {
            self.inner.unregister_media_track(track_id).await
        }
        async fn send_media_sample(
            &self,
            target: &actr_framework::Dest,
            track_id: &str,
            sample: actr_framework::MediaSample,
        ) -> ActrResult<()> {
            self.inner.send_media_sample(target, track_id, sample).await
        }
        async fn add_media_track(
            &self,
            target: &actr_framework::Dest,
            track_id: &str,
            codec: &str,
            media_type: &str,
        ) -> ActrResult<()> {
            self.inner
                .add_media_track(target, track_id, codec, media_type)
                .await
        }
        async fn remove_media_track(
            &self,
            target: &actr_framework::Dest,
            track_id: &str,
        ) -> ActrResult<()> {
            self.inner.remove_media_track(target, track_id).await
        }
    }

    let guest = ExternalGuest::start_with_dependencies(
        client,
        service.clone(),
        vec!["actr.call".into(), "actr.receive".into()],
        gate,
        deps,
    )
    .await
    .unwrap();
    let base_ctx = DummyContext::new(service).with_caller_id(peer);
    let ctx1 = BlockingCallContext {
        inner: base_ctx.clone().with_request_id("one"),
        started: Arc::new(tokio::sync::Mutex::new(Some(host_call_started_tx))),
    };
    {
        let dispatch_a = guest
            .dispatch_with_verifier(env.clone(), &ctx1, |_, _, _| Ok((claims.clone(), [11; 32])));
        tokio::pin!(dispatch_a);
        tokio::select! {
            _ = &mut dispatch_a => panic!("dispatch A unexpectedly finished"),
            res = host_call_started_rx => res.unwrap(),
        }
        // Drop caller A while ctx.call_raw is in flight.
    }
    assert!(!guest.is_closed());

    let env2 = RpcEnvelope {
        request_id: "two".into(),
        ..env
    };
    let reply2 = guest
        .dispatch_with_verifier(env2, &base_ctx.with_request_id("two"), |_, _, _| {
            Ok((claims.clone(), [11; 32]))
        })
        .await
        .unwrap();
    assert_eq!(reply2, b"healthy-2");
    assert!(!guest.is_closed());
    drop(guest);
    server_task.await.unwrap();
}

#[tokio::test]
async fn unknown_invoke_result_sequence_still_closes_socket() {
    let (service, peer, claims, env, gate) = fixture();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        let frame = oci::read_frame(&mut server).await.unwrap();
        oci::write_frame(
            &mut server,
            &Frame {
                session: frame.session,
                sequence: 999,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(vec![1])))),
            },
        )
        .await
        .unwrap();
        let mut byte = [0; 1];
        assert_eq!(server.read(&mut byte).await.unwrap(), 0);
    });
    let guest = ExternalGuest::start(client, service.clone(), vec![], gate)
        .await
        .unwrap();
    let ctx = DummyContext::new(service)
        .with_request_id("one")
        .with_caller_id(peer);
    let err = guest
        .dispatch_with_verifier(env, &ctx, |_, _, _| Ok((claims.clone(), [11; 32])))
        .await
        .unwrap_err();
    assert!(matches!(err, ActrError::DeliveryUncertain { .. }));
    server_task.await.unwrap();
    wait_for_closed(&guest).await;
}

#[tokio::test]
async fn consecutive_timeouts_do_not_overflow_one_slot_guest_queue() {
    use tokio::sync::mpsc;

    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 120;
    let (_, deps) = search_deps();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let (release_a_tx, release_a_rx) = oneshot::channel();
    let (guest_started_a_tx, guest_started_a_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        let (mut read, mut write) = server.into_split();
        let (incoming_tx, mut incoming_rx) = mpsc::channel::<Frame>(1);
        let reader = tokio::spawn(async move {
            loop {
                let Ok(frame) = oci::read_frame(&mut read).await else {
                    break;
                };
                if matches!(frame.body, Some(Body::Invoke(_))) {
                    // Mirror legacy Guest SDK: one-slot incoming queue with try_send.
                    incoming_tx
                        .try_send(frame)
                        .expect("Guest incoming queue overflowed");
                }
            }
        });

        let frame_a = incoming_rx.recv().await.unwrap();
        assert_eq!(frame_a.sequence, 3);
        guest_started_a_tx.send(()).unwrap();
        release_a_rx.await.unwrap();
        oci::write_frame(
            &mut write,
            &Frame {
                session: frame_a.session.clone(),
                sequence: frame_a.sequence,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"late-a".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();

        let frame_d = incoming_rx.recv().await.unwrap();
        assert_eq!(frame_d.sequence, 4);
        assert_eq!(
            match &frame_d.body {
                Some(Body::Invoke(inv)) => inv.request_id.as_str(),
                _ => panic!("expected Invoke D"),
            },
            "four"
        );
        oci::write_frame(
            &mut write,
            &Frame {
                session: frame_d.session,
                sequence: frame_d.sequence,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"ok-d".to_vec()
                )))),
            },
        )
        .await
        .unwrap();
        reader.await.unwrap();
        drop(write);
    });

    let guest = ExternalGuest::start_with_dependencies(
        client,
        service.clone(),
        vec!["actr.call".into(), "actr.receive".into()],
        gate,
        deps,
    )
    .await
    .unwrap();
    let base_ctx = DummyContext::new(service).with_caller_id(peer);

    let err_a = guest
        .dispatch_with_verifier(
            env.clone(),
            &base_ctx.clone().with_request_id("one"),
            |_, _, _| Ok((claims.clone(), [11; 32])),
        )
        .await
        .unwrap_err();
    tokio::time::timeout(Duration::from_secs(2), guest_started_a_rx)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(err_a, ActrError::DeliveryUncertain { .. }));
    assert!(!guest.is_closed());

    // Calls B and C both time out while A is still executing; neither may send an Invoke.
    for req_id in ["two", "three"] {
        let next_env = RpcEnvelope {
            request_id: req_id.into(),
            ..env.clone()
        };
        let err = guest
            .dispatch_with_verifier(
                next_env,
                &base_ctx.clone().with_request_id(req_id),
                |_, _, _| Ok((claims.clone(), [11; 32])),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, ActrError::TimedOut), "unexpected: {err:?}");
        assert!(!guest.is_closed());
    }

    release_a_tx.send(()).unwrap();
    let env_d = RpcEnvelope {
        request_id: "four".into(),
        timeout_ms: 2_000,
        ..env
    };
    let reply_d = guest
        .dispatch_with_verifier(env_d, &base_ctx.with_request_id("four"), |_, _, _| {
            Ok((claims.clone(), [11; 32]))
        })
        .await
        .unwrap();
    assert_eq!(reply_d, b"ok-d");
    assert!(!guest.is_closed());
    drop(guest);
    server_task.await.unwrap();
}

#[tokio::test]
async fn dropping_outer_dispatch_future_keeps_socket_alive_and_discards_late_reply() {
    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 5_000;
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let (received_tx, received_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        let mut frame1 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame1.sequence, 3);
        received_tx.send(()).unwrap();
        release_rx.await.unwrap();
        frame1.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(
            b"dropped-caller".to_vec(),
        ))));
        oci::write_frame(&mut server, &frame1).await.unwrap();

        let mut frame2 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame2.sequence, 4);
        frame2.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(
            b"next-caller".to_vec(),
        ))));
        oci::write_frame(&mut server, &frame2).await.unwrap();
        let _ = oci::read_frame(&mut server).await;
    });
    let guest = ExternalGuest::start(client, service.clone(), vec![], gate)
        .await
        .unwrap();
    let base_ctx = DummyContext::new(service).with_caller_id(peer);
    {
        let ctx1 = base_ctx.clone().with_request_id("one");
        let dispatch = guest
            .dispatch_with_verifier(env.clone(), &ctx1, |_, _, _| Ok((claims.clone(), [11; 32])));
        tokio::pin!(dispatch);
        tokio::select! {
            _ = &mut dispatch => panic!("dispatch unexpectedly completed"),
            res = received_rx => res.unwrap(),
        }
        // Drop outer dispatch future mid-flight (e.g., outer tokio::time::timeout).
    }
    assert!(!guest.is_closed());
    release_tx.send(()).unwrap();

    let env2 = RpcEnvelope {
        request_id: "two".into(),
        ..env
    };
    let reply2 = guest
        .dispatch_with_verifier(env2, &base_ctx.with_request_id("two"), |_, _, _| {
            Ok((claims.clone(), [11; 32]))
        })
        .await
        .unwrap();
    assert_eq!(reply2, b"next-caller");
    assert!(!guest.is_closed());
    drop(guest);
    server_task.await.unwrap();
}

#[tokio::test]
async fn dropping_outer_dispatch_future_during_large_write_keeps_socket_intact() {
    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 5_000;
    env.payload = Some(vec![0x5a; 2 * 1024 * 1024].into());
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let (write_started_tx, write_started_rx) = oneshot::channel();
    let (dropped_tx, dropped_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        // Read only the 4-byte length prefix to confirm Driver started writing frame 1
        // before caller A drops its future; then finish reading the full 2 MiB frame.
        let mut len_buf = [0u8; 4];
        server.read_exact(&mut len_buf).await.unwrap();
        write_started_tx.send(()).unwrap();
        dropped_rx.await.unwrap();
        let frame_len = u32::from_be_bytes(len_buf) as usize;
        let mut payload_buf = vec![0u8; frame_len];
        server.read_exact(&mut payload_buf).await.unwrap();
        let mut frame1 = Frame::decode(payload_buf.as_slice()).unwrap();
        assert_eq!(frame1.sequence, 3);
        frame1.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(
            b"late-large".to_vec(),
        ))));
        oci::write_frame(&mut server, &frame1).await.unwrap();

        let mut frame2 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame2.sequence, 4);
        frame2.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(
            b"after-large".to_vec(),
        ))));
        oci::write_frame(&mut server, &frame2).await.unwrap();
        let _ = oci::read_frame(&mut server).await;
    });
    let guest = ExternalGuest::start(client, service.clone(), vec![], gate)
        .await
        .unwrap();
    let base_ctx = DummyContext::new(service).with_caller_id(peer);
    {
        let ctx1 = base_ctx.clone().with_request_id("one");
        let dispatch = guest
            .dispatch_with_verifier(env.clone(), &ctx1, |_, _, _| Ok((claims.clone(), [11; 32])));
        tokio::pin!(dispatch);
        tokio::select! {
            _ = &mut dispatch => panic!("dispatch unexpectedly finished before server read"),
            res = write_started_rx => res.unwrap(),
        }
        // Drop caller A mid-write: Driver owns the write half, so framing stays intact.
    }
    dropped_tx.send(()).unwrap();

    let env2 = RpcEnvelope {
        request_id: "two".into(),
        payload: Some(vec![1, 2, 3].into()),
        ..env
    };
    let reply2 = guest
        .dispatch_with_verifier(env2, &base_ctx.with_request_id("two"), |_, _, _| {
            Ok((claims.clone(), [11; 32]))
        })
        .await
        .unwrap();
    assert_eq!(reply2, b"after-large");
    assert!(!guest.is_closed());
    drop(guest);
    server_task.await.unwrap();
}

#[tokio::test]
async fn chained_session_gate_renewal_rotates_a_to_b_to_c_through_rpc_gate_without_interrupting_inflight()
 {
    use std::sync::{Mutex, atomic::AtomicUsize};

    let (service, peer, mut claims_a, mut env, gate) = fixture();
    env.timeout_ms = 10_000;
    let (_, deps) = search_deps();

    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let (received_tx, received_rx) = oneshot::channel();
    let (host1_tx, host1_rx) = oneshot::channel();
    let (host1_done_tx, host1_done_rx) = oneshot::channel();
    let (host2_tx, host2_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        let frame1 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame1.sequence, 3);
        let session = frame1.session.clone();
        let Some(Body::Invoke(inv1)) = frame1.body else {
            panic!("expected Invoke");
        };
        received_tx.send(()).unwrap();

        // HostRequest #1 during the A->B skew window (Verifier already rotated
        // the RPC grant to B while SessionGate still holds A).
        host1_rx.await.unwrap();
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 1,
                body: Some(Body::HostRequest(HostRequest {
                    token: inv1.token.clone(),
                    operation: HostOperation::Call as i32,
                    alias: "search".into(),
                    route: "actrium.websearch.v1.WebSearchService.Search".into(),
                    payload: b"host-during-ab-skew".to_vec(),
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        let res1 = oci::read_frame(&mut server).await.unwrap();
        let Some(Body::HostResult(op1)) = res1.body else {
            panic!("expected HostResult 1");
        };
        assert_eq!(op1.into_actr_result().unwrap(), b"search-ok");
        host1_done_tx.send(()).unwrap();

        // HostRequest #2 after A -> B -> C (two chained renewals, zero history).
        host2_rx.await.unwrap();
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 2,
                body: Some(Body::HostRequest(HostRequest {
                    token: inv1.token.clone(),
                    operation: HostOperation::Call as i32,
                    alias: "search".into(),
                    route: "actrium.websearch.v1.WebSearchService.Search".into(),
                    payload: b"host-after-abc".to_vec(),
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        let res2 = oci::read_frame(&mut server).await.unwrap();
        let Some(Body::HostResult(op2)) = res2.body else {
            panic!("expected HostResult 2");
        };
        assert_eq!(op2.into_actr_result().unwrap(), b"search-ok");

        release_rx.await.unwrap();
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: 3,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"a-to-b-to-c-completed".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();

        // Follow-up request admitted under current admission C succeeds on the same Guest.
        let mut frame2 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame2.sequence, 4);
        frame2.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(
            b"v3-completed".to_vec(),
        ))));
        oci::write_frame(&mut server, &frame2).await.unwrap();
        let _ = oci::read_frame(&mut server).await;
    });

    let guest = ExternalGuest::start_with_dependencies(
        client,
        service.clone(),
        vec!["actr.call".into(), "actr.receive".into()],
        gate.clone(),
        deps,
    )
    .await
    .unwrap();

    let now = now_ms();
    claims_a.issued_at_ms = now.saturating_sub(1);
    claims_a.not_after_ms = now + 600;

    let mut channel = crate::transport::secure_channel::test_context(1);
    channel.local_actr_id = service.clone();
    channel.peer_actr_id = peer.clone();
    let channel = Arc::new(channel);

    let next_admission = Arc::new(Mutex::new(vec![5u8; 16]));
    let last_not_after = Arc::new(Mutex::new(claims_a.not_after_ms));
    let issued_count = Arc::new(AtomicUsize::new(0));
    let issuer_admission = next_admission.clone();
    let issuer_not_after = last_not_after.clone();
    let issuer_count = issued_count.clone();
    let template = claims_a.clone();
    let issuer: Arc<dyn Fn() -> Result<Claims, ()> + Send + Sync> = Arc::new(move || {
        let admission = issuer_admission.lock().unwrap().clone();
        let seq = issuer_count.fetch_add(1, Ordering::SeqCst) + 1;
        let current_now = now_ms();
        let ttl = if admission == vec![5u8; 16] {
            600
        } else {
            4_000
        };
        let mut prev_not_after = issuer_not_after.lock().unwrap();
        let next_deadline = (current_now + ttl).max(*prev_not_after + 1);
        *prev_not_after = next_deadline;
        let claims = Claims {
            admission,
            issued_at_ms: current_now.max(template.issued_at_ms + seq as u64),
            not_after_ms: next_deadline,
            ..template.clone()
        };
        Ok(claims)
    });

    let permit_a = crate::verifier::InboundPermit::for_test_claims(
        crate::transport::RpcPin {
            channel: channel.clone(),
            not_after_ms: claims_a.not_after_ms,
        },
        claims_a.clone(),
        &env,
        Some(issuer),
    );
    let reply_permit_a = permit_a.clone();
    let calls = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let ctx_a = RecordingCallContext {
        inner: DummyContext::new(service.clone())
            .with_request_id("one")
            .with_caller_id(peer.clone()),
        calls: calls.clone(),
    };
    let guest_a = guest.clone();
    let env_a = env.clone();
    let call_a = tokio::spawn(async move {
        crate::verifier::dispatch(
            Some(permit_a),
            guest_a.dispatch_authenticated(env_a, &ctx_a),
        )
        .await
    });

    tokio::time::timeout(Duration::from_secs(2), received_rx)
        .await
        .unwrap()
        .unwrap();

    // Step 1: Verifier grant rotates A -> B while SessionGate still holds A.
    tokio::time::timeout(Duration::from_secs(2), async {
        while reply_permit_a.current_admission().as_deref() != Some(&[5u8; 16][..]) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("InboundPermit must rotate to admission B");
    host1_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), host1_done_rx)
        .await
        .unwrap()
        .unwrap();

    // Step 2: SessionGate advances A -> B, then Verifier & SessionGate advance B -> C.
    let now = now_ms();
    gate.admit(
        Uuid::from_u128(1),
        [3; 32],
        [5; 16],
        Some([2; 16]),
        now + 45_000,
        4,
    )
    .unwrap();
    *next_admission.lock().unwrap() = vec![6u8; 16];
    tokio::time::timeout(Duration::from_secs(2), async {
        while reply_permit_a.current_admission().as_deref() != Some(&[6u8; 16][..]) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("InboundPermit must rotate to admission C");
    gate.admit(
        Uuid::from_u128(1),
        [3; 32],
        [6; 16],
        Some([5; 16]),
        now + 60_000,
        4,
    )
    .unwrap();
    host2_tx.send(()).unwrap();
    release_tx.send(()).unwrap();

    let reply_a = tokio::time::timeout(Duration::from_secs(2), call_a)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(reply_a, b"a-to-b-to-c-completed");
    assert_eq!(calls.lock().await.len(), 2);

    // Reply-time re-authorization under C preserves the exact admitted authority_id.
    let now = now_ms();
    let claims_c = Claims {
        admission: vec![6; 16],
        issued_at_ms: now.saturating_sub(1),
        not_after_ms: now + 4_000,
        ..claims_a.clone()
    };
    let permit_c = crate::verifier::InboundPermit::for_test_claims(
        crate::transport::RpcPin {
            channel,
            not_after_ms: claims_c.not_after_ms,
        },
        claims_c.clone(),
        &env,
        None,
    );
    assert_eq!(reply_permit_a.authority_id, permit_c.authority_id);
    assert!(reply_permit_a.current_pin().is_some());

    // New work requires exact current admission C (no admission history for A or B).
    let base_ctx = DummyContext::new(service).with_caller_id(peer);
    for (req_id, stale_admission) in [("stale-a", vec![2; 16]), ("stale-b", vec![5; 16])] {
        let stale_claims = Claims {
            admission: stale_admission,
            ..claims_c.clone()
        };
        let stale_env = RpcEnvelope {
            request_id: req_id.into(),
            ..env.clone()
        };
        let res = guest
            .dispatch_with_verifier(
                stale_env,
                &base_ctx.clone().with_request_id(req_id),
                |_, _, _| Ok((stale_claims.clone(), [12; 32])),
            )
            .await;
        assert!(matches!(res, Err(ActrError::PermissionDenied(_))));
    }

    let env_c = RpcEnvelope {
        request_id: "two".into(),
        ..env
    };
    let reply_c = guest
        .dispatch_with_verifier(env_c, &base_ctx.with_request_id("two"), |_, _, _| {
            Ok((claims_c.clone(), [12; 32]))
        })
        .await
        .unwrap();
    assert_eq!(reply_c, b"v3-completed");
    assert!(!guest.is_closed());
    drop(guest);
    tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn queued_invocation_is_rejected_on_admission_expiry_without_closing_guest_or_inflight() {
    let (service, peer, mut claims, mut env, _) = fixture();
    env.timeout_ms = 5_000;
    let gate = Arc::new(SessionGate::default());
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected = service.clone();
    let (first_started_tx, first_started_rx) = oneshot::channel();
    let (release_first_tx, release_first_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        // Legacy max_inflight = 1 so the second invocation stays queued in pending_queue.
        acknowledge_start_with_max_inflight(&mut server, &expected, 0).await;
        let mut frame1 = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame1.sequence, 3);
        first_started_tx.send(()).unwrap();
        release_first_rx.await.unwrap();
        frame1.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(
            b"first-completed".to_vec(),
        ))));
        oci::write_frame(&mut server, &frame1).await.unwrap();
        // Queued second request must NEVER reach the Guest socket; wait for EOF.
        let mut byte = [0; 1];
        assert_eq!(server.read(&mut byte).await.unwrap(), 0);
    });
    let now = now_ms();
    let admission_until = now + 450;
    claims.not_after_ms = admission_until;
    gate.admit(
        Uuid::from_u128(1),
        [3; 32],
        [2; 16],
        None,
        admission_until,
        4,
    )
    .unwrap();
    gate.set_report_deadline(now + 30_000).unwrap();
    let guest = ExternalGuest::start(client, service.clone(), vec![], gate.clone())
        .await
        .unwrap();
    let live_claims = Arc::new(std::sync::RwLock::new(claims.clone()));

    let base_ctx = DummyContext::new(service).with_caller_id(peer);
    let g1 = guest.clone();
    let c1 = live_claims.clone();
    let ctx1 = base_ctx.clone().with_request_id("one");
    let env1 = env.clone();
    let call1 = tokio::spawn(async move {
        g1.dispatch_with_verifier(env1, &ctx1, |_, _, _| {
            Ok((c1.read().unwrap().clone(), [11; 32]))
        })
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), first_started_rx)
        .await
        .unwrap()
        .unwrap();

    // Queue a second invocation before admission_until expires while slot 1 is busy.
    // Waiting for 4 verifier calls ensures call2 passed begin(), cmd_tx.reserve(),
    // pre-send recheck, and entered the post-send in-flight loop (queued in Driver).
    let g2 = guest.clone();
    let c2 = live_claims.clone();
    let call2_checks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let call2_checks_clone = call2_checks.clone();
    let ctx2 = base_ctx.clone().with_request_id("two");
    let env2 = RpcEnvelope {
        request_id: "two".into(),
        ..env
    };
    let call2 = tokio::spawn(async move {
        g2.dispatch_with_verifier(env2, &ctx2, |_, _, _| {
            call2_checks_clone.fetch_add(1, Ordering::SeqCst);
            Ok((c2.read().unwrap().clone(), [12; 32]))
        })
        .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while call2_checks.load(Ordering::SeqCst) < 4 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("call2 must enqueue into Driver before admission expires");

    // Refresh channel claims so only SessionGate admission expires.
    {
        let mut refreshed = live_claims.write().unwrap();
        refreshed.issued_at_ms = now_ms();
        refreshed.not_after_ms = now_ms() + 4_000;
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while gate.can_admit(now_ms()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("admission deadline must expire");
    assert!(!guest.is_closed());

    // Release call 1; Driver completes call 1 and rejects queued call 2 cleanly.
    release_first_tx.send(()).unwrap();
    let res1 = tokio::time::timeout(Duration::from_secs(2), call1)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(res1, b"first-completed");
    let res2 = tokio::time::timeout(Duration::from_secs(2), call2)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(res2, Err(ActrError::PermissionDenied(_))),
        "queued-not-yet-sent invocation must be rejected cleanly with PermissionDenied, got {res2:?}"
    );
    assert!(!guest.is_closed());
    drop(guest);
    tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn drain_timeout_closes_wedged_guest_socket() {
    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 100;
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        let _frame = oci::read_frame(&mut server).await.unwrap();
        // Guest hangs forever and never sends InvokeResult; Driver must close after drain_timeout.
        let mut byte = [0; 1];
        assert_eq!(server.read(&mut byte).await.unwrap(), 0);
    });
    let guest = ExternalGuest::start_with_options(
        client,
        service.clone(),
        vec![],
        gate,
        BTreeMap::new(),
        oci::DEFAULT_MAX_INFLIGHT,
        Duration::from_millis(150),
    )
    .await
    .unwrap();
    let ctx = DummyContext::new(service)
        .with_request_id("one")
        .with_caller_id(peer);
    let err = guest
        .dispatch_with_verifier(env, &ctx, |_, _, _| Ok((claims.clone(), [11; 32])))
        .await
        .unwrap_err();
    assert!(matches!(err, ActrError::DeliveryUncertain { .. }));
    tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .unwrap()
        .unwrap();
    wait_for_closed(&guest).await;
}

#[tokio::test]
async fn legacy_guest_degrades_to_max_inflight_one_under_16_concurrent_requests() {
    use tokio::sync::mpsc;

    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 5_000;
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let server_task = tokio::spawn(async move {
        acknowledge_start_with_max_inflight(&mut server, &expected_service, 0).await;
        let (mut read, mut write) = server.into_split();
        let (incoming_tx, mut incoming_rx) = mpsc::channel::<Frame>(1);
        let reader = tokio::spawn(async move {
            loop {
                let Ok(frame) = oci::read_frame(&mut read).await else {
                    break;
                };
                incoming_tx
                    .try_send(frame)
                    .expect("legacy 1-slot Guest queue overflowed");
            }
        });
        for _ in 0..16 {
            let frame = incoming_rx.recv().await.unwrap();
            let Some(Body::Invoke(inv)) = frame.body else {
                panic!("expected Invoke");
            };
            tokio::time::sleep(Duration::from_millis(5)).await;
            oci::write_frame(
                &mut write,
                &Frame {
                    session: frame.session,
                    sequence: frame.sequence,
                    body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(inv
                        .request_id
                        .into_bytes())))),
                },
            )
            .await
            .unwrap();
        }
        drop(write);
        reader.await.unwrap();
    });
    let guest = ExternalGuest::start(client, service.clone(), vec![], gate)
        .await
        .unwrap();
    assert_eq!(guest.max_inflight(), 1);

    let mut handles = Vec::new();
    for i in 0..16 {
        let req_id = format!("req-{i}");
        let env_i = RpcEnvelope {
            request_id: req_id.clone(),
            ..env.clone()
        };
        let ctx_i = DummyContext::new(service.clone())
            .with_request_id(req_id.clone())
            .with_caller_id(peer.clone());
        let guest_i = guest.clone();
        let claims_i = claims.clone();
        handles.push(tokio::spawn(async move {
            let res = guest_i
                .dispatch_with_verifier(env_i, &ctx_i, |_, _, _| Ok((claims_i.clone(), [11; 32])))
                .await
                .unwrap();
            assert_eq!(res, req_id.into_bytes());
        }));
    }
    for handle in handles {
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .unwrap()
            .unwrap();
    }
    drop(guest);
    server_task.await.unwrap();
}

#[tokio::test]
async fn multiplexed_guest_runs_concurrent_dispatches_without_head_of_line_blocking() {
    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 5_000;
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let (a_received_tx, a_received_rx) = oneshot::channel();
    let (release_a_tx, release_a_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start_with_max_inflight(&mut server, &expected_service, 64).await;
        // Receive A first and hold it open.
        let frame_a = oci::read_frame(&mut server).await.unwrap();
        let Some(Body::Invoke(inv_a)) = frame_a.body else {
            panic!("expected Invoke A");
        };
        assert_eq!(inv_a.request_id, "slow-a");
        a_received_tx.send(()).unwrap();

        // While A is still blocked, serve B, C, D immediately.
        for _ in 0..3 {
            let frame = oci::read_frame(&mut server).await.unwrap();
            let Some(Body::Invoke(inv)) = frame.body else {
                panic!("expected fast Invoke");
            };
            oci::write_frame(
                &mut server,
                &Frame {
                    session: frame.session,
                    sequence: frame.sequence,
                    body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(inv
                        .request_id
                        .into_bytes())))),
                },
            )
            .await
            .unwrap();
        }

        // Now complete A.
        release_a_rx.await.unwrap();
        oci::write_frame(
            &mut server,
            &Frame {
                session: frame_a.session,
                sequence: frame_a.sequence,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"slow-a-done".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();
    });

    let guest = ExternalGuest::start(client, service.clone(), vec![], gate)
        .await
        .unwrap();
    assert_eq!(guest.max_inflight(), 64);

    let guest_a = guest.clone();
    let env_a = RpcEnvelope {
        request_id: "slow-a".into(),
        ..env.clone()
    };
    let ctx_a = DummyContext::new(service.clone())
        .with_request_id("slow-a")
        .with_caller_id(peer.clone());
    let claims_a = claims.clone();
    let call_a = tokio::spawn(async move {
        guest_a
            .dispatch_with_verifier(env_a, &ctx_a, |_, _, _| Ok((claims_a.clone(), [11; 32])))
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), a_received_rx)
        .await
        .unwrap()
        .unwrap();

    // B, C, D must complete rapidly while A is still in flight.
    let mut fast_handles = Vec::new();
    for id in ["fast-b", "fast-c", "fast-d"] {
        let env_fast = RpcEnvelope {
            request_id: id.into(),
            ..env.clone()
        };
        let ctx_fast = DummyContext::new(service.clone())
            .with_request_id(id)
            .with_caller_id(peer.clone());
        let guest_fast = guest.clone();
        let claims_fast = claims.clone();
        fast_handles.push(tokio::spawn(async move {
            let reply = guest_fast
                .dispatch_with_verifier(env_fast, &ctx_fast, |_, _, _| {
                    Ok((claims_fast.clone(), [12; 32]))
                })
                .await
                .unwrap();
            assert_eq!(reply, id.as_bytes());
        }));
    }
    for handle in fast_handles {
        tokio::time::timeout(Duration::from_millis(500), handle)
            .await
            .unwrap()
            .unwrap();
    }

    release_a_tx.send(()).unwrap();
    let reply_a = tokio::time::timeout(Duration::from_secs(2), call_a)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(reply_a, b"slow-a-done");
    drop(guest);
    server_task.await.unwrap();
}

#[tokio::test]
async fn oversized_envelope_returns_invalid_argument_without_closing_socket() {
    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 2_000;
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        // The oversized request must never reach the socket; the first Invoke received is seq 3 ("two").
        let mut frame = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(frame.sequence, 3);
        let Some(Body::Invoke(inv)) = &frame.body else {
            panic!("expected Invoke");
        };
        assert_eq!(inv.request_id, "two");
        frame.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(
            b"still-healthy".to_vec(),
        ))));
        oci::write_frame(&mut server, &frame).await.unwrap();
        let _ = oci::read_frame(&mut server).await;
    });
    let guest = ExternalGuest::start(client, service.clone(), vec![], gate)
        .await
        .unwrap();
    let base_ctx = DummyContext::new(service).with_caller_id(peer);

    let oversized = RpcEnvelope {
        request_id: "oversized".into(),
        payload: Some(vec![0xaa; oci::MAX_FRAME_BYTES].into()),
        ..env.clone()
    };
    let err = guest
        .dispatch_with_verifier(
            oversized,
            &base_ctx.clone().with_request_id("oversized"),
            |_, _, _| Ok((claims.clone(), [11; 32])),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ActrError::InvalidArgument(_)), "{err:?}");
    assert!(!guest.is_closed());

    let normal = RpcEnvelope {
        request_id: "two".into(),
        ..env
    };
    let reply = guest
        .dispatch_with_verifier(normal, &base_ctx.with_request_id("two"), |_, _, _| {
            Ok((claims.clone(), [11; 32]))
        })
        .await
        .unwrap();
    assert_eq!(reply, b"still-healthy");
    assert!(!guest.is_closed());
    drop(guest);
    server_task.await.unwrap();
}

#[tokio::test]
async fn exceeding_max_host_requests_returns_unavailable_and_keeps_concurrent_inference_alive() {
    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 5_000;
    let (_, deps) = search_deps();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let server_task = tokio::spawn(async move {
        acknowledge_start_with_max_inflight(&mut server, &expected_service, 64).await;
        let frame1 = oci::read_frame(&mut server).await.unwrap();
        let frame2 = oci::read_frame(&mut server).await.unwrap();
        let session = frame1.session.clone();
        let (inv_a_seq, inv_a, inv_b_seq) = match (&frame1.body, &frame2.body) {
            (Some(Body::Invoke(a)), Some(Body::Invoke(_))) if a.request_id == "one" => {
                (frame1.sequence, a.clone(), frame2.sequence)
            }
            (Some(Body::Invoke(_)), Some(Body::Invoke(a))) if a.request_id == "one" => {
                (frame2.sequence, a.clone(), frame1.sequence)
            }
            _ => panic!("expected two Invoke frames for one and two"),
        };

        // Send MAX_HOST_REQUESTS + 1 concurrent HostRequests for invocation A
        // without waiting for replies.
        for seq in 1..=(oci::MAX_HOST_REQUESTS as u64 + 1) {
            oci::write_frame(
                &mut server,
                &Frame {
                    session: session.clone(),
                    sequence: seq,
                    body: Some(Body::HostRequest(HostRequest {
                        token: inv_a.token.clone(),
                        operation: HostOperation::Call as i32,
                        alias: "search".into(),
                        route: "actrium.websearch.v1.WebSearchService.Search".into(),
                        ..Default::default()
                    })),
                },
            )
            .await
            .unwrap();
        }

        // The 33rd (excess) HostRequest immediately receives Unavailable while
        // the IPC connection stays open.
        let excess_reply = oci::read_frame(&mut server).await.unwrap();
        assert_eq!(excess_reply.sequence, oci::MAX_HOST_REQUESTS as u64 + 1);
        let Some(Body::HostResult(op)) = excess_reply.body else {
            panic!("expected HostResult for excess request");
        };
        assert!(matches!(
            op.into_actr_result(),
            Err(ActrError::Unavailable(_))
        ));

        // Unrelated concurrent invocation B completes cleanly on the same Guest.
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: inv_b_seq,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"peer-b-ok".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();

        // Drain the 32 in-flight HostResults for invocation A and complete A.
        for _ in 0..oci::MAX_HOST_REQUESTS {
            let reply = oci::read_frame(&mut server).await.unwrap();
            let Some(Body::HostResult(op)) = reply.body else {
                panic!("expected HostResult");
            };
            assert_eq!(op.into_actr_result().unwrap(), b"slow-ok");
        }
        oci::write_frame(
            &mut server,
            &Frame {
                session,
                sequence: inv_a_seq,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"peer-a-ok".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();
        let _ = oci::read_frame(&mut server).await;
    });

    let guest = ExternalGuest::start_with_dependencies(
        client,
        service.clone(),
        vec!["actr.call".into(), "actr.receive".into()],
        gate,
        deps,
    )
    .await
    .unwrap();
    let calls = Arc::new(tokio::sync::Mutex::new(0usize));
    let ctx_a = ControlledCallContext {
        inner: DummyContext::new(service.clone())
            .with_request_id("one")
            .with_caller_id(peer.clone()),
        delay: Duration::from_millis(500),
        timeouts: Arc::default(),
        calls: calls.clone(),
    };
    let ctx_b = DummyContext::new(service)
        .with_request_id("two")
        .with_caller_id(peer);
    let env_b = RpcEnvelope {
        request_id: "two".into(),
        ..env.clone()
    };

    let (res_a, res_b) = tokio::join!(
        guest.dispatch_with_verifier(env, &ctx_a, |_, _, _| Ok((claims.clone(), [11; 32]))),
        guest.dispatch_with_verifier(env_b, &ctx_b, |_, _, _| Ok((claims.clone(), [12; 32]))),
    );
    assert_eq!(res_b.unwrap(), b"peer-b-ok");
    assert_eq!(res_a.unwrap(), b"peer-a-ok");
    assert_eq!(
        *calls.lock().await,
        oci::MAX_HOST_REQUESTS,
        "only MAX_HOST_REQUESTS concurrent HostRequests may execute"
    );
    assert!(!guest.is_closed());
    drop(guest);
    tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn abandoned_invocation_sequential_host_requests_past_32_keep_shared_guest_and_peer_alive() {
    let (service, peer, claims, mut env, gate) = fixture();
    env.timeout_ms = 5_000;
    let (_, deps) = search_deps();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let (both_started_tx, both_started_rx) = oneshot::channel();
    let (a_timed_out_tx, a_timed_out_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        acknowledge_start_with_max_inflight(&mut server, &expected_service, 64).await;
        let frame1 = oci::read_frame(&mut server).await.unwrap();
        let frame2 = oci::read_frame(&mut server).await.unwrap();
        let session = frame1.session.clone();
        let (inv_a_seq, inv_a, inv_b_seq) = match (&frame1.body, &frame2.body) {
            (Some(Body::Invoke(a)), Some(Body::Invoke(_))) if a.request_id == "one" => {
                (frame1.sequence, a.clone(), frame2.sequence)
            }
            (Some(Body::Invoke(_)), Some(Body::Invoke(a))) if a.request_id == "one" => {
                (frame2.sequence, a.clone(), frame1.sequence)
            }
            _ => panic!("expected two Invoke frames for one and two"),
        };
        both_started_tx.send(()).unwrap();
        a_timed_out_rx.await.unwrap();

        // After invocation A times out and becomes Abandoned, issue 35 sequential
        // HostRequests (> MAX_HOST_REQUESTS = 32); every call must return
        // PermissionDenied without closing the shared IPC connection.
        for seq in 1..=(oci::MAX_HOST_REQUESTS as u64 + 3) {
            oci::write_frame(
                &mut server,
                &Frame {
                    session: session.clone(),
                    sequence: seq,
                    body: Some(Body::HostRequest(HostRequest {
                        token: inv_a.token.clone(),
                        operation: HostOperation::Call as i32,
                        alias: "search".into(),
                        route: "actrium.websearch.v1.WebSearchService.Search".into(),
                        payload: b"late-retry".to_vec(),
                        ..Default::default()
                    })),
                },
            )
            .await
            .unwrap();
            let res = oci::read_frame(&mut server).await.unwrap();
            assert_eq!(res.sequence, seq);
            let Some(Body::HostResult(op)) = res.body else {
                panic!("expected HostResult for abandoned seq {seq}");
            };
            assert!(matches!(
                op.into_actr_result(),
                Err(ActrError::PermissionDenied(_))
            ));
        }

        // Complete abandoned A (discarded) and concurrent healthy invocation B.
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: inv_a_seq,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"late-a".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();
        oci::write_frame(
            &mut server,
            &Frame {
                session: session.clone(),
                sequence: inv_b_seq,
                body: Some(Body::InvokeResult(oci::OperationResult::from(Ok(
                    b"peer-b-survived".to_vec(),
                )))),
            },
        )
        .await
        .unwrap();

        // Follow-up invocation C must still succeed on the healthy shared Guest.
        let mut frame3 = oci::read_frame(&mut server).await.unwrap();
        frame3.body = Some(Body::InvokeResult(oci::OperationResult::from(Ok(
            b"peer-c-ok".to_vec(),
        ))));
        oci::write_frame(&mut server, &frame3).await.unwrap();
        let _ = oci::read_frame(&mut server).await;
    });

    let guest = ExternalGuest::start_with_dependencies(
        client,
        service.clone(),
        vec!["actr.call".into(), "actr.receive".into()],
        gate,
        deps,
    )
    .await
    .unwrap();
    let calls = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let ctx_a = RecordingCallContext {
        inner: DummyContext::new(service.clone())
            .with_request_id("one")
            .with_caller_id(peer.clone()),
        calls: calls.clone(),
    };
    let env_a = RpcEnvelope {
        timeout_ms: 150,
        ..env.clone()
    };
    let guest_a = guest.clone();
    let claims_a = claims.clone();
    let call_a = tokio::spawn(async move {
        guest_a
            .dispatch_with_verifier(env_a, &ctx_a, |_, _, _| Ok((claims_a.clone(), [11; 32])))
            .await
    });

    let ctx_b = DummyContext::new(service.clone())
        .with_request_id("two")
        .with_caller_id(peer.clone());
    let env_b = RpcEnvelope {
        request_id: "two".into(),
        ..env.clone()
    };
    let guest_b = guest.clone();
    let claims_b = claims.clone();
    let call_b = tokio::spawn(async move {
        guest_b
            .dispatch_with_verifier(env_b, &ctx_b, |_, _, _| Ok((claims_b.clone(), [12; 32])))
            .await
    });

    tokio::time::timeout(Duration::from_secs(2), both_started_rx)
        .await
        .unwrap()
        .unwrap();
    let err_a = tokio::time::timeout(Duration::from_secs(2), call_a)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(matches!(err_a, ActrError::DeliveryUncertain { .. }));
    a_timed_out_tx.send(()).unwrap();

    let res_b = tokio::time::timeout(Duration::from_secs(2), call_b)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(res_b, b"peer-b-survived");
    assert!(
        calls.lock().await.is_empty(),
        "abandoned HostRequests must never be forwarded to ctx.call_raw"
    );

    let ctx_c = DummyContext::new(service)
        .with_request_id("three")
        .with_caller_id(peer);
    let env_c = RpcEnvelope {
        request_id: "three".into(),
        ..env
    };
    let res_c = guest
        .dispatch_with_verifier(env_c, &ctx_c, |_, _, _| Ok((claims.clone(), [13; 32])))
        .await
        .unwrap();
    assert_eq!(res_c, b"peer-c-ok");
    assert!(!guest.is_closed());
    drop(guest);
    tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn host_request_with_sequence_zero_closes_socket() {
    let (service, peer, claims, env, gate) = fixture();
    let (_, deps) = search_deps();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        let frame = oci::read_frame(&mut server).await.unwrap();
        let Some(Body::Invoke(inv)) = frame.body else {
            panic!("expected Invoke");
        };
        oci::write_frame(
            &mut server,
            &Frame {
                session: frame.session,
                sequence: 0,
                body: Some(Body::HostRequest(HostRequest {
                    token: inv.token,
                    operation: HostOperation::Call as i32,
                    alias: "search".into(),
                    route: "actrium.websearch.v1.WebSearchService.Search".into(),
                    ..Default::default()
                })),
            },
        )
        .await
        .unwrap();
        let mut byte = [0; 1];
        assert_eq!(server.read(&mut byte).await.unwrap(), 0);
    });
    let guest = ExternalGuest::start_with_dependencies(
        client,
        service.clone(),
        vec!["actr.call".into(), "actr.receive".into()],
        gate,
        deps,
    )
    .await
    .unwrap();
    let ctx = RecordingCallContext {
        inner: DummyContext::new(service)
            .with_request_id("one")
            .with_caller_id(peer),
        calls: Arc::default(),
    };
    let err = guest
        .dispatch_with_verifier(env, &ctx, |_, _, _| Ok((claims.clone(), [11; 32])))
        .await
        .unwrap_err();
    assert!(matches!(err, ActrError::DeliveryUncertain { .. }));
    server_task.await.unwrap();
    wait_for_closed(&guest).await;
}

#[tokio::test]
async fn closed_future_resolves_immediately_on_gate_close() {
    let (service, _, _, _, gate) = fixture();
    let (client, mut server) = UnixStream::pair().unwrap();
    let expected_service = service.clone();
    let server_task = tokio::spawn(async move {
        acknowledge_start(&mut server, &expected_service).await;
        let mut byte = [0; 1];
        assert_eq!(server.read(&mut byte).await.unwrap(), 0);
    });
    let guest = ExternalGuest::start(client, service, vec![], gate.clone())
        .await
        .unwrap();
    let watcher = guest.clone();
    let closed_task = tokio::spawn(async move {
        watcher.closed().await;
    });
    gate.close().unwrap();
    tokio::time::timeout(Duration::from_secs(2), closed_task)
        .await
        .unwrap()
        .unwrap();
    assert!(guest.is_closed());
    tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .unwrap()
        .unwrap();
}
