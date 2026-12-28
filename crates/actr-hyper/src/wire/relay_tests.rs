use super::*;
use crate::inbound::DataChunkRegistry;
use crate::lifecycle::{node::PeerTypes, session_state::SessionSnapshot};
use crate::transport::correlation::RpcCorrelation;
use actr_relay_security::{
    ACTR_CHANNEL_AUDIENCE, ActrChannelCertificate, ActrChannelClaims, ActrIdentityKey,
};
use actr_runtime_mailbox::{Mailbox, MailboxStats, MessagePriority, MessageRecord, StorageResult};
use ed25519_dalek::SigningKey;
use uuid::Uuid;

struct EmptyMailbox;

#[test]
fn runtime_instance_binding_is_non_nil_and_write_once() {
    let slot = OnceLock::new();
    assert!(bind_runtime_instance_id_to(&slot, Uuid::nil()).is_err());
    assert!(slot.get().is_none());
    let first = Uuid::new_v4();
    bind_runtime_instance_id_to(&slot, first).unwrap();
    assert_eq!(slot.get(), Some(&first.to_string()));
    assert!(bind_runtime_instance_id_to(&slot, first).is_err());
    assert!(bind_runtime_instance_id_to(&slot, Uuid::new_v4()).is_err());

    let preinitialized = OnceLock::new();
    preinitialized.get_or_init(|| Uuid::new_v4().to_string());
    assert!(bind_runtime_instance_id_to(&preinitialized, first).is_err());
}

#[tokio::test]
async fn unavailable_platform_signer_never_sends_relay_identity_request() {
    struct UnavailableSigner;
    impl crate::RealmKeySigner for UnavailableSigner {
        fn public_key(&self) -> [u8; 32] {
            SigningKey::from_bytes(&[7; 32]).verifying_key().to_bytes()
        }
        fn sign_payload(&self, _: &[u8]) -> Result<[u8; 64], crate::HyperError> {
            Err(crate::HyperError::Config(
                "sensitive platform reason".into(),
            ))
        }
    }
    let mut server = mockito::Server::new_async().await;
    let no_request = server
        .mock("POST", "/relay-identity")
        .expect(0)
        .create_async()
        .await;
    let fixture = Fixture::new().await;
    let key = crate::RealmClientKey::from_signer(
        fixture.local.realm.clone(),
        "provider.example".into(),
        Arc::new(UnavailableSigner),
    );
    let root = tempfile::tempdir().unwrap();
    let mut snapshot = fixture.client.session.snapshot().await;
    snapshot.credential.claims = actr_protocol::IdentityClaims {
        realm: fixture.local.realm.clone(),
        actr_type: ActrType::from_string_repr("example/Client@1.0.0").unwrap(),
        ..Default::default()
    }
    .encode_to_vec()
    .into();
    let client = RelayClient::new(
        "ws://unused".into(),
        server.url(),
        Some(key),
        SessionState::new(snapshot),
        fixture.client.gate.clone(),
        fixture.shutdown.clone(),
        Some(root.path().to_path_buf()),
        None,
        None,
    );
    let error = client
        .certified_identity(&fixture.local.to_string_repr(), b"fixture renewal proof")
        .await
        .err()
        .expect("an unavailable signer must fail closed");
    assert!(matches!(error, NetworkError::ConnectionError(message)
        if message == "Realm client signer unavailable"));
    no_request.assert_async().await;
}

#[async_trait]
impl Mailbox for EmptyMailbox {
    async fn enqueue(
        &self,
        _: Vec<u8>,
        _: Option<Vec<u8>>,
        _: Vec<u8>,
        _: MessagePriority,
    ) -> StorageResult<Uuid> {
        Ok(Uuid::new_v4())
    }
    async fn dequeue(&self) -> StorageResult<Vec<MessageRecord>> {
        Ok(vec![])
    }
    async fn ack(&self, _: Uuid) -> StorageResult<()> {
        Ok(())
    }
    async fn status(&self) -> StorageResult<MailboxStats> {
        Ok(MailboxStats {
            queued_messages: 0,
            inflight_messages: 0,
            queued_by_priority: Default::default(),
        })
    }
}

fn actr_identity(actr_id: &ActrId, actr_type: &str, now: u64) -> ActrChannelIdentity {
    let noise = IdentityKey::generate().unwrap();
    let actr = ActrIdentityKey::generate().unwrap();
    let endpoint = actr_id.to_string_repr();
    let claims = ActrChannelClaims {
        realm: actr_id.realm.clone(),
        actr_id: endpoint.clone(),
        actr_type: actr_type.into(),
        member: "member-1".into(),
        client_key: "fixture-client".into(),
        role: "editor".into(),
        actr_public_key: actr.public,
        noise_public_key: noise.public,
        actr_credential_digest: [1; 32],
        policy_digest: [2; 32],
        actr_state_digest: [3; 32],
        issuer: "realm-issuer".into(),
        provider: "provider.example".into(),
        audience: ACTR_CHANNEL_AUDIENCE.into(),
        expires_at: now + 120,
        runtime_instance_id: format!("{endpoint}-runtime"),
    };
    let signer = SigningKey::from_bytes(&[7; 32]);
    let certificate = ActrChannelCertificate::issue(&claims, 1, &signer).unwrap();
    ActrChannelIdentity::certify(
        noise,
        actr,
        certificate,
        IssuerKey {
            key_id: 1,
            public_key: signer.verifying_key().to_bytes(),
            expires_at: now + 600,
        },
        &actr_id.realm,
        &endpoint,
        now,
    )
    .unwrap()
}

fn one_record(records: Vec<Vec<u8>>) -> Vec<u8> {
    assert_eq!(records.len(), 1);
    records.into_iter().next().unwrap()
}

struct Fixture {
    client: Arc<RelayClient>,
    registry: Arc<DataChunkRegistry>,
    transport: Transport,
    captured: mpsc::UnboundedReceiver<Message>,
    local: ActrId,
    remote: ActrId,
    remote_identity: ActrChannelIdentity,
    issuer: IssuerKey,
    now: u64,
    shutdown: CancellationToken,
}

impl Fixture {
    async fn new() -> Self {
        Self::new_with_mailbox(true).await
    }

    async fn new_with_mailbox(publish_mailbox: bool) -> Self {
        Self::new_with_registry(publish_mailbox, Arc::new(DataChunkRegistry::new())).await
    }

