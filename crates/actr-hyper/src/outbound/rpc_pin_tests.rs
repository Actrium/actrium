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

#[derive(Debug)]
struct RotatingSecureCellWire {
    cell: crate::transport::SecureCell,
    sends: Arc<AtomicUsize>,
}

#[derive(Debug)]
struct RotatingSecureCellLane {
    cell: crate::transport::SecureCell,
    sends: Arc<AtomicUsize>,
}

#[async_trait]
impl DataLane for RotatingSecureCellLane {
    async fn send_pinned_with_progress(
        &self,
        data: Bytes,
        channel: &VerifiedPeerContext,
        not_after_ms: u64,
    ) -> crate::transport::SendAttemptResult {
        let pin = RpcPin {
            channel: Arc::new(channel.clone()),
            not_after_ms,
        };
        if let Err(error) = pin.check(self.cell.verified_peer()) {
            return crate::transport::SendAttemptResult::failed_pre_send(error);
        }
        self.send_with_progress(data).await
    }

    async fn send(&self, _data: Bytes) -> NetworkResult<()> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn lane_type(&self) -> &'static str {
        "rotating-webrtc"
    }
}

#[async_trait]
impl WireHandle for RotatingSecureCellWire {
    fn secure_channel_state(&self) -> crate::transport::SecureChannelState {
        self.cell.state()
    }

    fn verified_peer_context(&self) -> Option<Arc<VerifiedPeerContext>> {
        self.cell.verified_peer()
    }

    fn connection_type(&self) -> ConnType {
        ConnType::WebRTC
    }

    fn priority(&self) -> u8 {
        1
    }

    async fn connect(&self) -> NetworkResult<()> {
        Ok(())
    }

    fn is_connected(&self) -> bool {
        true
    }

    async fn close(&self) -> NetworkResult<()> {
        Ok(())
    }

    async fn get_lane(&self, _payload_type: PayloadType) -> NetworkResult<Arc<dyn DataLane>> {
        Ok(Arc::new(RotatingSecureCellLane {
            cell: self.cell.clone(),
            sends: self.sends.clone(),
        }))
    }

    async fn get_pinned_lane(
        &self,
        payload_type: PayloadType,
        channel: &VerifiedPeerContext,
    ) -> NetworkResult<Arc<dyn DataLane>> {
        if !self.cell.accepts_pinned_channel(channel) {
            return Err(NetworkError::PermissionError(
                "pinned channel is not current".into(),
            ));
        }
        self.get_lane(payload_type).await
    }
}

struct RotatingSecureCellWireBuilder {
    wire: Arc<RotatingSecureCellWire>,
}

#[async_trait]
impl WireBuilder for RotatingSecureCellWireBuilder {
    async fn create_connections(&self, _dest: &Dest) -> NetworkResult<Vec<Arc<dyn WireHandle>>> {
        Ok(vec![self.wire.clone()])
    }
}

#[tokio::test]
async fn pending_protected_call_survives_in_channel_rotation_but_rejects_path_change() {
    let mut initial = crate::transport::secure_channel::test_context(1);
    initial.transport_kind = "webrtc".into();
    initial.channel_id = "rtc:gen-1".into();
    let cell = crate::transport::SecureCell::new_verified(initial.clone());
    let sends = Arc::new(AtomicUsize::new(0));
    let wire = Arc::new(RotatingSecureCellWire {
        cell: cell.clone(),
        sends: sends.clone(),
    });
    let transport = Arc::new(PeerTransport::new(
        test_actr_id(1),
        Arc::new(RotatingSecureCellWireBuilder { wire }),
    ));
    let pending_requests: PendingRequestsMap = Arc::new(RpcCorrelation::new());
    let (_projection_tx, projection_rx) = watch::channel(SendProjection::Normal);
    let gate = Arc::new(PeerGate::with_rtc_manager(
        transport,
        PeerGate::empty_manager_for_test(),
        pending_requests,
        Some(projection_rx),
    ));
    let authorizer = test_authorizer();
    authorizer.ttl_ms.store(300, Ordering::SeqCst);
    gate.install_rpc_authorizer(authorizer.clone()).unwrap();

    let target = initial.peer_actr_id.clone();
    let call_gate = gate.clone();
    let call_target = target.clone();
    let call = tokio::spawn(async move {
        call_gate
            .send_request_with_type_until(
                &call_target,
                PayloadType::RpcReliable,
                RpcEnvelope {
                    request_id: "protected-in-channel-rotation".into(),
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

    let mut rotated = initial.clone();
    rotated.channel_generation = 2;
    rotated.channel_id = "rtc:gen-2".into();
    rotated.handshake_hash = vec![31; 32];
    rotated.transcript_digest = vec![32; 32];
    rotated.peer_credential_expires_at_epoch_secs += 300;
    assert!(cell.publish_in_channel_rotation(rotated.clone()));

    let checks_at_rotation = authorizer.checks.load(Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(2), async {
        while authorizer.checks.load(Ordering::SeqCst) < checks_at_rotation + 2 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("protected call re-authorizes across in-channel rotation");
    assert!(!call.is_finished(), "call must stay alive across rotation");

    let response = RpcEnvelope {
        request_id: "protected-in-channel-rotation".into(),
        payload: Some(Bytes::from_static(b"ok-after-rotation")),
        direction: Some(Direction::Response as i32),
        ..Default::default()
    };
    let unrelated = Arc::new(crate::transport::secure_channel::test_context(3));
    assert_eq!(
        gate.pending_requests
            .complete_from_envelope_with_context(
                response.clone(),
                Some((&target, None)),
                Some(unrelated),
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
                Some(Arc::new(rotated.clone())),
                String::new,
            )
            .await,
        CompleteOutcome::Completed
    );
    assert_eq!(
        call.await.unwrap().unwrap(),
        Bytes::from_static(b"ok-after-rotation")
    );

    // A second in-flight call must still abort immediately if the ICE path rotates.
    let call_gate = gate.clone();
    let call_target = target.clone();
    let second_call = tokio::spawn(async move {
        call_gate
            .send_request_with_type_until(
                &call_target,
                PayloadType::RpcReliable,
                RpcEnvelope {
                    request_id: "protected-path-rotated".into(),
                    ..Default::default()
                },
                RpcDeadline::from_duration(Duration::from_secs(5)),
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
    cell.rotate_path(1, 2);
    let err = tokio::time::timeout(Duration::from_secs(2), second_call)
        .await
        .unwrap()
        .unwrap()
        .expect_err("ICE path rotation must still invalidate pinned in-flight RPCs");
    assert!(matches!(err, ActrError::PermissionDenied(_)));
}
