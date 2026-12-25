use super::*;
use async_trait::async_trait;
use webrtc::data_channel::{DataChannelEvent, RTCDataChannelMessage, RTCDataChannelState};

struct PathRotationTestChannel {
    events: tokio::sync::Mutex<mpsc::Receiver<DataChannelEvent>>,
    polls: mpsc::UnboundedSender<()>,
}

#[async_trait]
impl LaneDataChannel for PathRotationTestChannel {
    async fn label(&self) -> Result<String, RtcError> {
        Ok("RPC_RELIABLE".into())
    }
    async fn negotiated(&self) -> Result<bool, RtcError> {
        Ok(false)
    }
    async fn ready_state(&self) -> Result<RTCDataChannelState, RtcError> {
        Ok(RTCDataChannelState::Open)
    }
    async fn send(&self, _: bytes::BytesMut) -> Result<(), RtcError> {
        Ok(())
    }
    async fn send_text(&self, _: &str) -> Result<(), RtcError> {
        Ok(())
    }
    async fn poll(&self) -> Option<DataChannelEvent> {
        let _ = self.polls.send(());
        self.events.lock().await.recv().await
    }
    async fn close(&self) -> Result<(), RtcError> {
        Ok(())
    }
}

fn fragment(id: u32, index: u16, count: u16, body: &[u8]) -> DataChannelEvent {
    let mut frame = Vec::new();
    crate::transport::encode_fragment_header(&mut frame, id, index, count);
    frame.extend_from_slice(body);
    DataChannelEvent::OnMessage(RTCDataChannelMessage {
        is_string: false,
        data: bytes::BytesMut::from(&frame[..]),
    })
}

#[tokio::test]
async fn multi_fragment_message_across_rotate_path_keeps_first_fragment_binding() {
    let (events_tx, events_rx) = mpsc::channel(4);
    let (polls_tx, mut polls_rx) = mpsc::unbounded_channel();
    let channel = Arc::new(PathRotationTestChannel {
        events: tokio::sync::Mutex::new(events_rx),
        polls: polls_tx,
    });
    let gate = Arc::new(InboundGenerationGate::with_generation(1));
    let secure = gate.security(1);
    let initial_binding = secure.verified_peer().unwrap().transport_binding.clone();
    let received = Arc::new(Mutex::new(Vec::new()));
    let sink = received.clone();
    let inbound = Arc::new(InboundRouter::new(Arc::new(move |message, _lease| {
        sink.lock().unwrap().push(message);
    })));
    let (lane_tx, _lane_rx) = mpsc::channel(4);
    let pump = tokio::spawn(lane_pump(
        1,
        LaneKind::RpcReliable,
        channel,
        LanePlumbing {
            peer_id: ActrId {
                realm: "test@example.com".into(),
                serial_number: 2,
            },
            lane_tx,
            inbound,
            inbound_generation: gate,
            reassembly_limits: crate::transport::ReassemblyLimits::default(),
        },
        CancellationToken::new(),
        None,
    ));

    let wait = std::time::Duration::from_secs(5);
    tokio::time::timeout(wait, polls_rx.recv()).await.unwrap();
    events_tx.send(fragment(42, 0, 2, b"hello-")).await.unwrap();
    tokio::time::timeout(wait, polls_rx.recv()).await.unwrap();

    secure.rotate_path(1, 2);
    let rotated_binding = secure.verified_peer().unwrap().transport_binding.clone();
    assert_ne!(initial_binding, rotated_binding);

    events_tx.send(fragment(42, 1, 2, b"world")).await.unwrap();
    tokio::time::timeout(wait, polls_rx.recv()).await.unwrap();
    events_tx.send(DataChannelEvent::OnClose).await.unwrap();
    tokio::time::timeout(wait, pump).await.unwrap().unwrap();

    let received = received.lock().unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].payload.as_ref(), b"hello-world");
    assert_eq!(
        received[0].peer_context.as_ref().unwrap().transport_binding,
        initial_binding
    );
}