    async fn new_with_registry(publish_mailbox: bool, registry: Arc<DataChunkRegistry>) -> Self {
        let now = now_secs();
        let local = ActrId::from_string_repr("2.test@example.com").unwrap();
        let remote = ActrId::from_string_repr("1.test@example.com").unwrap();
        let local_identity = actr_identity(&local, "example/Client@1.0.0", now);
        let remote_identity = actr_identity(&remote, "example/Client@1.0.0", now);
        let issuer = local_identity.issuer().clone();
        let gate = Arc::new(WebSocketGate::new_relay(
            Arc::new(RpcCorrelation::new()),
            registry.clone(),
            PeerTypes::default(),
        ));
        if publish_mailbox {
            gate.start_receive_loop(Arc::new(EmptyMailbox))
                .await
                .unwrap();
        }
        let session = SessionState::new(SessionSnapshot::empty_with_id(local.clone(), 1));
        let shutdown = CancellationToken::new();
        let client = RelayClient::new(
            "ws://unused".into(),
            "http://unused".into(),
            None,
            session,
            gate,
            shutdown.clone(),
            None,
            None,
            None,
        );
        client.issuers.write().await.insert(1, issuer.clone());
        let (tx, mut outgoing) =
            mpsc::channel::<Outgoing>(OUTGOING_QUEUE_SLOTS + CLOSE_QUEUE_SLOTS);
        let (captured_tx, captured) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let sink = futures_util::sink::unfold(captured_tx, |sender, message| async move {
                sender.send(message).map_err(|_| ws_closed())?;
                Ok::<_, WsError>(sender)
            });
            let mut sink = Box::pin(sink);
            while let Some(out) = outgoing.recv().await {
                if write_outgoing(&mut sink, out).await {
                    break;
                }
            }
        });
        let transport = Transport {
            tx,
            budget: Arc::new(Semaphore::new(QUEUE_BYTES)),
            outgoing_slots: Arc::new(Semaphore::new(OUTGOING_QUEUE_SLOTS)),
            close_slots: Arc::new(Semaphore::new(CLOSE_QUEUE_SLOTS)),
            pending_closes: Arc::new(std::sync::Mutex::new(HashSet::new())),
            encryption_budget: Arc::new(Semaphore::new(QUEUE_BYTES)),
            cancel: shutdown.child_token(),
            actr_identity: watch::channel(Arc::new(local_identity)).0,
        };
        client.status.send_replace(Status::Ready(transport.clone()));
        Self {
            client,
            registry,
            transport,
            captured,
            local,
            remote,
            remote_identity,
            issuer,
            now,
            shutdown,
        }
    }

    async fn next_message(&mut self) -> Message {
        tokio::time::timeout(Duration::from_secs(3), self.captured.recv())
            .await
            .unwrap()
            .unwrap()
    }

    async fn next_binary(&mut self) -> Bytes {
        self.next_binary_on(42).await
    }

    async fn next_binary_on(&mut self, expected_channel: u64) -> Bytes {
        let message = self.next_message().await;
        let Message::Binary(frame) = message else {
            panic!("expected binary frame: {message:?}");
        };
        let (channel, payload) = decode_data(frame, MAX_FRAME).unwrap();
        assert_eq!(channel, expected_channel);
        payload
    }

    async fn start_dial(
        &mut self,
        target: ActrId,
    ) -> (
        u64,
        tokio::task::JoinHandle<NetworkResult<(u64, WebSocketConnection)>>,
    ) {
        let client = self.client.clone();
        let expected = target.to_string_repr();
        let dial = tokio::spawn(async move { client.connect_peer(target).await });
        let Message::Text(text) = self.next_message().await else {
            panic!("expected connect control");
        };
        let ClientControl::Connect { request, peer } = serde_json::from_str(&text).unwrap() else {
            panic!("expected connect control");
        };
        assert_eq!(peer, expected);
        (request, dial)
    }

    async fn connected(&self, request: Option<u64>) -> NetworkResult<()> {
        self.client
            .handle_control(
                ServerControl::Connected {
                    channel: 42,
                    request,
                    peer: self.remote.to_string_repr(),
                    metadata: String::new(),
                },
                &self.transport,
            )
            .await
    }

    async fn handshake(&mut self) -> SecureSession {
        self.handshake_on(42).await
    }

    async fn handshake_on(&mut self, channel: u64) -> SecureSession {
        let (remote, records, budget) = self.handshake_before_confirmation(channel).await;
        for record in records {
            self.client
                .receive_secure(channel, Bytes::from(record), &self.transport, &budget)
                .await
                .unwrap();
        }
        remote
    }

    async fn handshake_before_confirmation(
        &mut self,
        channel: u64,
    ) -> (SecureSession, Vec<Vec<u8>>, Arc<Semaphore>) {
        let budget = Arc::new(Semaphore::new(QUEUE_BYTES));
        let incoming = self.client.channels.read().await[&channel]
            .pending_request
            .lock()
            .await
            .is_none()
            && self.captured.is_empty();
        let local = self.local.to_string_repr();
        let channel_id = channel.to_string();
        let mut remote = if incoming {
            ActrChannelSession::new_front(&self.remote_identity, &local, &channel_id, self.now)
        } else {
            ActrChannelSession::new_service(&self.remote_identity, &local, &channel_id, self.now)
        }
        .unwrap()
        .into_inner();
        let mut outbound = remote.start().unwrap().into_iter().collect::<Vec<_>>();
        loop {
            for record in outbound.drain(..) {
                self.client
                    .receive_secure(channel, Bytes::from(record), &self.transport, &budget)
                    .await
                    .unwrap();
            }
            let frame = self.next_binary_on(channel).await;
            let received = remote
                .receive(&frame, Some(&self.issuer), self.now)
                .unwrap();
            outbound = received.outbound;
            if received.became_ready {
                return (remote, outbound, budget);
            }
        }
    }

    async fn connect_peer_channel(
        &mut self,
        channel: u64,
        peer: ActrId,
        budget: &Arc<Semaphore>,
    ) -> (SecureSession, WebSocketConnection) {
        let (request, dial) = self.start_dial(peer.clone()).await;
        self.client
            .handle_control(
                ServerControl::Connected {
                    channel,
                    request: Some(request),
                    peer: peer.to_string_repr(),
                    metadata: String::new(),
                },
                &self.transport,
            )
            .await
            .unwrap();
        let peer_identity = actr_identity(&peer, "example/Client@1.0.0", self.now);
        let local = self.local.to_string_repr();
        let channel_id = channel.to_string();
        let mut remote =
            ActrChannelSession::new_service(&peer_identity, &local, &channel_id, self.now)
                .unwrap()
                .into_inner();
        let mut outbound = remote.start().unwrap().into_iter().collect::<Vec<_>>();
        loop {
            for record in outbound.drain(..) {
                self.client
                    .receive_secure(channel, Bytes::from(record), &self.transport, budget)
                    .await
                    .unwrap();
            }
            let frame = self.next_binary_on(channel).await;
            let received = remote
                .receive(&frame, Some(&self.issuer), self.now)
                .unwrap();
            outbound = received.outbound;
            if received.became_ready {
                for record in outbound {
                    self.client
                        .receive_secure(channel, Bytes::from(record), &self.transport, budget)
                        .await
                        .unwrap();
                }
                break;
            }
        }
        let (id, conn) = tokio::time::timeout(Duration::from_secs(3), dial)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(id, channel);
        (remote, conn)
    }
}

