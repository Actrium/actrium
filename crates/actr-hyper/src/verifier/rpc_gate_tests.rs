use super::*;
use crate::lifecycle::session_state::SessionSnapshot;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

fn test_session(generation: u64) -> SessionState {
    SessionState::new(SessionSnapshot {
        actr_id: ActrId {
            realm: "realm.test".into(),
            serial_number: 1,
        },
        credential: actr_protocol::AIdCredential::default(),
        credential_expires_at: prost_types::Timestamp::default(),
        turn_credential: actr_protocol::TurnCredential::default(),
        renewal_token: prost::bytes::Bytes::new(),
        renewal_token_expires_at: prost_types::Timestamp::default(),
        generation,
    })
}

fn fixture(session: Option<SessionLiveness>) -> (InboundPermit, Claims, Arc<AtomicBool>) {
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
        session,
        envelope_digest: [0; 32],
    };
    (permit, claims, live)
}

#[tokio::test]
async fn inbound_permit_enforces_local_liveness_and_session_state() {
    let session_state = test_session(1);
    let shutdown_token = CancellationToken::new();
    let (permit, _, live) = fixture(Some(SessionLiveness {
        session_state: Some(session_state.clone()),
        identity_generation: 1,
        shutdown_token: shutdown_token.clone(),
    }));
    assert!(permit.current_pin().is_some());

    // Channel liveness drop invalidates the permit locally.
    live.store(false, Ordering::SeqCst);
    assert!(permit.current_pin().is_none());
    live.store(true, Ordering::SeqCst);
    assert!(permit.current_pin().is_some());

    // Expired claim invalidates the permit locally.
    let saved = permit.state.read().unwrap().as_ref().unwrap().not_after_ms;
    permit.state.write().unwrap().as_mut().unwrap().not_after_ms = now_ms();
    assert!(permit.current_pin().is_none());
    permit.state.write().unwrap().as_mut().unwrap().not_after_ms = saved;
    assert!(permit.current_pin().is_some());

    // Explicit retirement clears the admitted claims permanently.
    let (retire_permit, _, _) = fixture(None);
    assert!(retire_permit.current_pin().is_some());
    retire_permit.retire();
    assert!(retire_permit.current_pin().is_none());

    // Session generation hard-rebind invalidates the permit locally.
    let mut next_snapshot = session_state.snapshot().await;
    next_snapshot.generation = 2;
    session_state.commit_hard_rebind(next_snapshot).await;
    assert!(permit.current_pin().is_none());

    // Shutdown cancellation invalidates the permit locally.
    let active_session = test_session(3);
    let active_shutdown = CancellationToken::new();
    let (shutdown_permit, _, _) = fixture(Some(SessionLiveness {
        session_state: Some(active_session),
        identity_generation: 3,
        shutdown_token: active_shutdown.clone(),
    }));
    assert!(shutdown_permit.current_pin().is_some());
    active_shutdown.cancel();
    assert!(shutdown_permit.current_pin().is_none());
}