#[test]
fn select_reassembled_context_distinguishes_requests_responses_and_path_changes() {
    use actr_protocol::prost::Message as _;

    let mut first = crate::transport::secure_channel::test_context(1);
    first.channel_id = "rtc:gen-1".into();
    first.peer_credential_expires_at_epoch_secs = 4_000_000_000;
    let cell = SecureCell::new_verified(first.clone());
    let first_arc = cell.verified_peer().unwrap();

    let mut second = first.clone();
    second.channel_generation = 2;
    second.channel_id = "rtc:gen-2".into();
    second.peer_credential_expires_at_epoch_secs = 4_000_000_300;
    assert!(cell.publish_in_channel_rotation(second));
    let second_arc = cell.verified_peer().unwrap();

    let req_bytes = bytes::Bytes::from(
        actr_protocol::RpcEnvelope {
            request_id: "req-1".into(),
            route_key: "echo".into(),
            direction: Some(actr_protocol::Direction::Request as i32),
            ..Default::default()
        }
        .encode_to_vec(),
    );
    let resp_bytes = bytes::Bytes::from(
        actr_protocol::RpcEnvelope {
            request_id: "req-1".into(),
            route_key: "echo".into(),
            direction: Some(actr_protocol::Direction::Response as i32),
            ..Default::default()
        }
        .encode_to_vec(),
    );

    // Signed requests keep their first-fragment binding (`rtc:gen-1`).
    assert_eq!(
        select_reassembled_context(
            LaneKind::RpcReliable,
            &req_bytes,
            first_arc.clone(),
            second_arc.clone(),
        )
        .channel_id,
        "rtc:gen-1"
    );
    // Responses across an uninterrupted in-channel rotation carry forward the
    // verified successor (`rtc:gen-2`) so correlation matches refreshed pins.
    assert_eq!(
        select_reassembled_context(
            LaneKind::RpcReliable,
            &resp_bytes,
            first_arc.clone(),
            second_arc,
        )
        .channel_id,
        "rtc:gen-2"
    );

    // Path rotation clears lineage and changes `transport_binding`: responses
    // must NOT carry forward the path-rotated context.
    cell.rotate_path(1, 2);
    let path_rotated = cell.verified_peer().unwrap();
    assert_eq!(
        select_reassembled_context(LaneKind::RpcReliable, &resp_bytes, first_arc, path_rotated)
            .channel_id,
        "rtc:gen-1"
    );
}

mod rotation_interop_and_retry_tests {
    use super::*;
    use crate::transport::NetworkResult;
    use crate::wire::webrtc::rtc::peer::authentication::{
        ActrChannelCredentials, DynamicActrCredentialsProvider, RTC_REAUTH_REQUEST_RECORD,
        RtcAuthentication,
    };
    use crate::wire::webrtc::rtc::peer::effects::SessionOps;
    use actr_relay_security::{
        ActrChannelCertificate, ActrChannelClaims, ActrChannelIdentity, ActrChannelSession,
        ActrIdentityKey, IdentityKey, IssuerKey, RTC_AUTH_FRAME_PREFIX, signing_key_id,
    };
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use tokio::time::Duration;
    use webrtc::data_channel::RTCDataChannelInit;
    use webrtc::media_stream::track_local::TrackLocal;
    use webrtc::peer_connection::{RTCConfiguration, RTCIceCandidateInit, RTCSessionDescription};

    const FP_A: &str = "11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11:11";
    const FP_B: &str = "22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22:22";

    struct FixedDtlsOps {
        local_fp: String,
        remote_fp: String,
    }

