use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{mpsc, oneshot};

type Response = Result<Claims, QueryFailure>;

fn fixture() -> (InboundPermit, Claims, Arc<AtomicBool>) {
    let now = now_ms();
    let claims = Claims {
        instance: "instance".into(),
        issued_at_ms: now.saturating_sub(1),
        not_after_ms: now + 120_000,
        ..Default::default()
    };
    let channel = Arc::new(crate::transport::secure_channel::test_context(1));
    let live = Arc::new(AtomicBool::new(true));
    let observed = live.clone();
    let live_ctx = channel.clone();
    let permit = InboundPermit {
        pin: RpcPin {
            channel,
            not_after_ms: claims.not_after_ms,
        },
        authority_id: authority_id(&claims),
        state: Arc::new(RwLock::new(Some(claims.clone()))),
        live_channel: Arc::new(move || observed.load(Ordering::SeqCst).then(|| live_ctx.clone())),
        query: None,
        envelope_digest: [0; 32],
        test_issuer: None,
    };
    (permit, claims, live)
}

fn start_watch(
    permit: InboundPermit,
) -> (
    mpsc::UnboundedReceiver<oneshot::Sender<Response>>,
    tokio::task::JoinHandle<()>,
) {
    let (sender, receiver) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        permit
            .watch_with(move || {
                let (respond, response) = oneshot::channel();
                sender.send(respond).unwrap();
                async move { response.await.unwrap() }
            })
            .await;
    });
    (receiver, task)
}

#[tokio::test(start_paused = true)]
async fn transient_rechecks_back_off_without_extending_the_existing_claim() {
    let (permit, old, _) = fixture();
    let state = permit.state.clone();
    let (mut requests, task) = start_watch(permit);
    let mut request = requests.recv().await.unwrap();
    for seconds in [1, 2, 4, 8, 10, 10] {
        let previous = tokio::time::Instant::now();
        request.send(Err(QueryFailure::Interrupted)).unwrap();
        request = requests.recv().await.unwrap();
        assert_eq!(
            tokio::time::Instant::now() - previous,
            Duration::from_secs(seconds)
        );
        assert_eq!(state.read().unwrap().as_ref(), Some(&old));
    }

    let mut fresh = old.clone();
    fresh.issued_at_ms += 1;
    fresh.not_after_ms += 1_000;
    request.send(Ok(fresh.clone())).unwrap();
    tokio::task::yield_now().await;
    assert_eq!(state.read().unwrap().as_ref(), Some(&fresh));
    task.abort();
}

#[tokio::test(start_paused = true)]
async fn authenticated_rejection_is_not_retried() {
    let (permit, old, _) = fixture();
    let state = permit.state.clone();
    let (mut requests, task) = start_watch(permit);
    requests
        .recv()
        .await
        .unwrap()
        .send(Err(QueryFailure::Denied))
        .unwrap();
    task.await.unwrap();
    assert!(requests.recv().await.is_none());
    assert_eq!(state.read().unwrap().as_ref(), Some(&old));
}