#[tokio::test(start_paused = true)]
async fn dispatch_runs_long_execution_without_requerying_and_enforces_local_liveness() {
    // No permit: runs directly without checks.
    let value = dispatch(None, async { Ok::<_, ActrError>("ordinary") })
        .await
        .unwrap();
    assert_eq!(value, "ordinary");

    // Long execution well past the former 1s recheck and 5s TTL intervals
    // completes cleanly with zero Verifier re-querying.
    let (permit, _, _) = fixture(None);
    let result = dispatch(Some(permit), async {
        tokio::time::sleep(Duration::from_secs(10)).await;
        Ok::<_, ActrError>("completed")
    })
    .await
    .unwrap();
    assert_eq!(result, "completed");

    // Pre-dispatch liveness failure rejects before entering the handler.
    let (dead_permit, _, dead_live) = fixture(None);
    dead_live.store(false, Ordering::SeqCst);
    let entered = Arc::new(AtomicBool::new(false));
    let entered_flag = entered.clone();
    let err = dispatch(Some(dead_permit), async move {
        entered_flag.store(true, Ordering::SeqCst);
        Ok::<_, ActrError>(())
    })
    .await
    .unwrap_err();
    assert!(matches!(err, ActrError::PermissionDenied(_)));
    assert!(!entered.load(Ordering::SeqCst));

    // Mid-execution channel death rejects before returning the reply.
    let (mid_permit, _, mid_live) = fixture(None);
    let err = dispatch(Some(mid_permit), async move {
        mid_live.store(false, Ordering::SeqCst);
        Ok::<_, ActrError>("must-not-return")
    })
    .await
    .unwrap_err();
    assert!(matches!(err, ActrError::PermissionDenied(_)));

    // Mid-execution expiry rejects before returning the reply.
    let (expiring_permit, _, _) = fixture(None);
    let state = expiring_permit.state.clone();
    let err = dispatch(Some(expiring_permit), async move {
        state.write().unwrap().as_mut().unwrap().not_after_ms = now_ms();
        Ok::<_, ActrError>("must-not-return")
    })
    .await
    .unwrap_err();
    assert!(matches!(err, ActrError::PermissionDenied(_)));
}

#[test]
fn authority_id_ignores_admission_rotation_but_detects_lease_change() {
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

    let mut new_lease = claims_b.clone();
    new_lease.lease_generation += 1;
    assert_ne!(authority_id(&claims_a), authority_id(&new_lease));
}