    #[async_trait]
    impl SessionOps for FixedDtlsOps {
        async fn create_offer(&self) -> Result<RTCSessionDescription, RtcError> {
            Ok(RTCSessionDescription::default())
        }
        async fn create_answer(&self) -> Result<RTCSessionDescription, RtcError> {
            Ok(RTCSessionDescription::default())
        }
        async fn set_local_description(&self, _: RTCSessionDescription) -> Result<(), RtcError> {
            Ok(())
        }
        async fn set_remote_description(&self, _: RTCSessionDescription) -> Result<(), RtcError> {
            Ok(())
        }
        async fn dtls_fingerprints(&self) -> Result<(String, String), RtcError> {
            Ok((self.local_fp.clone(), self.remote_fp.clone()))
        }
        async fn add_ice_candidate(&self, _: RTCIceCandidateInit) -> Result<(), RtcError> {
            Ok(())
        }
        async fn restart_ice(&self) -> Result<(), RtcError> {
            Ok(())
        }
        async fn set_configuration(&self, _: RTCConfiguration) -> Result<(), RtcError> {
            Ok(())
        }
        async fn create_data_channel(
            &self,
            _: &str,
            _: RTCDataChannelInit,
        ) -> Result<Arc<dyn LaneDataChannel>, RtcError> {
            Err(RtcError::Other("unused".into()))
        }
        async fn add_track(
            &self,
            _: Arc<dyn TrackLocal>,
        ) -> Result<Arc<dyn crate::wire::webrtc::rtc::peer::adapter::ActrRtpSender>, RtcError>
        {
            Err(RtcError::Other("unused".into()))
        }
        async fn remove_track(
            &self,
            _: &Arc<dyn crate::wire::webrtc::rtc::peer::adapter::ActrRtpSender>,
        ) -> Result<(), RtcError> {
            Ok(())
        }
        async fn get_senders(
            &self,
        ) -> Vec<Arc<dyn crate::wire::webrtc::rtc::peer::adapter::ActrRtpSender>> {
            Vec::new()
        }
        async fn get_stats(&self) -> webrtc::peer_connection::RTCStatsReport {
            Default::default()
        }
        async fn close(&self) -> Result<(), RtcError> {
            Ok(())
        }
    }

    struct DuplexChannel {
        inbound: tokio::sync::Mutex<mpsc::UnboundedReceiver<DataChannelEvent>>,
        outbound: mpsc::UnboundedSender<bytes::BytesMut>,
        closed: AtomicBool,
    }

    #[async_trait]
    impl LaneDataChannel for DuplexChannel {
        async fn label(&self) -> Result<String, RtcError> {
            Ok("RPC_RELIABLE".into())
        }
        async fn negotiated(&self) -> Result<bool, RtcError> {
            Ok(false)
        }
        async fn ready_state(&self) -> Result<RTCDataChannelState, RtcError> {
            if self.closed.load(Ordering::Acquire) {
                Ok(RTCDataChannelState::Closed)
            } else {
                Ok(RTCDataChannelState::Open)
            }
        }
        async fn send(&self, data: bytes::BytesMut) -> Result<(), RtcError> {
            let _ = self.outbound.send(data);
            Ok(())
        }
        async fn send_text(&self, _: &str) -> Result<(), RtcError> {
            Ok(())
        }
        async fn poll(&self) -> Option<DataChannelEvent> {
            self.inbound.lock().await.recv().await
        }
        async fn close(&self) -> Result<(), RtcError> {
            self.closed.store(true, Ordering::Release);
            Ok(())
        }
    }

    struct RotatingTestProvider {
        id: ActrId,
        actr_secret: [u8; 32],
        runtime_instance_id: String,
        issuer_signing: ed25519_dalek::SigningKey,
        ttl_secs: u64,
        mint_seq: AtomicU64,
        slow_next_issuer_delay: tokio::sync::Mutex<Option<Duration>>,
        issuer_calls: AtomicUsize,
    }

    impl RotatingTestProvider {
        fn new(id: ActrId, seed: u8, ttl_secs: u64) -> Arc<Self> {
            Arc::new(Self {
                id,
                actr_secret: [seed; 32],
                runtime_instance_id: format!("instance-{seed}"),
                issuer_signing: ed25519_dalek::SigningKey::from_bytes(&[99; 32]),
                ttl_secs,
                mint_seq: AtomicU64::new(0),
                slow_next_issuer_delay: tokio::sync::Mutex::new(None),
                issuer_calls: AtomicUsize::new(0),
            })
        }

