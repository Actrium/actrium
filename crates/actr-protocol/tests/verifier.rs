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
        "ca46f2ea4d74d97e9d58b3ca81f60f780c42d426c0f6d9cc690f8f4023778006"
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
        config: config.clone(),
        profile_sequence: 3,
        allow_unbound_streams: false,
        measured_rpc_types: Vec::new(),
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
    let mut wrong_expiry = claim.clone();
    wrong_expiry.not_after_ms = 10_201;
    assert!(!verify(&sign(wrong_expiry), &front, 10_101));

    // Weakest-result aggregation across deep green (CONTROLLED), light green
    // (PRECHECK_CONTROLLED), UNKNOWN and UNCONTROLLED. Note that
    // PRECHECK_CONTROLLED has wire value 4 > UNCONTROLLED (3), so wire-value
    // `.max()` would produce the wrong answer.
    let precheck_front = node(ids[0], AssuranceResult::PrecheckControlled as i32, 10_200);
    let controlled_service = node(ids[1], AssuranceResult::Controlled as i32, 10_300);
    let make_app =
        |front_node: &ActrAssurance, service_node: &ActrAssurance, result: AssuranceResult| {
            let claims = ApplicationAssuranceClaims {
                realm: "realm@example.com".into(),
                profile_sequence: 3,
                front_actr_id: ids[0].into(),
                service_actr_id: ids[1].into(),
                policy_digest: binding.config.policy_bytes().unwrap().to_vec().into(),
                members: [front_node, service_node]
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
                result: result as i32,
                issued_at_ms: 10_100,
                not_after_ms: 10_200,
            };
            sign(claims)
        };
    // CONTROLLED + PRECHECK_CONTROLLED => PRECHECK_CONTROLLED (never CONTROLLED)
    assert!(
        verify_application_assurance(
            &binding,
            &make_app(
                &precheck_front,
                &controlled_service,
                AssuranceResult::PrecheckControlled
            ),
            ids[0],
            ids[1],
            &precheck_front,
            &controlled_service,
            10_101,
        )
        .is_ok()
    );
    assert!(
        verify_application_assurance(
            &binding,
            &make_app(
                &precheck_front,
                &controlled_service,
                AssuranceResult::Controlled
            ),
            ids[0],
            ids[1],
            &precheck_front,
            &controlled_service,
            10_101,
        )
        .is_err()
    );
    // PRECHECK_CONTROLLED + UNCONTROLLED => UNCONTROLLED (never PRECHECK_CONTROLLED)
    assert!(
        verify_application_assurance(
            &binding,
            &make_app(&precheck_front, &service, AssuranceResult::Uncontrolled),
            ids[0],
            ids[1],
            &precheck_front,
            &service,
            10_101,
        )
        .is_ok()
    );
    assert!(
        verify_application_assurance(
            &binding,
            &make_app(
                &precheck_front,
                &service,
                AssuranceResult::PrecheckControlled
            ),
            ids[0],
            ids[1],
            &precheck_front,
            &service,
            10_101,
        )
        .is_err()
    );
    // PRECHECK_CONTROLLED + UNKNOWN => UNKNOWN
    let unknown_service = node(ids[1], AssuranceResult::Unknown as i32, 10_300);
    assert!(
        verify_application_assurance(
            &binding,
            &make_app(&precheck_front, &unknown_service, AssuranceResult::Unknown),
            ids[0],
            ids[1],
            &precheck_front,
            &unknown_service,
            10_101,
        )
        .is_ok()
    );
    assert!(
        verify_application_assurance(
            &binding,
            &make_app(
                &precheck_front,
                &unknown_service,
                AssuranceResult::PrecheckControlled
            ),
            ids[0],
            ids[1],
            &precheck_front,
            &unknown_service,
            10_101,
        )
        .is_err()
    );
}

#[test]
fn weaker_result_orders_deep_green_light_green_unknown_and_red() {
    use AssuranceResult::*;
    let order = [Controlled, PrecheckControlled, Unknown, Uncontrolled];
    for (i, a) in order.iter().enumerate() {
        for (j, b) in order.iter().enumerate() {
            let expected = order[i.max(j)];
            assert_eq!(weaker_result(*a, *b), expected, "{a:?} vs {b:?}");
            assert_eq!(
                weaker_result_value(*a as i32, *b as i32).unwrap(),
                expected as i32
            );
        }
    }
    assert!(weaker_result_value(Unspecified as i32, Controlled as i32).is_err());
}

