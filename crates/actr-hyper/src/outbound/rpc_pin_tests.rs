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
    assert!(authorizer.checks.load(Ordering::SeqCst) >= 2);
}

#[tokio::test]
async fn pending_protected_call_rejects_revocation_and_changed_authority() {
    for changed_state in [1, 2] {
        let (gate, _transport, _projection, _builds, sends) =
            gate_with_projection(SendProjection::Normal);
        let gate = Arc::new(gate);
        let authorizer = test_authorizer();
        gate.install_rpc_authorizer(authorizer.clone()).unwrap();
        let target = crate::transport::secure_channel::test_context(1).peer_actr_id;
        let call_gate = gate.clone();
        let call = tokio::spawn(async move {
            call_gate
                .send_request_with_type_until(
                    &target,
                    PayloadType::RpcReliable,
                    RpcEnvelope {
                        request_id: format!("protected-{changed_state}"),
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
        authorizer.state.store(changed_state, Ordering::SeqCst);
        let result = tokio::time::timeout(Duration::from_secs(3), call)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, Err(ActrError::PermissionDenied(_))));
        assert_eq!(gate.pending_requests.len(), 0);
        assert!(authorizer.checks.load(Ordering::SeqCst) >= 2);
    }
}

#[tokio::test]
async fn pending_protected_call_rejects_retired_transport() {
    let (gate, transport, _projection, _builds, sends) =
        gate_with_projection(SendProjection::Normal);
    let gate = Arc::new(gate);
    gate.install_rpc_authorizer(test_authorizer()).unwrap();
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
}

#[tokio::test]
async fn pending_call_expires_if_authorization_refresh_hangs() {
    let (gate, _transport, _projection, _builds, sends) =
        gate_with_projection(SendProjection::Normal);
    let gate = Arc::new(gate);
    let authorizer = test_authorizer();
    authorizer.ttl_ms.store(400, Ordering::SeqCst);
    gate.install_rpc_authorizer(authorizer.clone()).unwrap();
    let target = crate::transport::secure_channel::test_context(1).peer_actr_id;
    let call_gate = gate.clone();
    let call = tokio::spawn(async move {
        call_gate
            .send_request_with_type_until(
                &target,
                PayloadType::RpcReliable,
                RpcEnvelope {
                    request_id: "refresh-hangs".into(),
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
    authorizer.state.store(3, Ordering::SeqCst);
    let result = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(ActrError::PermissionDenied(_))));
    assert_eq!(gate.pending_requests.len(), 0);
}