        fn mint(&self) -> Arc<ActrChannelIdentity> {
            let now = crate::wire::relay::now_secs();
            let seq = self.mint_seq.fetch_add(1, Ordering::AcqRel);
            let expires_at = now + self.ttl_secs + seq * 300;
            let noise = IdentityKey::generate().expect("noise key");
            let actr = ActrIdentityKey::from_bytes(self.actr_secret);
            let claims = ActrChannelClaims {
                realm: self.id.realm.clone(),
                actr_id: self.id.to_string_repr(),
                actr_type: "test/Peer@1.0.0".into(),
                member: "member".into(),
                client_key: "client".into(),
                role: "editor".into(),
                actr_public_key: actr.public,
                noise_public_key: noise.public,
                actr_credential_digest: [1; 32],
                policy_digest: [2; 32],
                actr_state_digest: [3; 32],
                issuer: self.id.realm.clone(),
                provider: "test".into(),
                audience: actr_relay_security::ACTR_CHANNEL_AUDIENCE.into(),
                expires_at,
                runtime_instance_id: self.runtime_instance_id.clone(),
            };
            let cert =
                ActrChannelCertificate::issue(&claims, 1, &self.issuer_signing).expect("cert");
            let issuer = IssuerKey {
                key_id: 1,
                public_key: self.issuer_signing.verifying_key().to_bytes(),
                expires_at: expires_at + 3600,
            };
            Arc::new(
                ActrChannelIdentity::certify(
                    noise,
                    actr,
                    cert,
                    issuer,
                    &self.id.realm,
                    &claims.actr_id,
                    now,
                )
                .expect("certified"),
            )
        }

        fn issuer_key(&self) -> IssuerKey {
            let now = crate::wire::relay::now_secs();
            IssuerKey {
                key_id: 1,
                public_key: self.issuer_signing.verifying_key().to_bytes(),
                expires_at: now + 7200,
            }
        }
    }

    #[async_trait]
    impl DynamicActrCredentialsProvider for RotatingTestProvider {
        async fn identity(&self) -> NetworkResult<Arc<ActrChannelIdentity>> {
            Ok(self.mint())
        }

        async fn issuer(&self, id: u32) -> NetworkResult<IssuerKey> {
            assert_eq!(id, 1);
            self.issuer_calls.fetch_add(1, Ordering::AcqRel);
            let delay = self.slow_next_issuer_delay.lock().await.take();
            if let Some(delay) = delay {
                tokio::time::sleep(delay).await;
            }
            Ok(self.issuer_key())
        }
    }