#[test]
fn policy_evaluate_separates_verified_controlled_precheck_controlled_and_unverified_package() {
    for (profile, isolation) in [
        (WASM_PROFILE, "wasm"),
        (KEEL_PROFILE, "keel-guest"),
        (OCI_PROFILE, "oci"),
    ] {
        check_package_policy(profile, isolation);
    }
}

fn check_package_policy(profile: &str, isolation: &str) {
    let manifest = HostManifest {
        workload_profile: profile.into(),
        catalog: HostCapabilityCatalog {
            capabilities: [("actr.receive".into(), true), ("net.https".into(), true)].into(),
            aliases: Default::default(),
            components: vec![],
        },
    };
    let policy = PrecheckPolicy {
        assurance_ttl_ms: "30000".into(),
        host_catalogs: vec![HostPolicy {
            workload_profile: profile.into(),
            catalog_digest: hex::encode(manifest.catalog_digest()),
            capability_classes: [
                ("actr.receive".into(), CapabilityClass::NoEgress),
                ("net.https".into(), CapabilityClass::PossibleEgress),
            ]
            .into(),
        }],
    };
    let loaded = LoadedPolicy::new(&policy, vec![manifest.clone()]).unwrap();
    let make_evidence = |capability: &str| SubmitActrStateEvidenceRequest {
        layout_version: LAYOUT_VERSION,
        workload: Some(WorkloadFacts {
            profile: profile.into(),
            artifact_digest: vec![7; 32].into(),
            ..Default::default()
        }),
        capabilities: Some(CapabilityFacts {
            catalog_digest: Some(manifest.catalog_digest().to_vec().into()),
            requested_capabilities: vec![RequestedCapability {
                capability_id: capability.into(),
                optional_request: false,
            }],
            components: vec![],
        }),
        host: Some(HostFacts {
            host_build_digest: None,
            isolation_profile: isolation.into(),
            debug_enabled: None,
        }),
        ..Default::default()
    };

    let clean = make_evidence("actr.receive");
    // Verified package + verified Host => CONTROLLED (deep green)
    let (result, findings) = loaded.evaluate(&clean, true, true);
    assert_eq!(result, AssuranceResult::Controlled);
    assert!(findings.is_empty());

    // Verified package + unverified Host => PRECHECK_CONTROLLED (light green)
    let (result, findings) = loaded.evaluate(&clean, true, false);
    assert_eq!(result, AssuranceResult::PrecheckControlled);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].code, "UNVERIFIED_HOST_EVIDENCE");
    assert_eq!(
        findings[0].result,
        AssuranceResult::PrecheckControlled as i32
    );

    // Unverified package + clean declarations => UNKNOWN (never green)
    for host_verified in [false, true] {
        let (result, findings) = loaded.evaluate(&clean, false, host_verified);
        assert_eq!(result, AssuranceResult::Unknown);
        assert!(
            findings
                .iter()
                .any(|f| f.code == "UNVERIFIED_PACKAGE_ARTIFACT")
        );
    }

    let (result, findings) = loaded.evaluate(&make_evidence("net.https"), true, false);
    assert_eq!(result, AssuranceResult::Uncontrolled);
    assert_eq!(findings[0].code, "POSSIBLE_EGRESS");
    let (result, findings) = loaded.evaluate(&make_evidence("actr.stream.send"), true, false);
    assert_eq!(result, AssuranceResult::Unknown);
    assert_eq!(findings[0].code, "UNCLASSIFIED_CAPABILITY");

    // Unverified package + red capability => UNCONTROLLED (red still wins)
    let red = make_evidence("net.https");
    let (result, findings) = loaded.evaluate(&red, false, false);
    assert_eq!(result, AssuranceResult::Uncontrolled);
    assert!(findings.iter().any(|f| f.code == "POSSIBLE_EGRESS"));
    assert!(
        findings
            .iter()
            .any(|f| f.code == "UNVERIFIED_PACKAGE_ARTIFACT")
    );

    // V1 clients can still sign the legacy field. It does not select a policy.
    let mut legacy = clean.clone();
    legacy.host.as_mut().unwrap().host_build_digest = Some(vec![0x42; 32].into());
    assert_eq!(
        loaded.evaluate(&legacy, true, false).0,
        AssuranceResult::PrecheckControlled
    );
    assert!(
        loaded
            .catalog(profile, &manifest.catalog_digest())
            .is_some()
    );
    assert!(
        loaded
            .catalog(NATIVE_PROFILE, &manifest.catalog_digest())
            .is_none()
    );

    for digest in [None, Some(vec![0; 32].into())] {
        legacy.capabilities.as_mut().unwrap().catalog_digest = digest;
        assert_eq!(
            loaded.evaluate(&legacy, true, false).0,
            AssuranceResult::Unknown
        );
    }
    let mut changed = manifest.clone();
    changed.catalog.capabilities.insert("new".into(), true);
    assert!(LoadedPolicy::new(&policy, vec![changed]).is_err());
    let mut duplicate = policy.clone();
    duplicate
        .host_catalogs
        .push(policy.host_catalogs[0].clone());
    assert!(LoadedPolicy::new(&duplicate, vec![manifest]).is_err());
}