#[test]
fn inbound_permit_accepts_in_channel_rotation_and_rejects_unrelated_or_path_rotated_channel() {
    let mut initial = crate::transport::secure_channel::test_context(1);
    initial.transport_kind = "webrtc".into();
    initial.channel_id = "rtc:gen-1".into();
    let cell = crate::transport::SecureCell::new_verified(initial.clone());

    let mut rotated = initial.clone();
    rotated.channel_generation = 2;
    rotated.channel_id = "rtc:gen-2".into();
    rotated.handshake_hash = vec![51; 32];
    rotated.transcript_digest = vec![52; 32];
    rotated.peer_credential_expires_at_epoch_secs += 300;
    assert!(cell.publish_in_channel_rotation(rotated));

    let cell_for_live = cell.clone();
    let permit = InboundPermit::for_test(RpcPin {
        channel: Arc::new(initial),
        not_after_ms: now_ms() + 60_000,
    })
    .with_live_channel(Arc::new(move || cell_for_live.verified_peer()));
    assert!(permit.current_pin().is_some());

    // Unrelated channel generation is rejected.
    let unrelated = Arc::new(crate::transport::secure_channel::test_context(9));
    let unrelated_permit = permit
        .clone()
        .with_live_channel(Arc::new(move || Some(unrelated.clone())));
    assert!(unrelated_permit.current_pin().is_none());

    // ICE path rotation invalidates prior lineage immediately.
    cell.rotate_path(1, 2);
    assert!(permit.current_pin().is_none());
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

fn test_verifier_config() -> actr_protocol::verifier::RealmVerifier {
    let signer = ed25519_dalek::SigningKey::from_bytes(&[9; 32]);
    actr_protocol::verifier::RealmVerifier {
        url: "https://verifier.example.test/verifier/v1".into(),
        public_key: hex::encode(signer.verifying_key().to_bytes()),
        policy_digest: "ab".repeat(32),
    }
}

#[test]
fn rpc_authorization_policy_gates_only_measured_types() {
    let peer = ActrId {
        realm: "realm.test".into(),
        serial_number: 1,
    };
    let env = RpcEnvelope::default();
    let config = test_verifier_config();
    let measured_type = actr_protocol::ActrType {
        publisher: "acme.test".into(),
        name: "measured".into(),
        version: "1.0.0".into(),
    };
    let ordinary_type = actr_protocol::ActrType {
        publisher: "acme.test".into(),
        name: "ordinary".into(),
        version: "1.0.0".into(),
    };
    let mut measured_channel = crate::transport::secure_channel::test_context(1);
    measured_channel.peer_actr_type = measured_type.clone();
    let mut ordinary_channel = crate::transport::secure_channel::test_context(2);
    ordinary_channel.peer_actr_type = ordinary_type.clone();

    // Unbound authority fails closed for every check.
    let unbound = RpcAuthority::default();
    assert!(unbound.requires_authorization(&peer, &env));
    assert!(unbound.requires_outbound_authorization(&peer, &env, &measured_channel));
    assert!(unbound.requires_outbound_authorization(&peer, &env, &ordinary_channel));
    assert!(unbound.requires_inbound_authorization(&peer, &env, &measured_type));
    assert!(unbound.requires_inbound_authorization(&peer, &env, &ordinary_type));

    // Legacy binding deserialized without new fields fails closed.
    let legacy: actr_protocol::verifier::VerifierBinding =
        serde_json::from_value(serde_json::json!({
            "url": config.url,
            "public_key": config.public_key,
            "policy_digest": config.policy_digest,
            "profile_sequence": 1,
        }))
        .unwrap();
    let legacy_auth = bound_authority(legacy);
    assert!(legacy_auth.requires_authorization(&peer, &env));
    assert!(legacy_auth.requires_outbound_authorization(&peer, &env, &measured_channel));
    assert!(legacy_auth.requires_outbound_authorization(&peer, &env, &ordinary_channel));
    assert!(legacy_auth.requires_inbound_authorization(&peer, &env, &measured_type));
    assert!(legacy_auth.requires_inbound_authorization(&peer, &env, &ordinary_type));

    // Ordinary profile requires no RPC authorization anywhere.
    let ordinary = actr_protocol::verifier::VerifierBinding {
        config: config.clone(),
        profile_sequence: 1,
        allow_unbound_streams: true,
        measured_rpc_types: vec![],
    };
    let ordinary_client = Client::new(ordinary.clone()).unwrap();
    assert!(!ordinary_client.requires_rpc_authorization());
    let ordinary_auth = bound_authority(ordinary);
    assert!(!ordinary_auth.requires_authorization(&peer, &env));
    assert!(!ordinary_auth.requires_outbound_authorization(&peer, &env, &measured_channel));
    assert!(!ordinary_auth.requires_outbound_authorization(&peer, &env, &ordinary_channel));
    assert!(!ordinary_auth.requires_inbound_authorization(&peer, &env, &measured_type));
    assert!(!ordinary_auth.requires_inbound_authorization(&peer, &env, &ordinary_type));

    // Mixed profile requires RPC authorization ONLY for measured_rpc_types.
    let mixed = actr_protocol::verifier::VerifierBinding {
        config,
        profile_sequence: 1,
        allow_unbound_streams: false,
        measured_rpc_types: vec![measured_type.to_string_repr()],
    };
    let mixed_client = Client::new(mixed.clone()).unwrap();
    assert!(mixed_client.requires_rpc_authorization());
    let mixed_auth = bound_authority(mixed);
    assert!(mixed_auth.requires_authorization(&peer, &env));
    assert!(mixed_auth.requires_outbound_authorization(&peer, &env, &measured_channel));
    assert!(!mixed_auth.requires_outbound_authorization(&peer, &env, &ordinary_channel));
    assert!(mixed_auth.requires_inbound_authorization(&peer, &env, &measured_type));
    assert!(!mixed_auth.requires_inbound_authorization(&peer, &env, &ordinary_type));
}

#[test]
fn unbound_stream_policy_fails_closed_for_unbound_legacy_and_mixed_profiles() {
    let peer = ActrId {
        realm: "realm.test".into(),
        serial_number: 1,
    };
    let config = test_verifier_config();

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
        measured_rpc_types: vec![],
    };
    assert!(bound_authority(ordinary).allows_unbound_stream(&peer));

    // Profile with measured_rpc fails closed for unbound streams.
    let mixed = actr_protocol::verifier::VerifierBinding {
        config,
        profile_sequence: 1,
        allow_unbound_streams: false,
        measured_rpc_types: vec!["acme.test/measured@1.0.0".into()],
    };
    assert!(!bound_authority(mixed).allows_unbound_stream(&peer));
}