    /// Simulates an `actr-web` browser peer (`sw-host::authenticate_rtc` +
    /// `webrtc-coordinator.ts`): authenticates once at open, sets
    /// `actrChannelExpiry`, and thereafter treats every DataChannel message as
    /// a fragment-framed payload (dropping `total_frags == 0` control frames
    /// without responding to re-authentication). Verifies the native peer
    /// falls back to proactive lane close well ahead of certificate hard expiry
    /// rather than retrying until hard expiry.
    #[tokio::test(start_paused = true)]
    async fn unupgraded_browser_peer_triggers_proactive_close_well_before_hard_expiry() {
        let browser_id = ActrId {
            realm: "test@example.com".into(),
            serial_number: 1,
        };
        let native_id = ActrId {
            realm: "test@example.com".into(),
            serial_number: 2,
        };
        let browser_provider = RotatingTestProvider::new(browser_id.clone(), 11, 300);
        let native_provider = RotatingTestProvider::new(native_id.clone(), 22, 300);

        let (to_native_tx, to_native_rx) = mpsc::unbounded_channel();
        let (from_native_tx, mut from_native_rx) = mpsc::unbounded_channel();
        let native_channel = Arc::new(DuplexChannel {
            inbound: tokio::sync::Mutex::new(to_native_rx),
            outbound: from_native_tx,
            closed: AtomicBool::new(false),
        });

        let gate = Arc::new(InboundGenerationGate::new());
        gate.register_security(1);
        gate.set(Some(1));
        let secure = gate.security(1);
        let native_received = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = native_received.clone();
        let inbound = Arc::new(InboundRouter::new(Arc::new(move |msg, _| {
            sink.lock().unwrap().push(msg.payload);
        })));
        let (lane_tx, mut lane_rx) = mpsc::channel(8);
        let native_ops: Arc<dyn SessionOps> = Arc::new(FixedDtlsOps {
            local_fp: FP_B.into(),
            remote_fp: FP_A.into(),
        });
        let auth = RtcAuthentication::new(
            ActrChannelCredentials::Dynamic(native_provider.clone()),
            native_ops,
            browser_id.clone(),
            1,
        )
        .with_generation_gate(gate.clone());

        let pump = tokio::spawn(lane_pump(
            1,
            LaneKind::RpcReliable,
            native_channel.clone(),
            LanePlumbing {
                peer_id: browser_id.clone(),
                lane_tx,
                inbound,
                inbound_generation: gate,
                reassembly_limits: crate::transport::ReassemblyLimits::default(),
            },
            CancellationToken::new(),
            Some(auth),
        ));

        // 1. Browser runs one-shot `authenticate_rtc` on open.
        to_native_tx.send(DataChannelEvent::OnOpen).unwrap();
        let browser_identity = browser_provider.mint();
        let mut browser_exchange = ActrChannelSession::new_rtc(
            &browser_identity,
            &native_id.to_string_repr(),
            FP_A,
            FP_B,
            crate::wire::relay::now_secs(),
        )
        .unwrap();
        if let Some(first) = browser_exchange.start().unwrap() {
            let mut frame = bytes::BytesMut::from(RTC_AUTH_FRAME_PREFIX);
            frame.extend_from_slice(&first);
            let _ = to_native_tx.send(DataChannelEvent::OnMessage(RTCDataChannelMessage {
                is_string: false,
                data: frame,
            }));
        }
        while !browser_exchange.is_ready() {
            let outbound = from_native_rx.recv().await.expect("native auth frame");
            let record = outbound
                .strip_prefix(RTC_AUTH_FRAME_PREFIX)
                .expect("RTC auth prefix");
            let issuer = signing_key_id(record)
                .unwrap()
                .map(|_| browser_provider.issuer_key());
            let received = browser_exchange
                .receive(record, issuer.as_ref(), crate::wire::relay::now_secs())
                .unwrap();
            for reply in received.outbound {
                let mut frame = bytes::BytesMut::from(RTC_AUTH_FRAME_PREFIX);
                frame.extend_from_slice(&reply);
                let _ = to_native_tx.send(DataChannelEvent::OnMessage(RTCDataChannelMessage {
                    is_string: false,
                    data: frame,
                }));
            }
        }
        assert!(matches!(
            lane_rx.recv().await,
            Some(LaneEvent::Opened {
                generation: 1,
                lane: LaneKind::RpcReliable,
            })
        ));
        let opened_at = Instant::now();

        // 2. Application frames pass cleanly after authentication.
        let _ = to_native_tx.send(fragment(1, 0, 1, b"browser-rpc-1"));
        tokio::task::yield_now().await;

        // 3. Advance to T + 240s (`rotation_deadline` for a 300s cert). Native
        // sends a re-auth probe (`REAUTHV1` as responder), which the browser's
        // `webrtc-coordinator.ts` fragment decoder drops because `total_frags == 0`.
        tokio::time::advance(Duration::from_secs(240)).await;
        tokio::task::yield_now().await;
        let probe = from_native_rx
            .recv()
            .await
            .expect("native rotation probe frame");
        let (_, frag_index, total_frags, _) =
            crate::transport::decode_fragment_header(probe.freeze())
                .expect("8-byte RTC_AUTH_FRAME_PREFIX header");
        assert_eq!(
            (frag_index, total_frags),
            (0, 0),
            "browser `webrtc-coordinator.ts` drops frames with total_frags == 0"
        );
        assert!(
            secure.is_io_sendable(),
            "channel must remain sendable during probe window"
        );
        let _ = to_native_tx.send(fragment(2, 0, 1, b"browser-rpc-during-probe"));
        tokio::task::yield_now().await;

        // 4. Advance across the bounded 12s unanswered probe budget (5s + 2s + 5s).
        // Native must proactively close the lane at T + 252s (48s BEFORE the 300s
        // hard expiry), rather than retrying every 2s until T + 300s.
        for _ in 0..13 {
            tokio::time::advance(Duration::from_secs(1)).await;
            tokio::task::yield_now().await;
        }
        assert!(matches!(
            lane_rx.recv().await,
            Some(LaneEvent::Closed {
                generation: 1,
                lane: LaneKind::RpcReliable,
            })
        ));
        let elapsed_at_close = Instant::now().duration_since(opened_at);
        assert!(
            elapsed_at_close <= Duration::from_secs(255),
            "expected proactive fallback ~48s before 300s hard expiry, closed at {elapsed_at_close:?}"
        );
        assert!(native_channel.closed.load(Ordering::Acquire));
        assert_eq!(native_received.lock().unwrap().len(), 2);
        pump.await.unwrap();
    }