#[tokio::test(start_paused = true)]
async fn changed_scope_never_replaces_the_original_claim() {
    let (permit, old, _) = fixture();
    let state = permit.state.clone();
    let (mut requests, task) = start_watch(permit);
    let mut wrong = old.clone();
    wrong.instance = "replacement".into();
    wrong.issued_at_ms += 1;
    wrong.not_after_ms += 1_000;
    requests.recv().await.unwrap().send(Ok(wrong)).unwrap();
    task.await.unwrap();
    assert_eq!(state.read().unwrap().as_ref(), Some(&old));
    assert!(requests.recv().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn channel_replacement_interrupts_an_in_flight_recheck() {
    let (permit, old, live) = fixture();
    let state = permit.state.clone();
    let (mut requests, task) = start_watch(permit);
    let reply = requests.recv().await.unwrap();
    live.store(false, Ordering::SeqCst);
    task.await.unwrap();
    assert!(reply.send(Ok(old.clone())).is_err());
    assert_eq!(state.read().unwrap().as_ref(), Some(&old));
}

#[tokio::test(start_paused = true)]
async fn expired_or_retired_permits_never_start_another_attempt() {
    for expire in [false, true] {
        let (permit, _, live) = fixture();
        let state = permit.state.clone();
        let (mut requests, task) = start_watch(permit);
        requests
            .recv()
            .await
            .unwrap()
            .send(Err(QueryFailure::Interrupted))
            .unwrap();
        if expire {
            state.write().unwrap().as_mut().unwrap().not_after_ms = now_ms();
        } else {
            live.store(false, Ordering::SeqCst);
        }
        task.await.unwrap();
        assert!(requests.recv().await.is_none());
    }
}

#[tokio::test]
async fn a_hung_recheck_cannot_outlive_the_existing_claim() {
    let (permit, _, _) = fixture();
    permit.state.write().unwrap().as_mut().unwrap().not_after_ms = now_ms() + 1_000;
    let (mut requests, task) = start_watch(permit);
    let reply = requests.recv().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("permit expiry must cancel a hung recheck")
        .unwrap();
    assert!(reply.send(Err(QueryFailure::Interrupted)).is_err());
}

#[tokio::test(start_paused = true)]
async fn monotonic_deadline_limits_retries_even_when_wall_time_does_not_advance() {
    let (permit, _, _) = fixture();
    permit.state.write().unwrap().as_mut().unwrap().not_after_ms = now_ms() + 2_250;
    let (mut requests, task) = start_watch(permit);
    requests
        .recv()
        .await
        .unwrap()
        .send(Err(QueryFailure::Interrupted))
        .unwrap();
    let reply = requests.recv().await.unwrap();
    task.await.unwrap();
    assert!(reply.send(Err(QueryFailure::Interrupted)).is_err());
    assert!(requests.recv().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn runtime_admission_rotation_preserves_authority_id_and_keeps_watch_alive() {
    let now = now_ms();
    let claims_a = Claims {
        instance: "instance".into(),
        lease_generation: 4,
        admission: vec![1; 16],
        launch_digest: vec![3; 32],
        deployment_digest: vec![6; 32],
        guest_digest: vec![7; 32],
        profile_digest: vec![8; 32],
        authority_digest: vec![9; 32],
        measured: true,
        issued_at_ms: now.saturating_sub(1),
        not_after_ms: now + 4_000,
        ..Default::default()
    };
    let mut claims_b = claims_a.clone();
    claims_b.admission = vec![2; 16];
    claims_b.issued_at_ms = now + 1;
    claims_b.not_after_ms = now + 6_000;
    assert_eq!(authority_id(&claims_a), authority_id(&claims_b));

    let mut claims_c = claims_b.clone();
    claims_c.admission = vec![3; 16];
    claims_c.issued_at_ms = now + 2;
    claims_c.not_after_ms = now + 8_000;
    assert_eq!(authority_id(&claims_a), authority_id(&claims_c));

    let channel = Arc::new(crate::transport::secure_channel::test_context(1));
    let live_ctx = channel.clone();
    let permit = InboundPermit {
        pin: RpcPin {
            channel,
            not_after_ms: claims_a.not_after_ms,
        },
        authority_id: authority_id(&claims_a),
        state: Arc::new(RwLock::new(Some(claims_a.clone()))),
        live_channel: Arc::new(move || Some(live_ctx.clone())),
        query: None,
        envelope_digest: [0; 32],
        test_issuer: None,
    };
    let state = permit.state.clone();
    let (mut requests, task) = start_watch(permit);

    // Rotate A -> B -> C on the same instance, lease, and digests.
    requests
        .recv()
        .await
        .unwrap()
        .send(Ok(claims_b.clone()))
        .unwrap();
    let next_req = requests.recv().await.unwrap();
    assert_eq!(state.read().unwrap().as_ref(), Some(&claims_b));

    next_req.send(Ok(claims_c.clone())).unwrap();
    let rev_req = requests.recv().await.unwrap();
    assert_eq!(state.read().unwrap().as_ref(), Some(&claims_c));

    // A lease generation change is NOT a renewal; it must still fail closed.
    let mut new_lease = claims_c.clone();
    new_lease.lease_generation += 1;
    new_lease.issued_at_ms += 1;
    new_lease.not_after_ms += 2_000;
    assert_ne!(authority_id(&claims_a), authority_id(&new_lease));
    rev_req.send(Ok(new_lease)).unwrap();
    task.await.unwrap();
    assert_eq!(state.read().unwrap().as_ref(), Some(&claims_c));
    assert!(requests.recv().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn clamped_equal_not_after_ms_keeps_watch_alive_without_extending_monotonic_expiry() {
    let start = tokio::time::Instant::now();
    let (permit, old, _) = fixture();
    let clamped_not_after = now_ms() + 2_250;
    permit.state.write().unwrap().as_mut().unwrap().not_after_ms = clamped_not_after;
    let state = permit.state.clone();
    let (mut requests, task) = start_watch(permit);

    // A delayed renewal near the admission boundary can return a valid grant
    // clamped to the same `not_after_ms`. Watch must stay alive without
    // spinning tightly or extending its monotonic deadline.
    let mut clamped = old.clone();
    clamped.issued_at_ms = old.issued_at_ms + 1;
    clamped.not_after_ms = clamped_not_after;
    let first = requests.recv().await.unwrap();
    let before_second = tokio::time::Instant::now();
    first.send(Ok(clamped.clone())).unwrap();
    let second = requests.recv().await.unwrap();
    assert!(
        tokio::time::Instant::now() - before_second >= Duration::from_millis(250),
        "equal not_after_ms rechecks must not spin tightly"
    );
    assert_eq!(state.read().unwrap().as_ref(), Some(&clamped));

    // Keeping the same clamped deadline never extends the original monotonic expiry.
    let mut clamped_again = clamped.clone();
    clamped_again.issued_at_ms += 1;
    second.send(Ok(clamped_again.clone())).unwrap();
    task.await.unwrap();
    assert!(requests.recv().await.is_none());
    assert_eq!(state.read().unwrap().as_ref(), Some(&clamped_again));
    assert!(
        tokio::time::Instant::now() - start <= Duration::from_millis(2_250),
        "clamped equal not_after_ms must not extend monotonic expiry"
    );

    // Strict rollback (`c.not_after_ms < old.not_after_ms`) still terminates immediately.
    let (permit2, old2, _) = fixture();
    let state2 = permit2.state.clone();
    let (mut requests2, task2) = start_watch(permit2);
    let mut rolled_back = old2.clone();
    rolled_back.issued_at_ms += 1;
    rolled_back.not_after_ms -= 1;
    requests2
        .recv()
        .await
        .unwrap()
        .send(Ok(rolled_back))
        .unwrap();
    task2.await.unwrap();
    assert_eq!(state2.read().unwrap().as_ref(), Some(&old2));
    assert!(requests2.recv().await.is_none());
}

fn bound_authority(binding: actr_protocol::verifier::VerifierBinding) -> RpcAuthority {
    let dir = tempfile::tempdir().unwrap();
    let actr_type = actr_protocol::ActrType {
        publisher: "acme.test".into(),
        name: "service".into(),
        version: "1.0.0".into(),
    };
    let signer = crate::issuer_client::actr_signer_for_scoped(
        dir.path(),
        "realm.test",
        &actr_type,
        Some("rpc-gate-test"),
    )
    .unwrap();
    let authority = RpcAuthority::default();
    authority
        .bind(RpcAuthContext {
            client: Arc::new(Client::new(binding).unwrap()),
            actr_id: ActrId::default(),
            credential_state: CredentialState::new(
                actr_protocol::AIdCredential::default(),
                None,
                None,
            ),
            session_state: None,
            actr_signer: signer,
            shutdown_token: CancellationToken::new(),
        })
        .unwrap();
    authority
}

#[test]
fn unbound_stream_policy_fails_closed_for_unbound_legacy_and_mixed_profiles() {
    let peer = ActrId {
        realm: "realm.test".into(),
        serial_number: 1,
    };
    let signer = ed25519_dalek::SigningKey::from_bytes(&[9; 32]);
    let config = actr_protocol::verifier::RealmVerifier {
        url: "https://verifier.example.test/verifier/v1".into(),
        public_key: hex::encode(signer.verifying_key().to_bytes()),
        policy_digest: "ab".repeat(32),
    };

    // Unbound authority fails closed.
    assert!(!RpcAuthority::default().allows_unbound_stream(&peer));

    // Legacy binding deserialized without new fields fails closed.
    let legacy: actr_protocol::verifier::VerifierBinding =
        serde_json::from_value(serde_json::json!({
            "url": config.url,
            "public_key": config.public_key,
            "policy_digest": config.policy_digest,
            "profile_sequence": 1,
        }))
        .unwrap();
    assert!(!bound_authority(legacy).allows_unbound_stream(&peer));

    // Ordinary verifier-enabled profile allows unbound streams.
    let ordinary = actr_protocol::verifier::VerifierBinding {
        config: config.clone(),
        profile_sequence: 1,
        allow_unbound_streams: true,
    };
    assert!(bound_authority(ordinary).allows_unbound_stream(&peer));

    // Profile with measured_rpc fails closed for unbound streams.
    let mixed = actr_protocol::verifier::VerifierBinding {
        config,
        profile_sequence: 1,
        allow_unbound_streams: false,
    };
    assert!(!bound_authority(mixed).allows_unbound_stream(&peer));
}
