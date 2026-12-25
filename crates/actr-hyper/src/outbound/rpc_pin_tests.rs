fn session_envelope(request_id: &str, channel: &VerifiedPeerContext) -> RpcEnvelope {
    RpcEnvelope {
        request_id: request_id.into(),
        metadata: vec![actr_protocol::MetadataEntry {
            key: crate::actrium::metadata::CHANNEL_ID.into(),
            value: channel.channel_id.clone(),
        }],
        ..Default::default()
    }
}

fn short_expiry_epoch_secs() -> u64 {
    let now_ms = PeerGate::now_ms().unwrap();
    let remaining_in_sec = 1_000 - (now_ms % 1_000);
    (now_ms / 1_000) + if remaining_in_sec < 600 { 2 } else { 1 }
}

#[tokio::test]
async fn pinned_session_call_requires_the_pinned_response_channel() {
    let (gate, _transport, _projection, _builds, sends) =
        gate_with_projection(SendProjection::Normal);
    let gate = Arc::new(gate);
    let channel = Arc::new(crate::transport::secure_channel::test_context(1));
    let target = channel.peer_actr_id.clone();
    let call_gate = gate.clone();
    let call_target = target.clone();
    let call_channel = channel.clone();
    let call = tokio::spawn(async move {
        call_gate
            .send_request_on_verified_channel(
                &call_target,
                session_envelope("pinned-session-response", &call_channel),
                RpcDeadline::from_duration(Duration::from_secs(5)),
                call_channel,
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
        request_id: "pinned-session-response".into(),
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
}

#[tokio::test]
async fn pending_session_call_rejects_retired_transport() {
    let (gate, transport, _projection, _builds, sends) =
        gate_with_projection(SendProjection::Normal);
    let gate = Arc::new(gate);
    let channel = Arc::new(crate::transport::secure_channel::test_context(1));
    let target = channel.peer_actr_id.clone();
    let dest = Dest::peer(target.clone());
    let call_gate = gate.clone();
    let call_channel = channel.clone();
    let call = tokio::spawn(async move {
        call_gate
            .send_request_on_verified_channel(
                &target,
                session_envelope("retired-session", &call_channel),
                RpcDeadline::from_duration(Duration::from_secs(5)),
                call_channel,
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

fn gate_with_rotating_cell(
    initial: VerifiedPeerContext,
) -> (
    Arc<PeerGate>,
    crate::transport::SecureCell,
    Arc<AtomicUsize>,
) {
    let cell = crate::transport::SecureCell::new_verified(initial);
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
    (gate, cell, sends)
}

#[tokio::test]
async fn pending_session_call_expires_locally_when_peer_credential_expires() {
    let mut channel = crate::transport::secure_channel::test_context(1);
    channel.transport_kind = "webrtc".into();
    channel.channel_id = "rtc:short-lived".into();
    channel.peer_credential_expires_at_epoch_secs = short_expiry_epoch_secs();
    let (gate, _cell, sends) = gate_with_rotating_cell(channel.clone());

    let channel = Arc::new(channel);
    let target = channel.peer_actr_id.clone();
    let call_gate = gate.clone();
    let call_channel = channel.clone();
    let call = tokio::spawn(async move {
        call_gate
            .send_request_on_verified_channel(
                &target,
                session_envelope("local-credential-expiry", &call_channel),
                RpcDeadline::from_duration(Duration::from_secs(5)),
                call_channel,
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
    let result = tokio::time::timeout(Duration::from_secs(3), call)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(ActrError::PermissionDenied(_))));
    assert_eq!(gate.pending_requests.len(), 0);
}

#[tokio::test]
async fn pending_session_call_survives_in_channel_rotation_but_rejects_path_change() {
    let initial_expiry_secs = short_expiry_epoch_secs();
    let mut initial = crate::transport::secure_channel::test_context(1);
    initial.transport_kind = "webrtc".into();
    initial.channel_id = "rtc:gen-1".into();
    initial.peer_credential_expires_at_epoch_secs = initial_expiry_secs;
    let (gate, cell, sends) = gate_with_rotating_cell(initial.clone());

    let initial_arc = Arc::new(initial.clone());
    let target = initial.peer_actr_id.clone();
    let call_gate = gate.clone();
    let call_target = target.clone();
    let call_channel = initial_arc.clone();
    let call = tokio::spawn(async move {
        call_gate
            .send_request_on_verified_channel(
                &call_target,
                session_envelope("session-in-channel-rotation", &call_channel),
                RpcDeadline::from_duration(Duration::from_secs(5)),
                call_channel,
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
    rotated.peer_credential_expires_at_epoch_secs = initial_expiry_secs + 300;
    assert!(cell.publish_in_channel_rotation(rotated.clone()));

    let original_expiry_ms = initial_expiry_secs.saturating_mul(1_000);
    let wait_past_original = original_expiry_ms
        .saturating_sub(PeerGate::now_ms().unwrap())
        .saturating_add(200);
    tokio::time::sleep(Duration::from_millis(wait_past_original)).await;
    assert!(
        !call.is_finished(),
        "session call must stay alive across in-channel rotation past original credential expiry"
    );

    let response = RpcEnvelope {
        request_id: "session-in-channel-rotation".into(),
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
    let rotated_arc = Arc::new(rotated);
    assert_eq!(
        gate.pending_requests
            .complete_from_envelope_with_context(
                response,
                Some((&target, None)),
                Some(rotated_arc.clone()),
                String::new,
            )
            .await,
        CompleteOutcome::Completed
    );
    assert_eq!(
        call.await.unwrap().unwrap(),
        Bytes::from_static(b"ok-after-rotation")
    );

    // A second in-flight session call must still abort if the ICE path rotates.
    let call_gate = gate.clone();
    let call_target = target.clone();
    let second_channel = rotated_arc.clone();
    let second_call = tokio::spawn(async move {
        call_gate
            .send_request_on_verified_channel(
                &call_target,
                session_envelope("session-path-rotated", &second_channel),
                RpcDeadline::from_duration(Duration::from_secs(5)),
                second_channel,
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
    let err = tokio::time::timeout(Duration::from_secs(3), second_call)
        .await
        .unwrap()
        .unwrap()
        .expect_err("ICE path rotation must still invalidate pinned in-flight session RPCs");
    assert!(matches!(err, ActrError::PermissionDenied(_)));
}