    /// Regression for review Blocking #2 (a/b/c) and Should-fix #3:
    /// - Premature `REAUTHV1` spam outside the rotation window is ignored and
    ///   cannot evict `SecureCell` lineage.
    /// - A slow Issuer fetch on re-auth attempt #1 times out ONLY that exchange
    ///   without closing the lane; the late `msg2` reaching the initiator after
    ///   abort is ignored; and the responder holding the stale attempt #1
    ///   exchange cleanly restarts on the initiator's retry `msg1`, completing
    ///   in-channel rotation with zero lane closes.
    #[tokio::test(start_paused = true)]
    async fn reauth_recovers_from_slow_issuer_timeout_stale_exchange_and_nudge_spam() {
        let init_id = ActrId {
            realm: "test@example.com".into(),
            serial_number: 1,
        };
        let resp_id = ActrId {
            realm: "test@example.com".into(),
            serial_number: 2,
        };
        let init_provider = RotatingTestProvider::new(init_id.clone(), 31, 300);
        let resp_provider = RotatingTestProvider::new(resp_id.clone(), 42, 300);

        let (to_init_tx, to_init_rx) = mpsc::unbounded_channel();
        let (to_resp_tx, to_resp_rx) = mpsc::unbounded_channel();
        let (from_init_tx, mut from_init_rx) = mpsc::unbounded_channel();
        let (from_resp_tx, mut from_resp_rx) = mpsc::unbounded_channel();

        let init_channel = Arc::new(DuplexChannel {
            inbound: tokio::sync::Mutex::new(to_init_rx),
            outbound: from_init_tx,
            closed: AtomicBool::new(false),
        });
        let resp_channel = Arc::new(DuplexChannel {
            inbound: tokio::sync::Mutex::new(to_resp_rx),
            outbound: from_resp_tx,
            closed: AtomicBool::new(false),
        });

        // Bridge wire frames between initiator and responder DataChannels, with
        // an optional one-shot transit delay for testing crossed re-auth timers.
        let delay_next_i_to_r = Arc::new(tokio::sync::Mutex::new(None::<Duration>));
        let delay_i_to_r_clone = delay_next_i_to_r.clone();
        let to_resp_wire = to_resp_tx.clone();
        let forward_i_to_r = tokio::spawn(async move {
            while let Some(bytes) = from_init_rx.recv().await {
                if let Some(delay) = delay_i_to_r_clone.lock().await.take() {
                    tokio::time::sleep(delay).await;
                }
                if to_resp_wire
                    .send(DataChannelEvent::OnMessage(RTCDataChannelMessage {
                        is_string: false,
                        data: bytes,
                    }))
                    .is_err()
                {
                    break;
                }
            }
        });
        let to_init_wire = to_init_tx.clone();
        let forward_r_to_i = tokio::spawn(async move {
            while let Some(bytes) = from_resp_rx.recv().await {
                if to_init_wire
                    .send(DataChannelEvent::OnMessage(RTCDataChannelMessage {
                        is_string: false,
                        data: bytes,
                    }))
                    .is_err()
                {
                    break;
                }
            }
        });

        let init_gate = Arc::new(InboundGenerationGate::new());
        init_gate.register_security(1);
        init_gate.set(Some(1));
        let init_secure = init_gate.security(1);
        let resp_gate = Arc::new(InboundGenerationGate::new());
        resp_gate.register_security(1);
        resp_gate.set(Some(1));
        let resp_secure = resp_gate.security(1);

        let (init_lane_tx, mut init_lane_rx) = mpsc::channel(8);
        let (resp_lane_tx, mut resp_lane_rx) = mpsc::channel(8);

        let init_auth = RtcAuthentication::new(
            ActrChannelCredentials::Dynamic(init_provider.clone()),
            Arc::new(FixedDtlsOps {
                local_fp: FP_A.into(),
                remote_fp: FP_B.into(),
            }),
            resp_id.clone(),
            1,
        )
        .with_generation_gate(init_gate.clone());
        let resp_auth = RtcAuthentication::new(
            ActrChannelCredentials::Dynamic(resp_provider.clone()),
            Arc::new(FixedDtlsOps {
                local_fp: FP_B.into(),
                remote_fp: FP_A.into(),
            }),
            init_id.clone(),
            1,
        )
        .with_generation_gate(resp_gate.clone());

        let noop_router = || Arc::new(InboundRouter::new(Arc::new(|_, _| {})));
        let init_cancel = CancellationToken::new();
        let resp_cancel = CancellationToken::new();
        let init_pump = tokio::spawn(lane_pump(
            1,
            LaneKind::RpcReliable,
            init_channel.clone(),
            LanePlumbing {
                peer_id: resp_id,
                lane_tx: init_lane_tx,
                inbound: noop_router(),
                inbound_generation: init_gate,
                reassembly_limits: crate::transport::ReassemblyLimits::default(),
            },
            init_cancel.clone(),
            Some(init_auth),
        ));
        let resp_pump = tokio::spawn(lane_pump(
            1,
            LaneKind::RpcReliable,
            resp_channel.clone(),
            LanePlumbing {
                peer_id: init_id,
                lane_tx: resp_lane_tx,
                inbound: noop_router(),
                inbound_generation: resp_gate,
                reassembly_limits: crate::transport::ReassemblyLimits::default(),
            },
            resp_cancel.clone(),
            Some(resp_auth),
        ));

        to_resp_tx.send(DataChannelEvent::OnOpen).unwrap();
        to_init_tx.send(DataChannelEvent::OnOpen).unwrap();
        assert!(matches!(
            init_lane_rx.recv().await,
            Some(LaneEvent::Opened {
                generation: 1,
                lane: LaneKind::RpcReliable,
            })
        ));
        assert!(matches!(
            resp_lane_rx.recv().await,
            Some(LaneEvent::Opened {
                generation: 1,
                lane: LaneKind::RpcReliable,
            })
        ));
        let gen1_init = init_secure.verified_peer().expect("gen1 init");
        let gen1_resp = resp_secure.verified_peer().expect("gen1 resp");
        assert_eq!(gen1_init.channel_generation, 1);
        assert_eq!(gen1_resp.channel_generation, 1);

        // Spam 80 premature `REAUTHV1` nudges right after verification (> 64
        // lineage cap). Every premature nudge must be ignored.
        for _ in 0..80 {
            let mut frame = bytes::BytesMut::from(RTC_AUTH_FRAME_PREFIX);
            frame.extend_from_slice(RTC_REAUTH_REQUEST_RECORD);
            to_init_tx
                .send(DataChannelEvent::OnMessage(RTCDataChannelMessage {
                    is_string: false,
                    data: frame,
                }))
                .unwrap();
        }
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            init_secure.verified_peer().unwrap().channel_generation,
            1,
            "premature REAUTHV1 spam must not trigger rotations"
        );