fn encode_stream_reliable_frame(stream_id: &str, sequence: u64, payload: &[u8]) -> Vec<u8> {
    let chunk = actr_protocol::DataChunk {
        stream_id: stream_id.to_owned(),
        sequence,
        payload: Bytes::copy_from_slice(payload),
        ..Default::default()
    };
    let encoded = chunk.encode_to_vec();
    let mut frame = Vec::with_capacity(5 + encoded.len());
    frame.push(PayloadType::StreamReliable as u8);
    frame.extend_from_slice(&(encoded.len() as u32).to_be_bytes());
    frame.extend_from_slice(&encoded);
    frame
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

#[tokio::test]
async fn connected_response_cannot_replace_the_requested_peer() {
    let mut fixture = Fixture::new().await;
    let (first_request, first_dial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture.connected(Some(first_request)).await.unwrap();
    let mut remote = fixture.handshake().await;
    let (_, connection) = first_dial.await.unwrap().unwrap();

    let target = ActrId::from_string_repr("3.test@example.com").unwrap();
    let (request, dial) = fixture.start_dial(target).await;
    fixture.connected(Some(request)).await.unwrap();
    assert!(dial.await.unwrap().is_err());
    assert!(!fixture.transport.cancel.is_cancelled());
    assert!(connection.is_connected());
    assert!(fixture.client.channels.read().await.contains_key(&42));

    let lane = connection
        .get_lane(PayloadType::StreamReliable)
        .await
        .unwrap();
    lane.send(Bytes::from_static(b"unrelated channel survives"))
        .await
        .unwrap();
    let ciphertext = fixture.next_binary().await;
    let plaintext = remote
        .receive(&ciphertext, None, fixture.now)
        .unwrap()
        .application
        .unwrap();
    assert!(plaintext.ends_with(b"unrelated channel survives"));

    // Even a response naming the requested peer must not reuse a channel
    // that is already bound to a different, still-connected peer.
    let other = ActrId::from_string_repr("4.test@example.com").unwrap();
    let (request, dial) = fixture.start_dial(other.clone()).await;
    fixture
        .client
        .handle_control(
            ServerControl::Connected {
                channel: 42,
                request: Some(request),
                peer: other.to_string_repr(),
                metadata: String::new(),
            },
            &fixture.transport,
        )
        .await
        .unwrap();
    assert!(dial.await.unwrap().is_err());
    assert!(connection.is_connected());
    assert!(!fixture.transport.cancel.is_cancelled());
}

#[tokio::test]
async fn channel_close_survives_exhausted_data_budget_and_queue() {
    let mut fixture = Fixture::new().await;
    let budget = fixture
        .transport
        .budget
        .clone()
        .acquire_many_owned(QUEUE_BYTES as u32)
        .await
        .unwrap();
    let slots = fixture
        .transport
        .outgoing_slots
        .clone()
        .acquire_many_owned(OUTGOING_QUEUE_SLOTS as u32)
        .await
        .unwrap();

    fixture.transport.try_close(42);
    let Message::Text(text) = fixture.next_message().await else {
        panic!("expected a channel close control");
    };
    assert!(matches!(
        serde_json::from_str::<ClientControl>(&text).unwrap(),
        ClientControl::Close { channel: 42 }
    ));
    assert!(!fixture.transport.cancel.is_cancelled());

    drop(slots);
    drop(budget);
    fixture
        .transport
        .control(ClientControl::Connect {
            request: 7,
            peer: fixture.remote.to_string_repr(),
        })
        .await
        .unwrap();
    let Message::Text(text) = fixture.next_message().await else {
        panic!("expected another peer's connect control");
    };
    assert!(matches!(
        serde_json::from_str::<ClientControl>(&text).unwrap(),
        ClientControl::Connect { request: 7, .. }
    ));
}

#[tokio::test]
async fn closing_unverified_channel_interrupts_its_waiting_sink() {
    let mut fixture = Fixture::new().await;
    let entry = fixture
        .client
        .install(
            42,
            fixture.remote.to_string_repr(),
            &fixture.transport,
            true,
        )
        .await
        .unwrap();
    let sink = entry.conn.sink();
    let (started_tx, started_rx) = oneshot::channel();
    let sending = tokio::spawn(async move {
        let mut sink = sink.lock().await;
        let _ = started_tx.send(());
        sink.as_mut()
            .unwrap()
            .send(Message::Binary(Bytes::from_static(b"waiting")))
            .await
    });
    started_rx.await.unwrap();
    tokio::task::yield_now().await;

    tokio::time::timeout(Duration::from_secs(1), entry.conn.close())
        .await
        .expect("closing must interrupt the unverified sink")
        .unwrap();
    assert!(sending.await.unwrap().is_err());
    let Message::Text(text) = fixture.next_message().await else {
        panic!("expected a channel close control");
    };
    assert!(matches!(
        serde_json::from_str::<ClientControl>(&text).unwrap(),
        ClientControl::Close { channel: 42 }
    ));
    assert!(!fixture.transport.cancel.is_cancelled());
}

#[tokio::test]
async fn shutdown_interrupts_handshake_waiting_for_ingress_mailbox() {
    let mut fixture = Fixture::new_with_mailbox(false).await;
    fixture
        .client
        .install(
            42,
            fixture.remote.to_string_repr(),
            &fixture.transport,
            false,
        )
        .await
        .unwrap();
    fixture.connected(None).await.unwrap();
    let (_remote, mut records, budget) = fixture.handshake_before_confirmation(42).await;
    let confirmation = records.pop().expect("fixture should be initiator");
    for record in records {
        fixture
            .client
            .receive_secure(42, Bytes::from(record), &fixture.transport, &budget)
            .await
            .unwrap();
    }
    let client = fixture.client.clone();
    let transport = fixture.transport.clone();
    let receiving = tokio::spawn(async move {
        client
            .receive_secure(42, Bytes::from(confirmation), &transport, &budget)
            .await
    });
    let entry = fixture.client.channels.read().await[&42].clone();
    tokio::time::timeout(Duration::from_secs(1), async {
        while entry.conn.secure_channel_state() != SecureChannelState::Verified {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("handshake should reach the mailbox attachment");
    assert!(!receiving.is_finished());
    fixture.shutdown.cancel();
    let result = tokio::time::timeout(Duration::from_secs(1), receiving)
        .await
        .expect("shutdown must interrupt the mailbox wait")
        .unwrap();
    assert!(result.is_err());
}

#[tokio::test]
async fn replacement_retires_a_channel_waiting_for_ingress_mailbox() {
    let mut fixture = Fixture::new_with_mailbox(false).await;
    fixture
        .client
        .install(
            42,
            fixture.remote.to_string_repr(),
            &fixture.transport,
            false,
        )
        .await
        .unwrap();
    fixture.connected(None).await.unwrap();
    let (_, mut old_records, old_budget) = fixture.handshake_before_confirmation(42).await;
    let old_confirmation = old_records.pop().unwrap();
    for record in old_records {
        fixture
            .client
            .receive_secure(42, Bytes::from(record), &fixture.transport, &old_budget)
            .await
            .unwrap();
    }
    let client = fixture.client.clone();
    let transport = fixture.transport.clone();
    let old = tokio::spawn(async move {
        client
            .receive_secure(42, Bytes::from(old_confirmation), &transport, &old_budget)
            .await
    });
    let old_entry = fixture.client.channels.read().await[&42].clone();
    tokio::time::timeout(Duration::from_secs(1), async {
        while old_entry.conn.secure_channel_state() != SecureChannelState::Verified {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let old_context = old_entry.conn.secure_cell().verified_peer().unwrap();

    fixture
        .client
        .install(
            43,
            fixture.remote.to_string_repr(),
            &fixture.transport,
            false,
        )
        .await
        .unwrap();
    fixture
        .client
        .handle_control(
            ServerControl::Connected {
                channel: 43,
                request: None,
                peer: fixture.remote.to_string_repr(),
                metadata: String::new(),
            },
            &fixture.transport,
        )
        .await
        .unwrap();
    let (_, mut new_records, new_budget) = fixture.handshake_before_confirmation(43).await;
    let new_confirmation = new_records.pop().unwrap();
    for record in new_records {
        fixture
            .client
            .receive_secure(43, Bytes::from(record), &fixture.transport, &new_budget)
            .await
            .unwrap();
    }
    let client = fixture.client.clone();
    let transport = fixture.transport.clone();
    let new = tokio::spawn(async move {
        client
            .receive_secure(43, Bytes::from(new_confirmation), &transport, &new_budget)
            .await
    });
    assert!(
        tokio::time::timeout(Duration::from_secs(1), old)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    fixture
        .client
        .gate
        .start_receive_loop(Arc::new(EmptyMailbox))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), new)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let new_entry = fixture.client.channels.read().await[&43].clone();
    let new_context = new_entry.conn.secure_cell().verified_peer().unwrap();
    assert!(
        !fixture
            .client
            .gate
            .verified_channel_is_current(&fixture.remote, &old_context)
    );
    assert!(
        fixture
            .client
            .gate
            .verified_channel_is_current(&fixture.remote, &new_context)
    );
}

#[tokio::test]
async fn matching_outbound_peer_completes_handshake_and_carries_data() {
    let mut fixture = Fixture::new().await;
    let (request, dial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture.connected(Some(request)).await.unwrap();
    let mut remote = fixture.handshake().await;
    let (_, connection) = tokio::time::timeout(Duration::from_secs(3), dial)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let lane = connection
        .get_lane(PayloadType::StreamReliable)
        .await
        .unwrap();
    lane.send(Bytes::from_static(b"valid peer")).await.unwrap();
    let ciphertext = fixture.next_binary().await;
    let plaintext = remote
        .receive(&ciphertext, None, fixture.now)
        .unwrap()
        .application
        .unwrap();
    assert!(plaintext.ends_with(b"valid peer"));

    // An empty lane payload still carries the five-byte transport header.
    lane.send(Bytes::new()).await.unwrap();
    let ciphertext = fixture.next_binary().await;
    let plaintext = remote
        .receive(&ciphertext, None, fixture.now)
        .unwrap()
        .application
        .unwrap();
    assert_eq!(plaintext, [PayloadType::StreamReliable as u8, 0, 0, 0, 0]);
    assert!(connection.is_connected());
}

#[tokio::test]
async fn pinned_relay_send_uses_the_verified_physical_channel_and_rejects_replacement() {
    let mut fixture = Fixture::new().await;
    let (request, dial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture.connected(Some(request)).await.unwrap();
    let mut remote = fixture.handshake().await;
    let (_, connection) = dial.await.unwrap().unwrap();
    let entry = fixture.client.channels.read().await[&42].clone();
    let context = connection.secure_cell().verified_peer().unwrap();
    let sender = RelayPinnedSender::new(42, &entry);
    assert!(sender.verified_channel_is_current(&context));

    let sink = entry.conn.sink();
    let held_sink = sink.lock().await;
    let expiring = RpcPin {
        channel: context.clone(),
        not_after_ms: now_millis() + 50,
    };
    let blocked = tokio::time::timeout(
        Duration::from_secs(2),
        sender.send_pinned(
            PayloadType::RpcReliable,
            Bytes::from_static(b"blocked"),
            &expiring,
        ),
    )
    .await
    .expect("pin expiry must interrupt the sink-lock wait");
    assert!(blocked.result.is_err());
    assert_eq!(blocked.progress, DeliveryProgress::NotAttempted);
    drop(held_sink);
    assert!(sender.verified_channel_is_current(&context));

    let wire = RelayWire {
        client: fixture.client.clone(),
        peer: fixture.remote.clone(),
        generation: 1,
        connection: SyncRwLock::new(Some(connection)),
    };
    let lane = wire
        .get_pinned_lane(PayloadType::RpcReliable, &context)
        .await
        .unwrap();
    let attempt = lane
        .send_pinned_with_progress(
            Bytes::from_static(b"pinned request"),
            &context,
            now_millis() + 10_000,
        )
        .await;
    assert!(attempt.result.is_ok());
    let ciphertext = fixture.next_binary().await;
    let plaintext = remote
        .receive(&ciphertext, None, fixture.now)
        .unwrap()
        .application
        .unwrap();
    assert!(plaintext.ends_with(b"pinned request"));

    let mut wrong = context.as_ref().clone();
    wrong.handshake_hash[0] ^= 1;
    assert!(
        wire.get_pinned_lane(PayloadType::RpcReliable, &wrong)
            .await
            .is_err()
    );
    assert!(
        lane.send_pinned_with_progress(
            Bytes::from_static(b"expired"),
            &context,
            now_millis().saturating_sub(1)
        )
        .await
        .result
        .is_err()
    );
    assert!(sender.verified_channel_is_current(&context));

    fixture
        .client
        .install(
            43,
            fixture.remote.to_string_repr(),
            &fixture.transport,
            false,
        )
        .await
        .unwrap();
    fixture
        .client
        .handle_control(
            ServerControl::Connected {
                channel: 43,
                request: None,
                peer: fixture.remote.to_string_repr(),
                metadata: String::new(),
            },
            &fixture.transport,
        )
        .await
        .unwrap();
    let _replacement = fixture.handshake_on(43).await;
    assert!(!sender.verified_channel_is_current(&context));
    assert!(
        lane.send_pinned_with_progress(
            Bytes::from_static(b"stale"),
            &context,
            now_millis() + 10_000
        )
        .await
        .result
        .is_err()
    );
    let replacement = fixture.client.channels.read().await[&43].clone();
    let new_context = replacement.conn.secure_cell().verified_peer().unwrap();
    assert!(RelayPinnedSender::new(43, &replacement).verified_channel_is_current(&new_context));
    assert_ne!(context.handshake_hash, new_context.handshake_hash);
}

#[tokio::test]
async fn queued_expired_pin_is_rejected_before_the_socket_write() {
    let context = Arc::new(crate::transport::secure_channel::test_context(1));
    let live = Arc::new(RelayChannelLive {
        current: AtomicBool::new(true),
        write_gate: SyncRwLock::new(()),
        secure: SecureCell::new_verified(context.as_ref().clone()),
        cancel: CancellationToken::new(),
    });
    let pin = QueuedPin {
        pin: RpcPin {
            channel: context,
            not_after_ms: now_millis().saturating_sub(1),
        },
        live: live.clone(),
        cancel: CancellationToken::new(),
    };
    let (tx, mut captured) = mpsc::unbounded_channel();
    let sink = futures_util::sink::unfold(tx, |sender, message| async move {
        sender.send(message).map_err(|_| ws_closed())?;
        Ok::<_, WsError>(sender)
    });
    let mut sink = Box::pin(sink);
    let (ack, result) = oneshot::channel();
    let slot = Arc::new(Semaphore::new(1)).acquire_owned().await.unwrap();
    let queued = Outgoing {
        message: Message::Binary(Bytes::from_static(b"ciphertext")),
        ack: Some(ack),
        pin: Some(pin),
        _permit: None,
        _slot: slot,
        _close: None,
    };
    assert!(!write_outgoing(&mut sink, queued).await);
    assert!(result.await.unwrap().is_err());
    assert!(captured.try_recv().is_err());
    assert_eq!(live.secure.state(), SecureChannelState::Failed);
}

#[tokio::test]
async fn retiring_channel_interrupts_a_blocked_socket_write() {
    let context = Arc::new(crate::transport::secure_channel::test_context(1));
    let live = Arc::new(RelayChannelLive {
        current: AtomicBool::new(true),
        write_gate: SyncRwLock::new(()),
        secure: SecureCell::new_verified(context.as_ref().clone()),
        cancel: CancellationToken::new(),
    });
    let pin = QueuedPin {
        pin: RpcPin {
            channel: context,
            not_after_ms: now_millis() + 10_000,
        },
        live: live.clone(),
        cancel: CancellationToken::new(),
    };
    let (started, entered) = oneshot::channel();
    let (tx, mut captured) = mpsc::unbounded_channel();
    let resume = Arc::new(Notify::new());
    let sink = futures_util::sink::unfold(
        (Some(started), resume.clone(), tx),
        |(mut started, resume, sender), message| async move {
            if let Some(started) = started.take() {
                let _ = started.send(());
            }
            resume.notified().await;
            sender.send(message).map_err(|_| ws_closed())?;
            Ok::<_, WsError>((started, resume, sender))
        },
    );
    let (ack, result) = oneshot::channel();
    let slot = Arc::new(Semaphore::new(1)).acquire_owned().await.unwrap();
    let queued = Outgoing {
        message: Message::Binary(Bytes::from_static(b"ciphertext")),
        ack: Some(ack),
        pin: Some(pin),
        _permit: None,
        _slot: slot,
        _close: None,
    };
    let writer = tokio::spawn(async move {
        let mut sink = Box::pin(sink);
        write_outgoing(&mut sink, queued).await
    });
    entered.await.unwrap();
    live.retire();
    resume.notify_one();
    assert!(writer.await.unwrap());
    assert!(result.await.unwrap().is_err());
    assert!(captured.try_recv().is_err());
}

#[tokio::test]
async fn actrium_front_channel_publishes_strict_verified_peer_context() {
    let mut fixture = Fixture::new().await;
    let remote_identity = actr_identity(&fixture.remote, "example/Service@1.0.0", fixture.now);
    fixture
        .transport
        .actr_identity
        .send_replace(Arc::new(actr_identity(
            &fixture.local,
            "example/Front@1.0.0",
            fixture.now,
        )));
    let (request, dial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture.connected(Some(request)).await.unwrap();

    // An Actr Front initiates immediately. Its raw connection remains strict
    // and unusable until both Actr proofs and Noise confirmation complete.
    let first = fixture.next_binary().await;
    let entry = fixture.client.channels.read().await[&42].clone();
    assert_eq!(
        entry.conn.secure_channel_state(),
        SecureChannelState::Handshaking
    );
    assert!(!entry.conn.secure_cell().is_io_sendable());
    assert!(entry.conn.connect().await.is_err());

    let mut remote = ActrChannelSession::new_service(
        &remote_identity,
        &fixture.local.to_string_repr(),
        "42",
        fixture.now,
    )
    .unwrap();
    assert!(remote.start().unwrap().is_none());
    let second = one_record(remote.receive(&first, None, fixture.now).unwrap().outbound);
    fixture
        .client
        .receive_secure(
            42,
            Bytes::from(second),
            &fixture.transport,
            &Arc::new(Semaphore::new(QUEUE_BYTES)),
        )
        .await
        .unwrap();
    let third = fixture.next_binary().await;
    let service_records = remote
        .receive(&third, Some(&fixture.issuer), fixture.now)
        .unwrap()
        .outbound;
    assert_eq!(service_records.len(), 2);

    let budget = Arc::new(Semaphore::new(QUEUE_BYTES));
    fixture
        .client
        .receive_secure(
            42,
            Bytes::from(service_records[0].clone()),
            &fixture.transport,
            &budget,
        )
        .await
        .unwrap();
    assert!(!entry.conn.secure_cell().is_io_sendable());
    fixture
        .client
        .receive_secure(
            42,
            Bytes::from(service_records[1].clone()),
            &fixture.transport,
            &budget,
        )
        .await
        .unwrap();

    let local_proof = fixture.next_binary().await;
    let local_confirmation = fixture.next_binary().await;
    assert!(
        !remote
            .receive(&local_proof, None, fixture.now)
            .unwrap()
            .became_ready
    );
    assert!(
        remote
            .receive(&local_confirmation, None, fixture.now)
            .unwrap()
            .became_ready
    );

    let (_, connection) = tokio::time::timeout(Duration::from_secs(3), dial)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        connection.secure_channel_state(),
        SecureChannelState::Verified
    );
    connection.connect().await.unwrap();
    let context = connection.secure_cell().verified_peer().unwrap();
    assert_eq!(context.local_actr_id, fixture.local);
    assert_eq!(context.peer_actr_id, fixture.remote);
    assert_eq!(
        context.peer_actr_type,
        ActrType::from_string_repr("example/Service@1.0.0").unwrap()
    );
    assert_eq!(context.peer_member, "member-1");
    assert_eq!(context.peer_client_key, "fixture-client");
    assert_eq!(context.peer_role, "editor");
    assert_eq!(
        context.local_actr_public_key,
        fixture.transport.actr_identity.borrow().actr_public_key()
    );
    assert_eq!(
        context.peer_actr_public_key,
        remote_identity.actr_public_key()
    );
    assert_eq!(
        context.local_noise_public_key,
        fixture.transport.actr_identity.borrow().noise_public_key()
    );
    assert_eq!(
        context.peer_noise_public_key,
        remote_identity.noise_public_key()
    );
    assert_eq!(
        context.handshake_hash,
        remote.verified().unwrap().handshake_hash
    );
    assert_eq!(
        context.transport_binding,
        remote.verified().unwrap().transport_binding
    );
    assert_eq!(context.transport_kind, "relay");
    assert_eq!(context.channel_id, "42");
    assert_eq!(context.channel_generation, 42);
    assert_eq!(context.transcript_digest.len(), 32);
    assert_eq!(
        context.local_runtime_instance_id,
        format!("{}-runtime", fixture.local.to_string_repr())
    );
    assert_eq!(
        context.peer_runtime_instance_id,
        format!("{}-runtime", fixture.remote.to_string_repr())
    );
    assert_eq!(
        context.peer_credential_expires_at_epoch_secs,
        fixture.now + 120
    );
    assert_eq!(context.current_policy_binding, [2; 32]);
    assert_eq!(context.current_state_binding, [3; 32]);

    let exported = entry.security.lock().await.verified_actr().unwrap().clone();
    assert!(
        verified_peer_context(
            fixture.local.clone(),
            fixture.remote.clone(),
            "43",
            43,
            exported,
        )
        .is_err(),
        "a verified context cannot be rebound to another channel generation"
    );

    let lane = connection
        .get_lane(PayloadType::StreamReliable)
        .await
        .unwrap();
    lane.send(Bytes::from_static(b"strict Actr channel"))
        .await
        .unwrap();
    let ciphertext = fixture.next_binary().await;
    let plaintext = remote
        .receive(&ciphertext, None, fixture.now)
        .unwrap()
        .application
        .unwrap();
    assert!(plaintext.ends_with(b"strict Actr channel"));
}

#[tokio::test]
async fn actrium_service_channel_waits_for_front_proof_and_confirmation() {
    let mut fixture = Fixture::new().await;
    let remote_identity = actr_identity(&fixture.remote, "example/Front@1.0.0", fixture.now);
    fixture
        .transport
        .actr_identity
        .send_replace(Arc::new(actr_identity(
            &fixture.local,
            "example/Service@1.0.0",
            fixture.now,
        )));
    fixture
        .client
        .handle_control(
            ServerControl::Incoming {
                channel: 42,
                peer: fixture.remote.to_string_repr(),
                metadata: String::new(),
            },
            &fixture.transport,
        )
        .await
        .unwrap();
    let _accept = fixture.next_message().await;
    fixture.connected(None).await.unwrap();
    let entry = fixture.client.channels.read().await[&42].clone();

    let mut remote = ActrChannelSession::new_front(
        &remote_identity,
        &fixture.local.to_string_repr(),
        "42",
        fixture.now,
    )
    .unwrap();
    let first = remote.start().unwrap().unwrap();
    let budget = Arc::new(Semaphore::new(QUEUE_BYTES));
    fixture
        .client
        .receive_secure(42, Bytes::from(first), &fixture.transport, &budget)
        .await
        .unwrap();
    let second = fixture.next_binary().await;
    let third = one_record(
        remote
            .receive(&second, Some(&fixture.issuer), fixture.now)
            .unwrap()
            .outbound,
    );
    fixture
        .client
        .receive_secure(42, Bytes::from(third), &fixture.transport, &budget)
        .await
        .unwrap();
    let service_proof = fixture.next_binary().await;
    let service_confirmation = fixture.next_binary().await;
    assert!(!entry.conn.secure_cell().is_io_sendable());

    assert!(
        !remote
            .receive(&service_proof, None, fixture.now)
            .unwrap()
            .became_ready
    );
    let front_records = remote
        .receive(&service_confirmation, None, fixture.now)
        .unwrap();
    assert!(front_records.became_ready);
    assert_eq!(front_records.outbound.len(), 2);
    fixture
        .client
        .receive_secure(
            42,
            Bytes::from(front_records.outbound[0].clone()),
            &fixture.transport,
            &budget,
        )
        .await
        .unwrap();
    assert!(!entry.conn.secure_cell().is_io_sendable());
    fixture
        .client
        .receive_secure(
            42,
            Bytes::from(front_records.outbound[1].clone()),
            &fixture.transport,
            &budget,
        )
        .await
        .unwrap();

    assert_eq!(
        entry.conn.secure_channel_state(),
        SecureChannelState::Verified
    );
    let context = entry.conn.secure_cell().verified_peer().unwrap();
    assert_eq!(context.local_actr_id, fixture.local);
    assert_eq!(context.peer_actr_id, fixture.remote);
    assert_eq!(context.channel_generation, 42);
}

#[tokio::test]
async fn reused_ready_channel_completes_the_pending_dial() {
    let mut fixture = Fixture::new().await;
    let (request, dial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture
        .client
        .handle_control(
            ServerControl::Incoming {
                channel: 42,
                peer: fixture.remote.to_string_repr(),
                metadata: String::new(),
            },
            &fixture.transport,
        )
        .await
        .unwrap();
    let Message::Text(text) = fixture.next_message().await else {
        panic!("expected accept control");
    };
    assert!(matches!(
        serde_json::from_str::<ClientControl>(&text).unwrap(),
        ClientControl::Accept { channel: 42 }
    ));
    fixture.connected(None).await.unwrap();
    let _remote = fixture.handshake().await;
    assert!(*fixture.client.channels.read().await[&42].ready.borrow());
    fixture.connected(Some(request)).await.unwrap();
    let (id, _) = tokio::time::timeout(Duration::from_secs(3), dial)
        .await
        .expect("reused ready channel must resolve the pending dial")
        .unwrap()
        .unwrap();
    assert_eq!(id, 42);
}

#[tokio::test]
async fn reconnect_replaces_an_accepted_channel_while_its_sink_is_closing() {
    let mut fixture = Fixture::new().await;
    let (request, first_dial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture.connected(Some(request)).await.unwrap();
    let _remote = fixture.handshake().await;
    let (_, connection) = first_dial.await.unwrap().unwrap();
    let sink = connection.sink();
    let sink_guard = sink.lock().await;
    let closing_connection = connection.clone();
    let closing = tokio::spawn(async move { closing_connection.close().await });
    tokio::time::timeout(Duration::from_secs(3), async {
        while connection.is_connected() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let (request, redial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture.connected(Some(request)).await.unwrap();
    let Message::Text(close) = fixture.next_message().await else {
        panic!("expected stale channel close");
    };
    assert!(matches!(
        serde_json::from_str::<ClientControl>(&close).unwrap(),
        ClientControl::Close { channel: 42 }
    ));
    let Message::Text(retry) = fixture.next_message().await else {
        panic!("expected connect retry");
    };
    assert!(matches!(
        serde_json::from_str::<ClientControl>(&retry).unwrap(),
        ClientControl::Connect { request: id, peer } if id == request && peer == fixture.remote.to_string_repr()
    ));
    drop(sink_guard);
    closing.await.unwrap().unwrap();
    fixture
        .client
        .handle_control(
            ServerControl::Connected {
                channel: 43,
                request: Some(request),
                peer: fixture.remote.to_string_repr(),
                metadata: String::new(),
            },
            &fixture.transport,
        )
        .await
        .unwrap();
    let _new_remote = fixture.handshake_on(43).await;
    let (id, replacement) = tokio::time::timeout(Duration::from_secs(3), redial)
        .await
        .expect("replacement dial must complete")
        .unwrap()
        .unwrap();
    assert_eq!(id, 43);
    assert!(replacement.is_connected());
    fixture
        .client
        .handle_control(
            ServerControl::Closed {
                channel: 42,
                request: None,
                reason: loran_relay_protocol::CloseReason::Closed,
            },
            &fixture.transport,
        )
        .await
        .unwrap();
    assert_eq!(
        fixture.client.peers.read().await.get(&fixture.remote),
        Some(&43)
    );
}

#[tokio::test]
async fn stale_handshake_retry_keeps_the_original_pending_dial() {
    let mut fixture = Fixture::new().await;
    let (request, dial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture.connected(Some(request)).await.unwrap();
    let _initial_handshake = fixture.next_binary().await;
    let connection = fixture.client.channels.read().await[&42].conn.clone();
    let sink = connection.sink();
    let sink_guard = sink.lock().await;
    let closing_connection = connection.clone();
    let closing = tokio::spawn(async move { closing_connection.close().await });
    tokio::time::timeout(Duration::from_secs(3), async {
        while connection.is_connected() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    fixture.connected(Some(request)).await.unwrap();
    let Message::Text(close) = fixture.next_message().await else {
        panic!("expected stale channel close");
    };
    assert!(matches!(
        serde_json::from_str::<ClientControl>(&close).unwrap(),
        ClientControl::Close { channel: 42 }
    ));
    let Message::Text(retry) = fixture.next_message().await else {
        panic!("expected connect retry");
    };
    assert!(matches!(
        serde_json::from_str::<ClientControl>(&retry).unwrap(),
        ClientControl::Connect { request: id, .. } if id == request
    ));
    drop(sink_guard);
    closing.await.unwrap().unwrap();
    fixture
        .client
        .handle_control(
            ServerControl::Connected {
                channel: 43,
                request: Some(request),
                peer: fixture.remote.to_string_repr(),
                metadata: String::new(),
            },
            &fixture.transport,
        )
        .await
        .unwrap();
    let _remote = fixture.handshake_on(43).await;
    let (id, replacement) = tokio::time::timeout(Duration::from_secs(3), dial)
        .await
        .expect("replacement dial must complete")
        .unwrap()
        .unwrap();
    assert_eq!(id, 43);
    assert!(replacement.is_connected());
}

#[tokio::test]
async fn relay_wire_status_waits_for_a_contended_connection_lock() {
    let mut fixture = Fixture::new().await;
    let (request, dial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture.connected(Some(request)).await.unwrap();
    let _remote = fixture.handshake().await;
    let (_, connection) = dial.await.unwrap().unwrap();
    let expected_epoch = connection.secure_epoch();
    let wire = Arc::new(RelayWire {
        client: fixture.client.clone(),
        peer: fixture.remote.clone(),
        generation: 1,
        connection: SyncRwLock::new(Some(connection)),
    });
    let guard = wire.connection.write().unwrap();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (result_tx, result_rx) = std::sync::mpsc::channel();
    let reader = wire.clone();
    let thread = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        result_tx
            .send((
                reader.is_connected(),
                reader.secure_channel_state(),
                reader.secure_epoch(),
            ))
            .unwrap();
    });
    started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(matches!(
        result_rx.recv_timeout(Duration::from_millis(50)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ));
    drop(guard);
    let (connected, state, epoch) = result_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(connected);
    assert_eq!(state, SecureChannelState::Verified);
    assert_eq!(epoch, expected_epoch);
    thread.join().unwrap();
}

#[tokio::test]
async fn closing_a_relay_wire_preserves_a_concurrent_replacement() {
    let mut fixture = Fixture::new().await;
    let (request, dial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture.connected(Some(request)).await.unwrap();
    let _remote = fixture.handshake().await;
    let (_, connection) = dial.await.unwrap().unwrap();
    let replacement = fixture
        .client
        .install(
            43,
            fixture.remote.to_string_repr(),
            &fixture.transport,
            true,
        )
        .await
        .unwrap()
        .conn
        .clone();
    let sink = connection.sink();
    let sink_guard = sink.lock().await;
    let wire = Arc::new(RelayWire {
        client: fixture.client.clone(),
        peer: fixture.remote.clone(),
        generation: 1,
        connection: SyncRwLock::new(Some(connection.clone())),
    });
    let closing_wire = wire.clone();
    let closing = tokio::spawn(async move { closing_wire.close().await });
    tokio::time::timeout(Duration::from_secs(3), async {
        while connection.is_connected() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    *wire.connection.write().unwrap() = Some(replacement.clone());
    drop(sink_guard);
    closing.await.unwrap().unwrap();
    assert!(wire.is_connected());
    assert!(Arc::ptr_eq(
        &wire.connection.read().unwrap().as_ref().unwrap().sink(),
        &replacement.sink()
    ));
}

#[tokio::test]
async fn cancelled_request_does_not_break_an_existing_incoming_channel() {
    let mut fixture = Fixture::new().await;
    fixture
        .client
        .handle_control(
            ServerControl::Incoming {
                channel: 42,
                peer: fixture.remote.to_string_repr(),
                metadata: String::new(),
            },
            &fixture.transport,
        )
        .await
        .unwrap();
    let _accept = fixture.next_message().await;
    fixture.connected(Some(999)).await.unwrap();
    let _remote = fixture.handshake().await;
    assert!(*fixture.client.channels.read().await[&42].ready.borrow());
}

#[tokio::test]
async fn historical_failed_peers_do_not_exhaust_capacity() {
    let fixture = Fixture::new().await;
    fixture.shutdown.cancel();
    for serial in 1..=MAX_DESIRED_PEERS + 1 {
        let peer = ActrId {
            realm: "test@example.com".into(),
            serial_number: serial as u64 + 100,
        };
        let error = fixture.client.connect_peer(peer).await.unwrap_err();
        assert!(!error.to_string().contains("capacity exhausted"));
    }
    assert_eq!(fixture.client.desired.lock().await.len(), MAX_DESIRED_PEERS);
    assert!(fixture.client.peer_locks.lock().await.len() <= 1);
}

#[tokio::test]
async fn capacity_eviction_preserves_active_and_dialing_peers() {
    let fixture = Fixture::new().await;
    let peers: Vec<_> = (0..=MAX_DESIRED_PEERS)
        .map(|serial| ActrId {
            realm: "test@example.com".into(),
            serial_number: serial as u64 + 100,
        })
        .collect();
    for peer in &peers[..MAX_DESIRED_PEERS] {
        fixture.client.remember_peer(peer).await.unwrap();
    }
    fixture
        .client
        .peers
        .write()
        .await
        .insert(peers[0].clone(), 42);
    let dialing = Arc::new(Mutex::new(()));
    fixture
        .client
        .peer_locks
        .lock()
        .await
        .insert(peers[1].clone(), Arc::downgrade(&dialing));

    fixture
        .client
        .remember_peer(&peers[MAX_DESIRED_PEERS])
        .await
        .unwrap();
    let desired = fixture.client.desired.lock().await;
    assert!(desired.contains(&peers[0]));
    assert!(desired.contains(&peers[1]));
    assert!(!desired.contains(&peers[2]));
}

#[tokio::test]
async fn reliable_stream_burst_beyond_sixteen_frames_survives_stalled_consumer() {
    let mut fixture =
        Fixture::new_with_registry(true, Arc::new(DataChunkRegistry::with_capacity(1))).await;
    let shared_budget = Arc::new(Semaphore::new(SHARED_RECEIVE_BUDGET_BYTES));
    let (mut remote, connection) = fixture
        .connect_peer_channel(42, fixture.remote.clone(), &shared_budget)
        .await;

    let stalled = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let received = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
    let all_done = Arc::new(Notify::new());
    let burst_len: u64 = 200;

    {
        let stalled = stalled.clone();
        let release = release.clone();
        let received = received.clone();
        let all_done = all_done.clone();
        fixture.registry.register(
            "burst-stream".into(),
            Arc::new(move |chunk, _| {
                let stalled = stalled.clone();
                let release = release.clone();
                let received = received.clone();
                let all_done = all_done.clone();
                Box::pin(async move {
                    if chunk.sequence == 1 {
                        stalled.notify_one();
                        release.notified().await;
                    }
                    let mut seqs = received.lock().unwrap();
                    seqs.push(chunk.sequence);
                    if seqs.len() == burst_len as usize {
                        all_done.notify_one();
                    }
                    Ok(())
                })
            }),
        );
    }

    // Send chunk 1 and wait until the stream worker is deterministically stalled.
    for record in remote
        .send(
            &encode_stream_reliable_frame("burst-stream", 1, b"token-1"),
            fixture.now,
        )
        .unwrap()
    {
        fixture
            .client
            .receive_secure(42, Bytes::from(record), &fixture.transport, &shared_budget)
            .await
            .unwrap();
    }
    tokio::time::timeout(Duration::from_secs(3), stalled.notified())
        .await
        .expect("consumer should stall on chunk 1");

    // Push 199 more small frames while the consumer is stalled — far past the
    // old 16-slot Relay receive queue and even past the 100-slot lane queue.
    for seq in 2..=burst_len {
        let payload = format!("token-{seq}");
        let records = remote
            .send(
                &encode_stream_reliable_frame("burst-stream", seq, payload.as_bytes()),
                fixture.now,
            )
            .unwrap();
        for record in records {
            fixture
                .client
                .receive_secure(42, Bytes::from(record), &fixture.transport, &shared_budget)
                .await
                .unwrap();
        }
    }

    // Reservations must stay held while frames are buffered and the channel must remain open.
    let entry = fixture.client.channels.read().await[&42].clone();
    assert!(connection.is_connected());
    assert!(
        entry.receive_budget.available_permits()
            <= PEER_RECEIVE_BUDGET_BYTES - 150 * MIN_RECEIVE_RECORD_BYTES,
        "peer budget should reflect buffered burst frames"
    );
    assert!(
        shared_budget.available_permits()
            <= SHARED_RECEIVE_BUDGET_BYTES - 150 * MIN_RECEIVE_RECORD_BYTES,
        "shared budget should reflect buffered burst frames"
    );

    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), all_done.notified())
        .await
        .expect("all burst frames should drain after stall lifts");

    let expected: Vec<u64> = (1..=burst_len).collect();
    assert_eq!(*received.lock().unwrap(), expected);
    assert!(connection.is_connected());

    // Wait briefly for the last handler iteration to drop its Bytes owner.
    tokio::time::timeout(Duration::from_secs(3), async {
        while entry.receive_budget.available_permits() != PEER_RECEIVE_BUDGET_BYTES
            || shared_budget.available_permits() != SHARED_RECEIVE_BUDGET_BYTES
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("all receive permits should be returned after consumption");
}

#[tokio::test]
async fn noisy_peer_cannot_exhaust_shared_receive_budget_for_other_peers() {
    let mut fixture =
        Fixture::new_with_registry(true, Arc::new(DataChunkRegistry::with_capacity(1))).await;
    let shared_budget = Arc::new(Semaphore::new(SHARED_RECEIVE_BUDGET_BYTES));
    let noisy_peer = fixture.remote.clone();
    let healthy_peer = ActrId::from_string_repr("3.test@example.com").unwrap();
    let (mut noisy_remote, _noisy_conn) = fixture
        .connect_peer_channel(42, noisy_peer, &shared_budget)
        .await;
    let (mut healthy_remote, healthy_conn) = fixture
        .connect_peer_channel(43, healthy_peer, &shared_budget)
        .await;

    let noisy_stalled = Arc::new(Notify::new());
    let noisy_release = Arc::new(Notify::new());
    {
        let stalled = noisy_stalled.clone();
        let release = noisy_release.clone();
        fixture.registry.register(
            "noisy-stream".into(),
            Arc::new(move |chunk, _| {
                let stalled = stalled.clone();
                let release = release.clone();
                Box::pin(async move {
                    if chunk.sequence == 1 {
                        stalled.notify_one();
                        release.notified().await;
                    }
                    Ok(())
                })
            }),
        );
    }

    let healthy_received = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
    let healthy_done = Arc::new(Notify::new());
    {
        let healthy_received = healthy_received.clone();
        let healthy_done = healthy_done.clone();
        fixture.registry.register(
            "healthy-stream".into(),
            Arc::new(move |chunk, _| {
                let healthy_received = healthy_received.clone();
                let healthy_done = healthy_done.clone();
                Box::pin(async move {
                    let mut seqs = healthy_received.lock().unwrap();
                    seqs.push(chunk.sequence);
                    if seqs.len() == 20 {
                        healthy_done.notify_one();
                    }
                    Ok(())
                })
            }),
        );
    }

    // Stall the noisy peer's consumer on chunk 1.
    let big_chunk = vec![0xAB; 60 * 1024];
    for record in noisy_remote
        .send(
            &encode_stream_reliable_frame("noisy-stream", 1, &big_chunk),
            fixture.now,
        )
        .unwrap()
    {
        fixture
            .client
            .receive_secure(42, Bytes::from(record), &fixture.transport, &shared_budget)
            .await
            .unwrap();
    }
    tokio::time::timeout(Duration::from_secs(3), noisy_stalled.notified())
        .await
        .expect("noisy consumer should stall");

    // Flood the noisy peer until its per-peer receive budget is exhausted.
    let mut overload_error = None;
    for seq in 2..=300u64 {
        let records = noisy_remote
            .send(
                &encode_stream_reliable_frame("noisy-stream", seq, &big_chunk),
                fixture.now,
            )
            .unwrap();
        for record in records {
            if let Err(err) = fixture
                .client
                .receive_secure(42, Bytes::from(record), &fixture.transport, &shared_budget)
                .await
            {
                overload_error = Some(err);
                break;
            }
        }
        if overload_error.is_some() {
            break;
        }
    }
    let error = overload_error.expect("noisy peer must hit per-peer receive budget limit");
    assert!(
        error
            .to_string()
            .contains("per-peer receive byte budget exhausted"),
        "unexpected error: {error}"
    );

    // Even before tearing down the noisy peer, the shared budget still has
    // at least (SHARED - PEER) bytes free and the healthy peer makes full progress.
    assert!(
        shared_budget.available_permits()
            >= SHARED_RECEIVE_BUDGET_BYTES - PEER_RECEIVE_BUDGET_BYTES,
        "noisy peer must not consume more than PEER_RECEIVE_BUDGET_BYTES of shared budget"
    );
    for seq in 1..=20u64 {
        for record in healthy_remote
            .send(
                &encode_stream_reliable_frame("healthy-stream", seq, b"healthy"),
                fixture.now,
            )
            .unwrap()
        {
            fixture
                .client
                .receive_secure(43, Bytes::from(record), &fixture.transport, &shared_budget)
                .await
                .unwrap();
        }
    }
    tokio::time::timeout(Duration::from_secs(3), healthy_done.notified())
        .await
        .expect("healthy peer must keep making progress");
    assert_eq!(
        *healthy_received.lock().unwrap(),
        (1..=20).collect::<Vec<_>>()
    );
    assert!(healthy_conn.is_connected());

    // Tearing down the noisy channel must return all shared receive permits even
    // while the stalled stream callback has NOT been released yet.
    fixture.client.close_channel(42).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while shared_budget.available_permits() != SHARED_RECEIVE_BUDGET_BYTES {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("closing noisy channel must return shared receive permits before callback resumes");
    noisy_release.notify_one();
}

#[tokio::test]
async fn stalled_lane_releases_shared_permits_on_channel_teardown_and_reconnect() {
    let mut fixture =
        Fixture::new_with_registry(true, Arc::new(DataChunkRegistry::with_capacity(1))).await;
    let shared_budget = Arc::new(Semaphore::new(SHARED_RECEIVE_BUDGET_BYTES));
    let noisy_peer = fixture.remote.clone();
    let other_peer = ActrId::from_string_repr("3.test@example.com").unwrap();
    let (mut noisy_remote, noisy_conn) = fixture
        .connect_peer_channel(42, noisy_peer.clone(), &shared_budget)
        .await;
    let (mut other_remote, other_conn) = fixture
        .connect_peer_channel(43, other_peer, &shared_budget)
        .await;

    // Even if another caller still holds a cloned DataLane handle for the
    // channel being torn down, buffered inbound frames must still be dropped.
    let _held_lane = noisy_conn
        .get_lane(PayloadType::StreamReliable)
        .await
        .unwrap();

    let stalled = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    {
        let stalled = stalled.clone();
        let release = release.clone();
        fixture.registry.register(
            "stalled-teardown-stream".into(),
            Arc::new(move |chunk, _| {
                let stalled = stalled.clone();
                let release = release.clone();
                Box::pin(async move {
                    if chunk.sequence == 1 {
                        stalled.notify_one();
                        release.notified().await;
                    }
                    Ok(())
                })
            }),
        );
    }

    let other_received = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
    let other_done = Arc::new(Notify::new());
    {
        let other_received = other_received.clone();
        let other_done = other_done.clone();
        fixture.registry.register(
            "other-peer-stream".into(),
            Arc::new(move |chunk, _| {
                let other_received = other_received.clone();
                let other_done = other_done.clone();
                Box::pin(async move {
                    let mut seqs = other_received.lock().unwrap();
                    seqs.push(chunk.sequence);
                    if seqs.len() == 20 {
                        other_done.notify_one();
                    }
                    Ok(())
                })
            }),
        );
    }

    // Stall the stream worker on chunk 1, then fill the 100-slot DataLane and
    // block the WebSocketGate lane reader inside `dispatch_with_context`.
    let big_chunk = vec![0xCD; 60 * 1024];
    for record in noisy_remote
        .send(
            &encode_stream_reliable_frame("stalled-teardown-stream", 1, &big_chunk),
            fixture.now,
        )
        .unwrap()
    {
        fixture
            .client
            .receive_secure(42, Bytes::from(record), &fixture.transport, &shared_budget)
            .await
            .unwrap();
    }
    tokio::time::timeout(Duration::from_secs(3), stalled.notified())
        .await
        .expect("consumer should stall on chunk 1");

    // Push 115 more 60 KiB chunks (~6.9 MiB): fills the 1-slot stream worker,
    // blocks the lane reader in `dispatch_with_context`, fills all 100 lane slots,
    // and leaves additional frames buffered in the Relay channel queue.
    for seq in 2..=116u64 {
        for record in noisy_remote
            .send(
                &encode_stream_reliable_frame("stalled-teardown-stream", seq, &big_chunk),
                fixture.now,
            )
            .unwrap()
        {
            fixture
                .client
                .receive_secure(42, Bytes::from(record), &fixture.transport, &shared_budget)
                .await
                .unwrap();
        }
    }
    // Let the dispatcher drain frames from the Relay queue into the 100-slot lane
    // so the lane itself is filled and the gate reader is blocked in dispatch.
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert!(
        shared_budget.available_permits() < SHARED_RECEIVE_BUDGET_BYTES - 6 * 1024 * 1024,
        "shared budget should be heavily occupied by buffered lane + relay frames"
    );

    // Tear down channel 42 while the callback stays stalled. Shared permits
    // must fully recover BEFORE releasing the stalled callback.
    fixture.client.close_channel(42).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while shared_budget.available_permits() != SHARED_RECEIVE_BUDGET_BYTES {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("tearing down channel must recover all shared permits while callback stays stalled");

    // Reconnect the SAME peer on a fresh channel (fresh 9 MiB per-peer budget)
    // while the old stream callback is still stalled, saturate its new per-peer
    // budget as well, and verify the other peer still makes progress on the
    // shared transport.
    let (mut reconnected_remote, _reconnected_conn) = fixture
        .connect_peer_channel(44, noisy_peer, &shared_budget)
        .await;
    let mut reconnected_overload = None;
    for seq in 1..=200u64 {
        let records = reconnected_remote
            .send(
                &encode_stream_reliable_frame("stalled-teardown-stream", seq, &big_chunk),
                fixture.now,
            )
            .unwrap();
        for record in records {
            if let Err(err) = fixture
                .client
                .receive_secure(44, Bytes::from(record), &fixture.transport, &shared_budget)
                .await
            {
                reconnected_overload = Some(err);
                break;
            }
        }
        if reconnected_overload.is_some() {
            break;
        }
    }
    assert!(
        reconnected_overload
            .expect("reconnected noisy peer should hit its own per-peer budget")
            .to_string()
            .contains("per-peer receive byte budget exhausted"),
        "reconnected peer should hit per-peer limit rather than shared transport exhaustion"
    );
    assert!(
        shared_budget.available_permits()
            >= SHARED_RECEIVE_BUDGET_BYTES - PEER_RECEIVE_BUDGET_BYTES,
        "shared budget must still have room for other peers after reconnect"
    );

    for seq in 1..=20u64 {
        for record in other_remote
            .send(
                &encode_stream_reliable_frame("other-peer-stream", seq, b"still-healthy"),
                fixture.now,
            )
            .unwrap()
        {
            fixture
                .client
                .receive_secure(43, Bytes::from(record), &fixture.transport, &shared_budget)
                .await
                .unwrap();
        }
    }
    tokio::time::timeout(Duration::from_secs(3), other_done.notified())
        .await
        .expect("second peer must continue making progress after noisy peer reconnect");
    assert_eq!(
        *other_received.lock().unwrap(),
        (1..=20).collect::<Vec<_>>()
    );
    assert!(other_conn.is_connected());

    // Closing the reconnected channel also recovers all shared permits while
    // the callback is still stalled.
    fixture.client.close_channel(44).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while shared_budget.available_permits() != SHARED_RECEIVE_BUDGET_BYTES {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("closing reconnected channel must recover all shared permits while stalled");

    release.notify_one();
}

#[tokio::test]
async fn tiny_frame_flood_is_bounded_by_minimum_record_reservation() {
    let mut fixture =
        Fixture::new_with_registry(true, Arc::new(DataChunkRegistry::with_capacity(1))).await;
    let shared_budget = Arc::new(Semaphore::new(SHARED_RECEIVE_BUDGET_BYTES));
    let (mut remote, _conn) = fixture
        .connect_peer_channel(42, fixture.remote.clone(), &shared_budget)
        .await;

    let stalled = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    {
        let stalled = stalled.clone();
        let release = release.clone();
        fixture.registry.register(
            "tiny-stream".into(),
            Arc::new(move |chunk, _| {
                let stalled = stalled.clone();
                let release = release.clone();
                Box::pin(async move {
                    if chunk.sequence == 1 {
                        stalled.notify_one();
                        release.notified().await;
                    }
                    Ok(())
                })
            }),
        );
    }

    // Stall on chunk 1 and fill the 1-slot stream worker + 1 in-flight gate dispatch so
    // subsequent frames retain their permits in the Relay/lane buffers.
    for seq in 1..=3u64 {
        for record in remote
            .send(
                &encode_stream_reliable_frame("tiny-stream", seq, b"x"),
                fixture.now,
            )
            .unwrap()
        {
            fixture
                .client
                .receive_secure(42, Bytes::from(record), &fixture.transport, &shared_budget)
                .await
                .unwrap();
        }
    }
    tokio::time::timeout(Duration::from_secs(3), stalled.notified())
        .await
        .expect("consumer should stall");
    // Let chunks 1 and 2 settle into DataChunkRegistry so chunk 3 holds the in-flight dispatch.
    tokio::time::sleep(Duration::from_millis(20)).await;

    // Leave room for exactly 3 minimum-sized records on this peer.
    let entry = fixture.client.channels.read().await[&42].clone();
    let keep = 3 * MIN_RECEIVE_RECORD_BYTES;
    let drain = entry.receive_budget.available_permits() - keep;
    let _held = entry
        .receive_budget
        .clone()
        .try_acquire_many_owned(drain as u32)
        .unwrap();

    for seq in 4..=6u64 {
        let records = remote
            .send(
                &encode_stream_reliable_frame("tiny-stream", seq, b"x"),
                fixture.now,
            )
            .unwrap();
        assert_eq!(records.len(), 1);
        assert!(records[0].len() < MIN_RECEIVE_RECORD_BYTES);
        fixture
            .client
            .receive_secure(
                42,
                Bytes::from(records[0].clone()),
                &fixture.transport,
                &shared_budget,
            )
            .await
            .unwrap();
    }
    assert_eq!(entry.receive_budget.available_permits(), 0);

    let overflow_record = one_record(
        remote
            .send(
                &encode_stream_reliable_frame("tiny-stream", 7, b"x"),
                fixture.now,
            )
            .unwrap(),
    );
    let err = fixture
        .client
        .receive_secure(
            42,
            Bytes::from(overflow_record),
            &fixture.transport,
            &shared_budget,
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("per-peer receive byte budget exhausted"),
        "unexpected error: {err}"
    );
    release.notify_one();
}

#[tokio::test]
async fn receive_secure_distinguishes_budget_exhaustion_and_closed_queue() {
    let mut fixture = Fixture::new().await;
    let shared_budget = Arc::new(Semaphore::new(SHARED_RECEIVE_BUDGET_BYTES));
    let (mut remote, conn) = fixture
        .connect_peer_channel(42, fixture.remote.clone(), &shared_budget)
        .await;
    let entry = fixture.client.channels.read().await[&42].clone();

    // 1. Exhaust only the shared budget -> reports shared exhaustion and restores peer permit.
    let held_shared = shared_budget
        .clone()
        .try_acquire_many_owned(SHARED_RECEIVE_BUDGET_BYTES as u32)
        .unwrap();
    let frame_a = one_record(
        remote
            .send(
                &encode_stream_reliable_frame("diag-stream", 1, b"a"),
                fixture.now,
            )
            .unwrap(),
    );
    let err = fixture
        .client
        .receive_secure(
            42,
            Bytes::from(frame_a.clone()),
            &fixture.transport,
            &shared_budget,
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("shared receive byte budget exhausted"),
        "unexpected shared exhaustion error: {err}"
    );
    assert_eq!(
        entry.receive_budget.available_permits(),
        PEER_RECEIVE_BUDGET_BYTES,
        "peer permit must not leak when shared budget acquisition fails"
    );
    drop(held_shared);

    // 2. Close the virtual connection so the receiver drops -> reports closed receive queue
    // without leaking either budget.
    conn.close().await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !entry.tx.is_closed() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("closing virtual connection should drop incoming receiver");

    // Re-send a fresh encrypted record (frame_a was never decrypted by receiver, so send next).
    let err = fixture
        .client
        .receive_secure(
            42,
            Bytes::from(frame_a.clone()),
            &fixture.transport,
            &shared_budget,
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("receive queue closed"),
        "unexpected closed-queue error: {err}"
    );
    assert_eq!(
        entry.receive_budget.available_permits(),
        PEER_RECEIVE_BUDGET_BYTES
    );
    assert_eq!(
        shared_budget.available_permits(),
        SHARED_RECEIVE_BUDGET_BYTES
    );
}

#[path = "relay_actr_enrollment_tests.rs"]
mod actr_enrollment;

#[tokio::test]
async fn hard_rebind_interrupts_pending_relay_io_and_retires_old_pins() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let mut fixture = Fixture::new().await;
    // Keep discovery pending on an isolated listener. A hard rebind must
    // interrupt the current attempt even if no incoming frames ever arrive.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    Arc::get_mut(&mut fixture.client).unwrap().signaling_url =
        format!("ws://{}", listener.local_addr().unwrap());
    let (request, dial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture.connected(Some(request)).await.unwrap();
    let _remote = fixture.handshake().await;
    let (_, connection) = dial.await.unwrap().unwrap();
    let old = connection.secure_cell().verified_peer().unwrap();
    let entry = fixture.client.channels.read().await[&42].clone();
    let sender = RelayPinnedSender::new(42, &entry);
    let task = fixture.client.start();
    let _held = tokio::time::timeout(Duration::from_secs(3), listener.accept())
        .await
        .unwrap()
        .unwrap();
    assert!(sender.verified_channel_is_current(&old));
    let mut next = fixture.client.session.snapshot().await;
    next.generation += 1;
    fixture.client.session.commit_hard_rebind(next).await;
    tokio::time::timeout(Duration::from_secs(2), entry.cancel.cancelled())
        .await
        .unwrap();
    assert!(!sender.verified_channel_is_current(&old));
    fixture.shutdown.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn relay_rotation_rejects_unsolicited_commit_and_replayed_noise() {
    let mut fixture = Fixture::new().await;
    let (request, dial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture.connected(Some(request)).await.unwrap();
    let mut remote = fixture.handshake().await;
    let (_, connection) = dial.await.unwrap().unwrap();
    let old = connection.secure_cell().verified_peer().unwrap();
    let entry = fixture.client.channels.read().await[&42].clone();
    let mut rotation = entry.rotation.lock().await;
    rotation.enabled = true;
    assert!(
        rotation
            .receive(&fixture.client, 42, &entry, &[0xf2])
            .await
            .is_err()
    );
    drop(rotation);
    let ready = Bytes::from(one_record(remote.send(&[0xf0], fixture.now).unwrap()));
    let budget = Arc::new(Semaphore::new(SHARED_RECEIVE_BUDGET_BYTES));
    fixture
        .client
        .receive_secure(42, ready.clone(), &fixture.transport, &budget)
        .await
        .unwrap();
    assert!(
        fixture
            .client
            .receive_secure(42, ready, &fixture.transport, &budget)
            .await
            .is_err()
    );
    assert_eq!(
        connection.secure_cell().verified_peer().as_deref(),
        Some(old.as_ref())
    );
}

fn actr_identity_with_key(
    actr_id: &ActrId,
    now: u64,
    expires_at: u64,
    base: &ActrChannelIdentity,
    actr_key: [u8; 32],
) -> ActrChannelIdentity {
    let noise = IdentityKey::generate().unwrap();
    let actr = ActrIdentityKey::from_bytes(actr_key);
    let endpoint = actr_id.to_string_repr();
    let mut claims = base.claims().clone();
    claims.actr_public_key = actr.public;
    claims.noise_public_key = noise.public;
    claims.expires_at = expires_at;
    let signer = SigningKey::from_bytes(&[7; 32]);
    let certificate = ActrChannelCertificate::issue(&claims, 1, &signer).unwrap();
    ActrChannelIdentity::certify(
        noise,
        actr,
        certificate,
        IssuerKey {
            key_id: 1,
            public_key: signer.verifying_key().to_bytes(),
            expires_at: expires_at + 600,
        },
        &actr_id.realm,
        &endpoint,
        now,
    )
    .unwrap()
}

fn local_identity_with_expiry(actr_id: &ActrId, now: u64, expires_at: u64) -> LocalIdentity {
    use ed25519_dalek::Signer;
    let key = IdentityKey::generate().unwrap();
    let endpoint = actr_id.to_string_repr();
    let signer = SigningKey::from_bytes(&[7; 32]);
    let claims = actr_relay_security::IdentityClaims {
        domain: actr_relay_security::CERTIFICATE_DOMAIN.into(),
        endpoint: endpoint.clone(),
        actr_type: "example/Client@1.0.0".into(),
        client_key: "fixture-client".into(),
        public_key: key.public,
        admission_commitment: key.admission_commitment(),
        expires_at,
    };
    let claim_bytes = serde_json::to_vec(&claims).unwrap();
    let sig = signer.sign(&actr_relay_security::signing_bytes(&claim_bytes));
    let certificate = actr_relay_security::Certificate {
        key_id: 1,
        claims: claim_bytes,
        signature: sig.to_bytes().to_vec(),
    };
    let issued = IssuedIdentity {
        certificate,
        issuer: IssuerKey {
            key_id: 1,
            public_key: signer.verifying_key().to_bytes(),
            expires_at: expires_at + 600,
        },
        actr_certificate: None,
    };
    key.certify(issued, &endpoint, now).unwrap()
}

#[tokio::test]
async fn relay_rotation_tick_skips_when_sink_busy_and_receive_flushes_without_blocking() {
    let mut fixture = Fixture::new().await;
    let (request, dial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture.connected(Some(request)).await.unwrap();
    let mut remote = fixture.handshake().await;
    let (_, _connection) = dial.await.unwrap().unwrap();
    let entry = fixture.client.channels.read().await[&42].clone();
    let current = fixture.transport.actr_identity.borrow().clone();
    let fresher = actr_identity_with_key(
        &fixture.local,
        fixture.now,
        current.expires_at() + 120,
        &current,
        [9; 32],
    );
    fixture
        .transport
        .actr_identity
        .send_replace(Arc::new(fresher));

    // Hold the channel sink to simulate an in-flight multi-fragment send.
    let held_sink = entry.conn.sink().lock_owned().await;
    {
        let mut rotation = entry.rotation.lock().await;
        rotation.enabled = true;
        rotation.set_due_for_test(fixture.now);
        tokio::time::timeout(Duration::from_millis(200), rotation.tick(42, &entry))
            .await
            .expect("tick must not block while sink is busy")
            .unwrap();
        assert!(!rotation.has_candidate_for_test());
    }

    // Releasing the sink lets the next tick start rotation and transmit [READY].
    drop(held_sink);
    entry.rotation.lock().await.tick(42, &entry).await.unwrap();
    let Message::Binary(ready_wire) = fixture.next_message().await else {
        panic!("expected encrypted [READY] frame");
    };
    let (chan, ready_record) = decode_data(ready_wire, MAX_FRAME).unwrap();
    assert_eq!(chan, 42);
    let ready_plain = remote
        .receive(&ready_record, None, fixture.now)
        .unwrap()
        .application
        .unwrap();
    assert_eq!(ready_plain, vec![0xf0]);

    // Hold the sink again when remote [READY] arrives: receive() must return
    // immediately without blocking the shared read loop, then flush [EXCHANGE]
    // once the sink is released.
    let held_sink = entry.conn.sink().lock_owned().await;
    let remote_ready = Bytes::from(one_record(remote.send(&[0xf0], fixture.now).unwrap()));
    let budget = Arc::new(Semaphore::new(SHARED_RECEIVE_BUDGET_BYTES));
    tokio::time::timeout(
        Duration::from_millis(200),
        fixture
            .client
            .receive_secure(42, remote_ready, &fixture.transport, &budget),
    )
    .await
    .expect("receive_secure must not block on contended channel sink")
    .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(50), fixture.captured.recv())
            .await
            .is_err(),
        "rotation exchange must wait behind the held sink"
    );
    drop(held_sink);
    let Message::Binary(exchange_wire) = fixture.next_message().await else {
        panic!("expected encrypted [EXCHANGE] frame after sink release");
    };
    let (chan, exchange_record) = decode_data(exchange_wire, MAX_FRAME).unwrap();
    assert_eq!(chan, 42);
    let exchange_plain = remote
        .receive(&exchange_record, None, fixture.now)
        .unwrap()
        .application
        .unwrap();
    assert_eq!(exchange_plain.first(), Some(&0xf1));
}

#[tokio::test]
async fn relay_rotation_times_out_stalled_handshake_behind_barrier() {
    let mut fixture = Fixture::new().await;
    let (request, dial) = fixture.start_dial(fixture.remote.clone()).await;
    fixture.connected(Some(request)).await.unwrap();
    let _remote = fixture.handshake().await;
    let (_, _connection) = dial.await.unwrap().unwrap();
    let entry = fixture.client.channels.read().await[&42].clone();
    let writer = entry.conn.sink().lock_owned().await;
    {
        let mut rotation = entry.rotation.lock().await;
        rotation.enabled = true;
        rotation.set_barrier_for_test(writer);
        rotation.set_started_at_for_test(
            tokio::time::Instant::now()
                .checked_sub(Duration::from_secs(11))
                .unwrap(),
        );
        assert!(rotation.tick(42, &entry).await.is_err());
        rotation.clear();
    }
    assert!(
        entry.conn.sink().try_lock_owned().is_ok(),
        "clearing timed-out rotation must release the sink barrier"
    );
}

#[tokio::test]
async fn admission_requires_both_routing_and_actr_expiry_to_advance() {
    let mut fixture = Fixture::new().await;
    let base = fixture.transport.actr_identity.borrow().clone();
    let routing_exp = fixture.now + 300;
    let actr_exp = base.expires_at();
    let initial_actr = Arc::new(actr_identity_with_key(
        &fixture.local,
        fixture.now,
        actr_exp,
        &base,
        [9; 32],
    ));
    fixture
        .transport
        .actr_identity
        .send_replace(initial_actr.clone());
    let mut admission = rotation::Admission::new(7, routing_exp, actr_exp);

    // Actr cert extends past actr_exp, but routing cert does not extend past
    // routing_exp: Admission must NOT submit Renew (server would close 1008).
    let same_routing = Arc::new(local_identity_with_expiry(
        &fixture.local,
        fixture.now,
        routing_exp,
    ));
    let newer_actr = Arc::new(actr_identity_with_key(
        &fixture.local,
        fixture.now,
        actr_exp + 120,
        &initial_actr,
        [9; 32],
    ));
    admission
        .submit(Ok((same_routing, newer_actr.clone())), &fixture.transport)
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(50), fixture.captured.recv())
            .await
            .is_err(),
        "Renew must not be sent when routing expiry did not strictly increase"
    );

    // Once both routing and actr expiries strictly advance, Renew is submitted.
    let newer_routing = Arc::new(local_identity_with_expiry(
        &fixture.local,
        fixture.now,
        routing_exp + 120,
    ));
    admission
        .submit(Ok((newer_routing, newer_actr)), &fixture.transport)
        .await
        .unwrap();
    let Message::Text(text) = fixture.next_message().await else {
        panic!("expected Renew control message");
    };
    assert!(matches!(
        serde_json::from_str::<ClientControl>(&text).unwrap(),
        ClientControl::Renew { .. }
    ));
}
