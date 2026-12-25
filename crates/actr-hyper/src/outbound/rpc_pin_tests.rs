#[tokio::test]
async fn protected_call_requires_the_pinned_response_channel() {
    let (gate, _transport, _projection, _builds, sends) =
        gate_with_projection(SendProjection::Normal);
    let gate = Arc::new(gate);
    let authorizer = test_authorizer();
    gate.install_rpc_authorizer(authorizer.clone()).unwrap();
    let channel = Arc::new(crate::transport::secure_channel::test_context(1));
    let target = channel.peer_actr_id.clone();
    let call_gate = gate.clone();
    let call_target = target.clone();
    let call = tokio::spawn(async move {
        call_gate
            .send_request_with_type_until(
                &call_target,
                PayloadType::RpcReliable,
                RpcEnvelope {
                    request_id: "protected-response".into(),
                    ..Default::default()
                },
                RpcDeadline::from_duration(Duration::from_secs(5)),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while sends.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let response = RpcEnvelope {
        request_id: "protected-response".into(),
        payload: Some(Bytes::from_static(b"response")),
        direction: Some(Direction::Response as i32),
        ..Default::default()
    };
    let old_channel = Arc::new(crate::transport::secure_channel::test_context(2));
    assert_eq!(
        gate.pending_requests
            .complete_from_envelope_with_context(
                response.clone(),
                Some((&target, None)),
                Some(old_channel),
                String::new,
            )
            .await,
        CompleteOutcome::Orphan
    );
    assert_eq!(
        gate.pending_requests
            .complete_from_envelope_with_context(
                response,
                Some((&target, None)),
                Some(channel),
                String::new,
            )
            .await,
        CompleteOutcome::Completed
    );
    assert_eq!(
        call.await.unwrap().unwrap(),
        Bytes::from_static(b"response")
    );
    assert_eq!(authorizer.checks.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn pending_protected_call_rejects_retired_transport() {
    let (gate, transport, _projection, _builds, sends) =
        gate_with_projection(SendProjection::Normal);
    let gate = Arc::new(gate);
    let authorizer = test_authorizer();
    gate.install_rpc_authorizer(authorizer.clone()).unwrap();
    let target = crate::transport::secure_channel::test_context(1).peer_actr_id;
    let dest = Dest::peer(target.clone());
    let call_gate = gate.clone();
    let call = tokio::spawn(async move {
        call_gate
            .send_request_with_type_until(
                &target,
                PayloadType::RpcReliable,
                RpcEnvelope {
                    request_id: "retired-protected".into(),
                    ..Default::default()
                },
                RpcDeadline::from_duration(Duration::from_secs(5)),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while sends.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    transport.close_transport(&dest).await.unwrap();
    let result = tokio::time::timeout(Duration::from_secs(3), call)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(ActrError::PermissionDenied(_))));
    assert_eq!(gate.pending_requests.len(), 0);
    assert_eq!(authorizer.checks.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn pending_protected_call_does_not_requery_authorizer_during_long_wait() {
    let (gate, _transport, _projection, _builds, sends) =
        gate_with_projection(SendProjection::Normal);
    let gate = Arc::new(gate);
    let authorizer = test_authorizer();
    authorizer.ttl_ms.store(60_000, Ordering::SeqCst);
    gate.install_rpc_authorizer(authorizer.clone()).unwrap();
    let channel = Arc::new(crate::transport::secure_channel::test_context(1));
    let target = channel.peer_actr_id.clone();
    let call_gate = gate.clone();
    let call_target = target.clone();
    let call = tokio::spawn(async move {
        call_gate
            .send_request_with_type_until(
                &call_target,
                PayloadType::RpcReliable,
                RpcEnvelope {
                    request_id: "long-wait-protected".into(),
                    ..Default::default()
                },
                RpcDeadline::from_duration(Duration::from_secs(30)),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while sends.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tokio::task::yield_now().await;
    // Flip authorizer to reject any subsequent call; an in-flight RPC must not
    // re-query it during the wait or on response arrival.
    authorizer.state.store(1, Ordering::SeqCst);
    for _ in 0..6 {
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
    }
    assert_eq!(authorizer.checks.load(Ordering::SeqCst), 1);

    let response = RpcEnvelope {
        request_id: "long-wait-protected".into(),
        payload: Some(Bytes::from_static(b"late-response")),
        direction: Some(Direction::Response as i32),
        ..Default::default()
    };
    assert_eq!(
        gate.pending_requests
            .complete_from_envelope_with_context(
                response,
                Some((&target, None)),
                Some(channel),
                String::new,
            )
            .await,
        CompleteOutcome::Completed
    );
    assert_eq!(
        call.await.unwrap().unwrap(),
        Bytes::from_static(b"late-response")
    );
    assert_eq!(authorizer.checks.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn pending_protected_call_expires_locally_without_requerying_authorizer() {
    let (gate, _transport, _projection, _builds, sends) =
        gate_with_projection(SendProjection::Normal);
    let gate = Arc::new(gate);
    let authorizer = test_authorizer();
    authorizer.ttl_ms.store(200, Ordering::SeqCst);
    gate.install_rpc_authorizer(authorizer.clone()).unwrap();
    let target = crate::transport::secure_channel::test_context(1).peer_actr_id;
    let call_gate = gate.clone();
    let call = tokio::spawn(async move {
        call_gate
            .send_request_with_type_until(
                &target,
                PayloadType::RpcReliable,
                RpcEnvelope {
                    request_id: "local-expiry".into(),
                    ..Default::default()
                },
                RpcDeadline::from_duration(Duration::from_secs(5)),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while sends.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(ActrError::PermissionDenied(_))));
    assert_eq!(gate.pending_requests.len(), 0);
    assert_eq!(authorizer.checks.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn ordinary_peer_outbound_call_skips_rpc_authorization() {
    let (gate, _transport, _projection, _builds, sends) =
        gate_with_projection(SendProjection::Normal);
    let gate = Arc::new(gate);
    let authorizer = test_authorizer();
    authorizer.require_outbound.store(false, Ordering::SeqCst);
    // Reject if `authorize` were mistakenly invoked.
    authorizer.state.store(1, Ordering::SeqCst);
    gate.install_rpc_authorizer(authorizer.clone()).unwrap();
    let channel = Arc::new(crate::transport::secure_channel::test_context(1));
    let target = channel.peer_actr_id.clone();

    let call_gate = gate.clone();
    let call_target = target.clone();
    let call = tokio::spawn(async move {
        call_gate
            .send_request_with_type_until(
                &call_target,
                PayloadType::RpcReliable,
                RpcEnvelope {
                    request_id: "ordinary-outbound".into(),
                    ..Default::default()
                },
                RpcDeadline::from_duration(Duration::from_secs(5)),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while sends.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let response = RpcEnvelope {
        request_id: "ordinary-outbound".into(),
        payload: Some(Bytes::from_static(b"ordinary-response")),
        direction: Some(Direction::Response as i32),
        ..Default::default()
    };
    assert_eq!(
        gate.pending_requests
            .complete_from_envelope_with_context(
                response,
                Some((&target, None)),
                Some(channel.clone()),
                String::new,
            )
            .await,
        CompleteOutcome::Completed
    );
    assert_eq!(
        call.await.unwrap().unwrap(),
        Bytes::from_static(b"ordinary-response")
    );
    assert_eq!(authorizer.checks.load(Ordering::SeqCst), 0);

    // An explicitly verified session channel to an ordinary peer also skips
    // online Verifier authorization while still pinning the channel.
    let call_gate = gate.clone();
    let call_target = target.clone();
    let expected_channel = channel.clone();
    let call = tokio::spawn(async move {
        call_gate
            .send_request_on_verified_channel(
                &call_target,
                RpcEnvelope {
                    request_id: "ordinary-pinned".into(),
                    metadata: vec![actr_protocol::MetadataEntry {
                        key: crate::actrium::metadata::CHANNEL_ID.into(),
                        value: expected_channel.channel_id.clone(),
                    }],
                    ..Default::default()
                },
                RpcDeadline::from_duration(Duration::from_secs(5)),
                expected_channel,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while sends.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let response = RpcEnvelope {
        request_id: "ordinary-pinned".into(),
        payload: Some(Bytes::from_static(b"pinned-response")),
        direction: Some(Direction::Response as i32),
        ..Default::default()
    };
    assert_eq!(
        gate.pending_requests
            .complete_from_envelope_with_context(
                response,
                Some((&target, None)),
                Some(channel),
                String::new,
            )
            .await,
        CompleteOutcome::Completed
    );
    assert_eq!(
        call.await.unwrap().unwrap(),
        Bytes::from_static(b"pinned-response")
    );
    assert_eq!(authorizer.checks.load(Ordering::SeqCst), 0);
}