        // Exercise all three Blocking #2 failure modes in one deterministic timeline:
        // - Delay Initiator's first re-auth `msg1` by 2.5s and make Initiator's
        //   `issuer(1)` lookup take 11s:
        //   * T + 240.0s: Initiator starts attempt #1 (`auth_deadline = T + 250.0s`)
        //     and sends `msg1` (arrives at Responder at T + 242.5s). Responder's
        //     own T + 240s `REAUTHV1` nudge is ignored by Initiator because
        //     Initiator's exchange is already in progress.
        //   * T + 242.5s: Responder receives `msg1`, arms `op_deadline = T + 252.5s`,
        //     and replies with `msg2`, remaining in its half-open responder exchange.
        //   * T + 242.5s..250.0s: Initiator awaits slow `issuer(1)` (11s) and hits
        //     its `T + 250.0s` deadline (Blocking 2c), aborting ONLY attempt #1
        //     and scheduling retry #2 at `T + 252.0s` (`REAUTH_RETRY_BACKOFF = 2s`).
        //   * T + 250.5s: While Initiator has `exchange == None` and Responder
        //     still holds its half-open attempt #1 (`op_deadline = T + 252.5s`),
        //     a late non-initial record arrives at Initiator and is safely
        //     ignored without closing the lane (Blocking 2b).
        //   * T + 252.0s: Initiator sends retry `msg1'`; Responder (still holding
        //     stale attempt #1 — Blocking 2a) restarts its responder exchange on
        //     `msg1'` and both sides rotate cleanly to `channel_generation == 2`!
        let issuer_calls_before = init_provider.issuer_calls.load(Ordering::Acquire);
        let stale_late_record = {
            let mut late = bytes::BytesMut::from(RTC_AUTH_FRAME_PREFIX);
            late.extend_from_slice(b"ACTRE2E1\x02\x00\x00\x00\x00stale-cipher-payload");
            late
        };
        *delay_next_i_to_r.lock().await = Some(Duration::from_millis(2500));
        *init_provider.slow_next_issuer_delay.lock().await = Some(Duration::from_secs(11));

