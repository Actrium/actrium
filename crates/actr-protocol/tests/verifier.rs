use actr_protocol::verifier::*;
use ed25519_dalek::{Signer as _, SigningKey};
use serde_json::Value;

#[test]
fn precheck_digests_match_the_wire_vectors() {
    let input: Value =
        serde_json::from_str(include_str!("fixtures/verifier-state-v1.json")).unwrap();
    let state = ActrStateRef {
        actr_id: input["actr_id"].as_str().unwrap().into(),
        principal_id: input["principal_id"].as_str().unwrap().into(),
        revision: input["revision"].as_str().unwrap().parse().unwrap(),
        ..Default::default()
    };
    let bytes = |value: &Value| hex::decode(value.as_str().unwrap()).unwrap().into();
    let workload = WorkloadFacts {
        profile: input["workload"]["profile"].as_str().unwrap().into(),
        artifact_digest: bytes(&input["workload"]["artifact_digest"]),
        ..Default::default()
    };
    let mut caps = CapabilityFacts {
        catalog_digest: Some(bytes(&input["capabilities"]["catalog_digest"])),
        requested_capabilities: vec![RequestedCapability {
            // The original published digest vector uses the legacy spelling.
            capability_id: input["capabilities"]["requested_capabilities"][0]["capability_id"]
                .as_str()
                .unwrap()
                .into(),
            optional_request: false,
        }],
        ..Default::default()
    };
    let host = HostFacts {
        host_build_digest: Some(bytes(&input["host"]["host_build_digest"])),
        isolation_profile: input["host"]["isolation_profile"].as_str().unwrap().into(),
        ..Default::default()
    };
    let digest = state_digest(1, &state, &workload, &caps, &host).unwrap();
    assert_eq!(
        hex::encode(digest),
        "d14a57863bfc79657d6f6d793d188eece2708c5d89389d61840bd17d87cbcf67"
    );
    caps.requested_capabilities[0].capability_id = "net.https".into();
    assert_ne!(
        state_digest(1, &state, &workload, &caps, &host).unwrap(),
        digest
    );
    caps.requested_capabilities
        .push(caps.requested_capabilities[0].clone());
    assert!(state_digest(1, &state, &workload, &caps, &host).is_err());

    let mut policy =
        PrecheckPolicy::parse(include_bytes!("fixtures/verifier-policy-v1.json")).unwrap();
    let digest = policy.digest();
    assert_eq!(
        hex::encode(digest),
        "32cc5b1aeac18435733d776a71fe6ac9c0c0883cfec051cdf4c32fb82f5696b9"
    );
    policy.host_catalogs.reverse();
    assert_eq!(policy.digest(), digest);
    policy.assurance_ttl_ms = "300001".into();
    assert_ne!(policy.digest(), digest);
    assert!(
        PrecheckPolicy::parse(
            br#"{"assurance_ttl_ms":"1","assurance_ttl_ms":"2","host_catalogs":[]}"#
        )
        .is_err()
    );
}

fn fixture() -> (RealmVerifier, SigningKey) {
    let signer = SigningKey::from_bytes(&[42; 32]);
    let config = RealmVerifier {
        url: "https://loran.example.test/verifier/v1".into(),
        public_key: hex::encode(signer.verifying_key().to_bytes()),
        policy_digest: "ab".repeat(32),
    };
    (config, signer)
}

#[test]
fn rejects_noncanonical_or_untrusted_verifier_profiles() {
    let (mut config, _) = fixture();
    assert!(config.validate().is_ok());
    for endpoint in [
        "http://loran.example.test/verifier/v1",
        "https://loran.example.test:443/verifier/v1",
        "https://loran.example.test/verifier/v1/",
        "https://loran.example.test/verifier/../v1",
        "https://user@loran.example.test/verifier/v1",
        "https://loran.example.test/verifier/v1?other=1",
        "https://loran.example.test/verifier/v1#fragment",
        "https://loran.example.test/%2e%2e/v1",
    ] {
        config.url = endpoint.into();
        assert!(config.validate().is_err(), "{endpoint}");
    }
    config.url = "https://loran.example.test:8443/verifier/v1".into();
    assert!(config.validate().is_ok());
    config.public_key = "00".repeat(32);
    assert!(config.validate().is_err());
}