#[test]
fn obsolete_build_rules_are_rejected_instead_of_silently_relaxed() {
    let mut policy: Value =
        serde_json::from_str(include_str!("fixtures/verifier-policy-v1.json")).unwrap();
    for selector in ["*".to_owned(), "11".repeat(32)] {
        policy["host_catalogs"][0]["host_build_digest"] = selector.into();
        assert!(PrecheckPolicy::parse(&serde_json::to_vec(&policy).unwrap()).is_err());
    }
}

#[test]
fn keel_components_must_match_the_reported_host_catalog() {
    let manifest = HostManifest {
        workload_profile: KEEL_PROFILE.into(),
        catalog: HostCapabilityCatalog {
            capabilities: [
                ("service.call".into(), true),
                ("host:clipboard.write".into(), true),
            ]
            .into(),
            aliases: Default::default(),
            components: vec!["Text".into()],
        },
    };
    let policy = PrecheckPolicy {
        assurance_ttl_ms: "30000".into(),
        host_catalogs: vec![HostPolicy {
            workload_profile: KEEL_PROFILE.into(),
            catalog_digest: hex::encode(manifest.catalog_digest()),
            capability_classes: [
                ("service.call".into(), CapabilityClass::NoEgress),
                (
                    "host:clipboard.write".into(),
                    CapabilityClass::PossibleEgress,
                ),
            ]
            .into(),
        }],
    };
    let loaded = LoadedPolicy::new(&policy, vec![manifest.clone()]).unwrap();
    // Supply a valid catalog digest even for components Hyper would normally reject.
    let evaluate = |components: &[&str], capability: &str| {
        let evidence = SubmitActrStateEvidenceRequest {
            workload: Some(WorkloadFacts {
                profile: KEEL_PROFILE.into(),
                ..Default::default()
            }),
            host: Some(HostFacts {
                host_build_digest: None,
                ..Default::default()
            }),
            capabilities: Some(CapabilityFacts {
                catalog_digest: Some(manifest.catalog_digest().to_vec().into()),
                components: components.iter().map(|s| (*s).into()).collect(),
                requested_capabilities: vec![RequestedCapability {
                    capability_id: capability.into(),
                    optional_request: false,
                }],
            }),
            ..Default::default()
        };
        loaded.evaluate(&evidence, true, false)
    };

    assert_eq!(
        evaluate(&["Text"], "service.call").0,
        AssuranceResult::PrecheckControlled
    );
    for components in [&["Svg"][..], &["Text", "Svg"]] {
        let (result, findings) = evaluate(components, "service.call");
        assert_eq!(result, AssuranceResult::Unknown);
        assert!(findings.iter().any(|f| f.code == "UNKNOWN_HOST_COMPONENT"));
    }
    let (result, findings) = evaluate(&["Svg"], "host:clipboard.write");
    assert_eq!(result, AssuranceResult::Uncontrolled);
    assert!(findings.iter().any(|f| f.code == "POSSIBLE_EGRESS"));
    assert!(findings.iter().any(|f| f.code == "UNKNOWN_HOST_COMPONENT"));
}