        // Step up to T + 240.5s so re-auth starts regardless of whether wall-clock
        // `now_secs()` crossed a 1s tick during initial handshake (`239s` or `240s`).
        tokio::time::advance(Duration::from_millis(240_500)).await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        // Advance 10s (to T + 250.5s): Initiator's attempt #1 `receive` has now
        // timed out (at T + 249s or T + 250s) and entered its 2s retry backoff,
        // while Responder's half-open attempt #1 (deadline T + 251.5s..252.5s) is
        // still active!
        for _ in 0..10 {
            tokio::time::advance(Duration::from_secs(1)).await;
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
            assert!(init_secure.is_io_sendable() && resp_secure.is_io_sendable());
        }
        assert_eq!(
            init_secure.verified_peer().unwrap().channel_generation,
            1,
            "attempt #1 must have timed out and entered retry backoff before rotation completed"
        );

        // Deliver a late non-initial record during Initiator's backoff window (Blocking 2b).
        to_init_tx
            .send(DataChannelEvent::OnMessage(RTCDataChannelMessage {
                is_string: false,
                data: stale_late_record,
            }))
            .unwrap();
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(
            init_secure.is_io_sendable(),
            "late record from aborted attempt must not close the lane"
        );

        // Advance past the 2s retry backoff so attempt #2 runs and restarts
        // Responder's stale half-open exchange (Blocking 2a).
        for _ in 0..4 {
            tokio::time::advance(Duration::from_secs(1)).await;
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
            assert!(
                init_secure.is_io_sendable() && resp_secure.is_io_sendable(),
                "channels must stay continuously sendable across re-auth timeout and retry"
            );
        }

        assert!(
            init_provider.issuer_calls.load(Ordering::Acquire) >= issuer_calls_before + 2,
            "initiator must have timed out attempt #1 and retried attempt #2"
        );

        let gen2_init = init_secure.verified_peer().expect("gen2 init");
        let gen2_resp = resp_secure.verified_peer().expect("gen2 resp");
        assert_eq!(gen2_init.channel_generation, 2);
        assert_eq!(gen2_resp.channel_generation, 2);
        assert!(init_secure.accepts_pinned_channel(&gen1_init));
        assert!(resp_secure.accepts_pinned_channel(&gen1_resp));
        assert!(init_lane_rx.try_recv().is_err(), "lane must not close");
        assert!(resp_lane_rx.try_recv().is_err(), "lane must not close");

        init_cancel.cancel();
        resp_cancel.cancel();
        forward_i_to_r.abort();
        forward_r_to_i.abort();
        init_pump.await.unwrap();
        resp_pump.await.unwrap();
    }
}