#[test]
fn verifies_both_signatures_and_binds_the_application_to_current_members() {
    let (config, signer) = fixture();
    let ids = ["1.realm@example.com", "2.realm@example.com"];
    let node = |id: &str, result, not_after| {
        let claims = AssuranceClaims {
            layout_version: 1,
            policy_digest: config.policy_bytes().unwrap().to_vec().into(),
            subject: Some(ActrStateRef {
                actr_id: id.into(),
                principal_id: "ac".repeat(32),
                revision: 1,
                actr_state_digest: vec![1; 32].into(),
            }),
            result,
            findings: Vec::new(),
            issued_at_ms: 10_050,
            not_after_ms: not_after,
        };
        let input = actr_assurance_input(&claims).unwrap();
        ActrAssurance {
            claims: Some(claims),
            signature: signer.sign(&input).to_bytes().to_vec().into(),
        }
    };
    let front = node(ids[0], AssuranceResult::Controlled as i32, 10_200);
    let service = node(ids[1], AssuranceResult::Uncontrolled as i32, 10_300);
    let claim = ApplicationAssuranceClaims {
        realm: "realm@example.com".into(),
        profile_sequence: 3,
        front_actr_id: ids[0].into(),
        service_actr_id: ids[1].into(),
        policy_digest: config.policy_bytes().unwrap().to_vec().into(),
        members: [&front, &service]
            .into_iter()
            .map(|node| {
                let state = node.claims.as_ref().unwrap().subject.as_ref().unwrap();
                ApplicationAssuranceMember {
                    actr_id: state.actr_id.clone(),
                    actr_state_digest: state.actr_state_digest.clone(),
                    actr_assurance_signature: node.signature.clone(),
                }
            })
            .collect(),
        result: AssuranceResult::Uncontrolled as i32,
        issued_at_ms: 10_100,
        not_after_ms: 10_200,
    };
    let sign = |claims: ApplicationAssuranceClaims| {
        let input = application_assurance_input(&claims).unwrap();
        ApplicationAssurance {
            claims: Some(claims),
            signature: signer.sign(&input).to_bytes().to_vec().into(),
        }
    };
    let binding = VerifierBinding {
        config,
        profile_sequence: 3,
    };
    let verify = |app: &ApplicationAssurance, front: &ActrAssurance, now| {
        verify_application_assurance(&binding, app, ids[0], ids[1], front, &service, now).is_ok()
    };
    let app = sign(claim.clone());
    assert!(verify(&app, &front, 10_101));
    assert!(verify(&app, &front, 10_099));
    assert!(verify(&app, &front, 9_100));
    assert!(!verify(&app, &front, 9_099));
    assert!(!verify(&app, &front, 10_200));
    assert!(verify_actr_assurance(&binding.config, &front, ids[0], 9_050).is_ok());
    assert!(verify_actr_assurance(&binding.config, &front, ids[0], 9_049).is_err());
    assert!(verify_actr_assurance(&binding.config, &front, ids[0], 10_200).is_err());
    let mut tampered = app.clone();
    tampered.signature = vec![1; 64].into();
    assert!(!verify(&tampered, &front, 10_101));
    let mut tampered_node = front.clone();
    tampered_node.claims.as_mut().unwrap().not_after_ms = 10_500;
    assert!(!verify(&app, &tampered_node, 10_101));
    let mut old_profile = claim.clone();
    old_profile.profile_sequence = 2;
    assert!(!verify(&sign(old_profile), &front, 10_101));
    let mut wrong_result = claim.clone();
    wrong_result.result = AssuranceResult::Controlled as i32;
    assert!(!verify(&sign(wrong_result), &front, 10_101));
    let mut wrong_expiry = claim;
    wrong_expiry.not_after_ms = 10_201;
    assert!(!verify(&sign(wrong_expiry), &front, 10_101));
}