#[test]
fn verifier_binding_defaults_fail_closed_and_projects_profile_stream_policy() {
    use actr_protocol::ActrType;
    use actr_protocol::app_profile::AppProfile;

    let (config, _) = fixture();
    let measured_type = ActrType::from_program_identity("notes.example/team-notes@1.4.2").unwrap();
    let ordinary_type = ActrType::from_program_identity("notes.example/helper@1.0.0").unwrap();
    let front_type =
        ActrType::from_program_identity("notes.example/team-notes-front@1.4.2").unwrap();

    // Deserializing legacy VerifierBinding without the new fields fails closed.
    let legacy_json = serde_json::json!({
        "url": config.url,
        "public_key": config.public_key,
        "policy_digest": config.policy_digest,
        "profile_sequence": 7,
    });
    let legacy: VerifierBinding = serde_json::from_value(legacy_json).unwrap();
    assert!(!legacy.allow_unbound_streams);
    assert!(legacy.measured_rpc_types.is_empty());
    assert!(legacy.requires_rpc_authorization());
    assert!(legacy.requires_rpc_authorization_for(&measured_type));
    assert!(legacy.requires_rpc_authorization_for(&ordinary_type));

    // Round-tripping a fail-closed binding omits default fields.
    let encoded = serde_json::to_value(&legacy).unwrap();
    assert!(encoded.get("allow_unbound_streams").is_none());
    assert!(encoded.get("measured_rpc_types").is_none());

    let vectors: Value = serde_json::from_str(include_str!(
        "../../../contracts/actr/test-vectors/app-profile.json"
    ))
    .unwrap();
    let mut doc = vectors["profiles"]["active"]["document"].clone();

    // No verifier in profile => None.
    doc.as_object_mut().unwrap().remove("verifier");
    let no_verifier: AppProfile = serde_json::from_value(doc.clone()).unwrap();
    assert!(VerifierBinding::from_profile(&no_verifier).is_none());

    // Ordinary verifier-enabled profile (no measured_rpc: true) => allow_unbound_streams: true
    // and no RPC authorization required.
    doc["verifier"] = serde_json::to_value(&config).unwrap();
    let ordinary: AppProfile = serde_json::from_value(doc.clone()).unwrap();
    let ordinary_binding = VerifierBinding::from_profile(&ordinary).unwrap();
    assert_eq!(ordinary_binding.profile_sequence, ordinary.sequence);
    assert!(ordinary_binding.allow_unbound_streams);
    assert!(ordinary_binding.measured_rpc_types.is_empty());
    assert!(!ordinary_binding.requires_rpc_authorization());
    assert!(!ordinary_binding.requires_rpc_authorization_for(&measured_type));
    assert!(!ordinary_binding.requires_rpc_authorization_for(&ordinary_type));

    // Mixed profile: fail closed for unbound streams and require RPC authorization ONLY
    // for packages explicitly declaring measured_rpc: true.
    let service_key = doc["primary_package"].as_str().unwrap().to_owned();
    let packages = doc["packages"].as_object_mut().unwrap();
    packages
        .get_mut(&service_key)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("measured_rpc".into(), serde_json::json!(true));
    packages.insert(
        "helper".into(),
        serde_json::json!({
            "href": "https://cdn.notes.example/helper-1.0.0.actr",
            "sha256": "ef".repeat(32),
            "type": "notes.example/helper@1.0.0",
        }),
    );
    let mixed: AppProfile = serde_json::from_value(doc).unwrap();
    let mixed_binding = VerifierBinding::from_profile(&mixed).unwrap();
    assert!(!mixed_binding.allow_unbound_streams);
    assert_eq!(
        mixed_binding.measured_rpc_types,
        vec!["notes.example/team-notes@1.4.2".to_string()]
    );
    assert!(mixed_binding.requires_rpc_authorization());
    assert!(mixed_binding.requires_rpc_authorization_for(&measured_type));
    assert!(!mixed_binding.requires_rpc_authorization_for(&ordinary_type));
    assert!(!mixed_binding.requires_rpc_authorization_for(&front_type));

    let mixed_encoded = serde_json::to_value(&mixed_binding).unwrap();
    assert!(mixed_encoded.get("allow_unbound_streams").is_none());
    assert_eq!(
        mixed_encoded["measured_rpc_types"],
        serde_json::json!(["notes.example/team-notes@1.4.2"])
    );
    let mixed_roundtrip: VerifierBinding = serde_json::from_value(mixed_encoded).unwrap();
    assert_eq!(mixed_roundtrip, mixed_binding);
}
