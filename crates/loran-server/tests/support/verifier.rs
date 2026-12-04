use super::*;
use actr_pack::{ActrPackOptions, ActrPackageManifest, pack_actr_package};
use actr_protocol::{IdentityClaims, realm_profile::RealmProfile, verifier::*};
use ed25519_dalek::{Signer as _, SigningKey};
use reqwest::StatusCode;
use serial_test::serial;
use std::sync::atomic::{AtomicU64, Ordering};

const REALM: &str = "precheck@localhost";
const OTHER_REALM: &str = "other-check@localhost";
const FRONT: &str = "precheck-front";
const SERVICE: &str = "precheck-service";
const PUBLISHER: &str = "example.test";

fn signed_archive(front: bool, signer: &SigningKey) -> Vec<u8> {
    let program = if front { FRONT } else { SERVICE };
    let mut manifest = ActrPackageManifest::from_toml(include_str!(
        "../../../actr-pack/tests/fixtures/registration-v2.toml"
    ))
    .unwrap();
    manifest.actr.publisher = PUBLISHER.into();
    manifest.actr.name = program.into();
    let mut payloads = std::collections::BTreeMap::new();
    if front {
        manifest.workload.profile = KEEL_PROFILE.into();
        manifest.workload.entry = "workload/guest.js".into();
        manifest.workload.keel = Some(actr_pack::actr_package::KeelGuestDescriptor {
            runtime: "js".into(),
            guest_api: KEEL_PROFILE.into(),
            capabilities: None,
            contract: None,
        });
        manifest.host.profile = "actr.host/1".into();
        manifest.files[0].path = manifest.workload.entry.clone();
        manifest.files[0].media_type = "application/javascript".into();
        let mut contract_file = manifest.files[0].clone();
        contract_file.path = "contracts/ping.proto".into();
        contract_file.role = "contract".into();
        contract_file.media_type = "text/x-protobuf".into();
        manifest.files.push(contract_file);
        manifest.dependencies.insert(
            "service".into(),
            actr_pack::actr_package::ActrDependency {
                actr: format!("{PUBLISHER}/{SERVICE}"),
                version: "^1.0.0".into(),
                contract: Some("contracts/ping.proto".into()),
                required: true,
            },
        );
        payloads.insert("contracts/ping.proto".into(), b"syntax = \"proto3\"; package check; message Ping { string text = 1; } service Echo { rpc Ping(Ping) returns (Ping); }".to_vec());
        payloads.insert(
            manifest.workload.entry.clone(),
            b"module.exports = {};".to_vec(),
        );
    } else {
        payloads.insert(
            manifest.workload.entry.clone(),
            include_bytes!("../../../actr-hyper/tests/fixtures/v1_synclift_guest.wasm").to_vec(),
        );
    }
    pack_actr_package(&ActrPackOptions {
        manifest,
        signing_key: signer.clone(),
        payloads,
    })
    .unwrap()
}

fn host(profile: &str, names: &[(&str, bool)]) -> HostManifest {
    let name = if profile == WASM_PROFILE {
        "actr"
    } else {
        "Contents/MacOS/Actrium"
    };
    HostManifest {
        workload_profile: profile.into(),
        artifacts: [(
            name.into(),
            HostArtifact::File {
                sha256: "99".repeat(32),
            },
        )]
        .into(),
        catalog: HostCapabilityCatalog {
            capabilities: names.iter().map(|(id, on)| ((*id).into(), *on)).collect(),
            aliases: Default::default(),
            components: if profile == KEEL_PROFILE {
                vec!["Text".into()]
            } else {
                vec![]
            },
        },
    }
}

#[derive(Clone)]
struct Reporter {
    identity: register_response::RegisterOk,
    key: SigningKey,
    port: u16,
}

impl Reporter {
    async fn register(
        harness: &LoranHarness,
        realm: &str,
        archive: &[u8],
        publisher: &SigningKey,
        label: &str,
    ) -> Self {
        let package = actr_pack::inspect_actr_package(archive).unwrap();
        let kind = ActrType::from_program_identity(&package.manifest.actr_type()).unwrap();
        let key = actr_key(&format!("{}/{}", kind.publisher, kind.name));
        let mut request = RegisterRequest {
            actr_type: kind,
            realm: realm.into(),
            manifest_raw: Some(package.manifest_raw.into()),
            publisher_signature: Some(package.signature_raw.into()),
            signing_public_key: Some(publisher.verifying_key().to_bytes().to_vec().into()),
            auth_mode: Some(RegisterAuthMode::Package as i32),
            ..Default::default()
        };
        sign_actr_key_proof(&mut request, ActrKeyProofOperation::Register, &key);
        let body = request.encode_to_vec();
        let proof = client_proof(
            actr_protocol::realm_membership::ProofOp::Register,
            realm,
            &body,
            label,
        );
        let response = test_http_client()
            .post(format!("{}/issuer/register", harness.base_url()))
            .header("content-type", "application/octet-stream")
            .header("x-actr-client-proof", proof)
            .body(body)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let response = RegisterResponse::decode(response).unwrap();
        let Some(register_response::Result::Success(identity)) = response.result else {
            panic!(
                "Issuer did not register the signed package: {:?}",
                response.result
            );
        };
        Self {
            identity,
            key,
            port: harness.port,
        }
    }

    fn id(&self) -> String {
        self.identity.actr_id.to_string_repr()
    }

    fn wrap(&self, path: &str, payload: impl Message) -> VerifierHttpsRequest {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let credential = self.identity.credential.encode_to_vec();
        let payload = payload.encode_to_vec();
        let expires_at_ms = now_ms() + 30_000 + NEXT.fetch_add(1, Ordering::Relaxed);
        let url = format!("https://localhost:{}{VERIFIER_PATH}{path}", self.port);
        let signature = self
            .key
            .sign(&proof_input(&url, &credential, &payload, expires_at_ms));
        VerifierHttpsRequest {
            actr_credential: credential.into(),
            payload: payload.into(),
            expires_at_ms,
            signature: signature.to_bytes().to_vec().into(),
        }
    }

    async fn post(&self, path: &str, message: VerifierHttpsRequest) -> reqwest::Response {
        test_http_client()
            .post(format!(
                "https://127.0.0.1:{}{VERIFIER_PATH}{path}",
                self.port
            ))
            .header("content-type", CONTENT_TYPE)
            .body(message.encode_to_vec())
            .send()
            .await
            .unwrap()
    }

    fn evidence(
        &self,
        revision: u64,
        archive: &[u8],
        host: &HostManifest,
        rules: &PrecheckPolicy,
        capability: &str,
    ) -> SubmitActrStateEvidenceRequest {
        let claims = IdentityClaims::decode(self.identity.credential.claims.clone()).unwrap();
        let mut evidence = SubmitActrStateEvidenceRequest {
            state: Some(ActrStateRef {
                actr_id: self.id(),
                principal_id: principal_id(&claims.realm, &claims.member),
                revision,
                ..Default::default()
            }),
            policy_digest: rules.digest().to_vec().into(),
            layout_version: LAYOUT_VERSION,
            workload: Some(WorkloadFacts {
                profile: host.workload_profile.clone(),
                artifact_digest: hash_bytes(archive).to_vec().into(),
                ..Default::default()
            }),
            capabilities: Some(CapabilityFacts {
                catalog_digest: Some(host.catalog_digest().to_vec().into()),
                components: vec![],
                requested_capabilities: vec![RequestedCapability {
                    capability_id: capability.into(),
                    optional_request: false,
                }],
            }),
            host: Some(HostFacts {
                host_build_digest: Some(host.build_digest().to_vec().into()),
                isolation_profile: host.workload_profile.clone(),
                debug_enabled: None,
            }),
        };
        refresh_digest(&mut evidence);
        evidence
    }

    async fn submit(&self, evidence: &SubmitActrStateEvidenceRequest) -> ActrAssurance {
        decode::<SubmitActrStateEvidenceResponse>(
            self.post(STATE_PATH, self.wrap(STATE_PATH, evidence.clone()))
                .await,
        )
        .await
        .assurance
        .unwrap()
    }
}

fn refresh_digest(evidence: &mut SubmitActrStateEvidenceRequest) {
    let digest = evidence_digest(evidence).unwrap();
    evidence.state.as_mut().unwrap().actr_state_digest = digest.to_vec().into();
}

async fn decode<T: Message + Default>(response: reqwest::Response) -> T {
    assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
    let status = response.status();
    let body = response.bytes().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    T::decode(body).unwrap()
}

async fn rejected(response: reqwest::Response, status: StatusCode, code: &str) {
    assert_eq!(response.status(), status);
    assert_eq!(response.json::<Value>().await.unwrap()["code"], code);
}

/// Interrupt only the Verifier's Signer connection in this disposable server.
struct SignerLink {
    address: std::net::SocketAddr,
    target: std::sync::Arc<std::sync::atomic::AtomicU16>,
    online: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl SignerLink {
    async fn new() -> Self {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let (online, updates) = tokio::sync::watch::channel(true);
        let target = std::sync::Arc::new(std::sync::atomic::AtomicU16::new(0));
        let port = target.clone();
        let task = tokio::spawn(async move {
            while let Ok((mut inbound, _)) = listener.accept().await {
                let mut updates = updates.clone();
                if !*updates.borrow_and_update() {
                    continue;
                }
                let Ok(mut signer) =
                    tokio::net::TcpStream::connect(("127.0.0.1", port.load(Ordering::Acquire)))
                        .await
                else {
                    continue;
                };
                tokio::spawn(async move {
                    tokio::select! {
                        _ = updates.changed() => {}
                        _ = tokio::io::copy_bidirectional(&mut inbound, &mut signer) => {}
                    }
                });
            }
        });
        Self {
            address,
            target,
            online,
            task,
        }
    }

    fn set_online(&self, online: bool) {
        self.online.send_replace(online);
    }
}

impl Drop for SignerLink {
    fn drop(&mut self) {
        self.set_online(false);
        self.task.abort();
    }
}

#[tokio::test]
#[serial]
async fn verifier_checks_identity_revisions_members_and_signatures_over_https() {
    let key = SigningKey::from_bytes(&[86; 32]);
    let keel = host(
        KEEL_PROFILE,
        &[("service.call", true), ("service.tell", false)],
    );
    let wasm = host(WASM_PROFILE, &[("actr.receive", true), ("net.https", true)]);
    let rules = PrecheckPolicy {
        assurance_ttl_ms: "30000".into(),
        host_catalogs: [&keel, &wasm]
            .into_iter()
            .map(|host| HostPolicy {
                workload_profile: host.workload_profile.clone(),
                host_build_digest: hex::encode(host.build_digest()),
                catalog_digest: hex::encode(host.catalog_digest()),
                capability_classes: host
                    .catalog
                    .capabilities
                    .iter()
                    .map(|(name, implemented)| {
                        (
                            name.clone(),
                            if !*implemented {
                                CapabilityClass::UnimplementedHostCapability
                            } else if name == "net.https" {
                                CapabilityClass::PossibleEgress
                            } else {
                                CapabilityClass::NoEgress
                            },
                        )
                    })
                    .collect(),
            })
            .collect(),
    };
    let front_archive = signed_archive(true, &key);
    let service_archive = signed_archive(false, &key);
    let signer_link = SignerLink::new().await;
    let harness = LoranHarness::start_configured(DEFAULT_TOKEN_TTL, None, false, true, false, None, |dir, config, _| {
        fs::write(dir.join("rules.json"), serde_json::to_vec(&rules).unwrap()).unwrap();
        fs::write(dir.join("keel.json"), serde_json::to_vec(&keel).unwrap()).unwrap();
        fs::write(dir.join("wasm.json"), serde_json::to_vec(&wasm).unwrap()).unwrap();
        let parsed: toml::Value = fs::read_to_string(config).unwrap().parse().unwrap();
        let signer_port = parsed["bind"]["signer"]["port"].as_integer().unwrap() as u16;
        signer_link.target.store(signer_port, Ordering::Release);
        let mut file = fs::OpenOptions::new().append(true).open(config).unwrap();
        writeln!(file, "\n[services.issuer.dependencies.signer]\nendpoint = \"http://{}\"\ntimeout_seconds = 1\nenable_tls = false", signer_link.address).unwrap();
        for (program, archive) in [(FRONT, &front_archive), (SERVICE, &service_archive)] {
            let path = dir.join(format!("{program}.actr"));
            fs::write(&path, archive).unwrap();
            writeln!(file, "\n[[services.packages.artifacts]]\npath = {:?}\npublisher_public_key = {:?}",
                path, base64::engine::general_purpose::STANDARD.encode(key.verifying_key().as_bytes())).unwrap();
        }
        writeln!(file, "\n[services.verifier.realms.\"{REALM}\"]\nrules_file = \"rules.json\"\nhost_manifest_files = [\"keel.json\", \"wasm.json\"]").unwrap();
    }).await;
    let base = harness.base_url();
    let client = test_http_client();
    let archive_path = format!(
        "{base}/actr/packages/artifact?sha256={}",
        hex::encode(hash_bytes(&front_archive))
    );
    let archive = client
        .get(archive_path)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(archive.as_ref(), front_archive.as_slice());
    let release = client
        .get(format!("{base}/actr/packages/releases/{}", "00".repeat(32)))
        .send()
        .await
        .unwrap();
    assert_eq!(release.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        release.json::<Value>().await.unwrap()["error"],
        "Publisher release not found."
    );
    let login: Value = client
        .post(format!("{base}/admin/api/auth/login"))
        .json(&json!({"password":"testpassword123"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = login["token"].as_str().unwrap();
    let selected = |program: &str, archive: &[u8]| {
        let digest = hex::encode(hash_bytes(archive));
        json!({ "href": format!("{base}/actr/packages/artifact?sha256={digest}"),
            "sha256": digest, "type": format!("{PUBLISHER}/{program}@1.0.0") })
    };
    let created = create_provider_realm_with(&client, &base, token, json!({
        "realm": REALM, "front_package":"front", "primary_package":"service", "packages": {
            "front": selected(FRONT, &front_archive), "service": selected(SERVICE, &service_archive),
        }
    })).await;
    let label = "verifier-owner";
    let (status, _) = join(
        &base,
        REALM,
        created["owner_invite"].as_str().unwrap(),
        label,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let front = Reporter::register(&harness, REALM, &front_archive, &key, label).await;
    let service = Reporter::register(&harness, REALM, &service_archive, &key, label).await;
    let descriptor: Value = client
        .get(format!("{base}/.well-known/actr"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let (keys, _) =
        actr_protocol::RealmSigningKeys::accept(&descriptor["realm_signing_keys"], None).unwrap();
    let raw = client
        .get(format!("{base}/actr/realms/localhost/precheck"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let profile = RealmProfile::verify(&raw, REALM, &keys).unwrap();
    let config = profile.verifier.unwrap();
    assert_eq!(config.policy_bytes().unwrap(), rules.digest());
    let binding = VerifierBinding {
        config: config.clone(),
        profile_sequence: profile.sequence,
    };

    let front_evidence = front.evidence(1, &front_archive, &keel, &rules, "service.call");
    let mut service_evidence = service.evidence(1, &service_archive, &wasm, &rules, "actr.receive");
    let front_ok = front.submit(&front_evidence).await;
    let mut request = GetApplicationAssuranceRequest {
        policy_digest: rules.digest().to_vec().into(),
        service_actr_id: Some(service.id()),
        profile_sequence: profile.sequence,
        ..Default::default()
    };
    async fn batch(
        front: &Reporter,
        request: &GetApplicationAssuranceRequest,
    ) -> GetApplicationAssuranceResponse {
        decode(
            front
                .post(
                    APPLICATION_PATH,
                    front.wrap(APPLICATION_PATH, request.clone()),
                )
                .await,
        )
        .await
    }
    let partial = batch(&front, &request).await;
    use get_application_assurance_response::ApplicationOutcome::*;
    assert!(
        matches!(partial.application_outcome, Some(ApplicationUnavailableCode(code)) if code == "MEMBER_ASSURANCE_UNAVAILABLE")
    );
    assert!(partial.actrs.iter().any(|row| matches!(
        row.outcome,
        Some(actr_assurance_item::Outcome::Assurance(_))
    )));
    let service_ok = service.submit(&service_evidence).await;
    let green = batch(&front, &request).await;
    let Some(Application(app)) = green.application_outcome else {
        panic!("{green:?}")
    };
    let claims = verify_application_assurance(
        &binding,
        &app,
        &front.id(),
        &service.id(),
        &front_ok,
        &service_ok,
        now_ms(),
    )
    .unwrap();
    assert_eq!(claims.result, AssuranceResult::Controlled as i32);
    assert_eq!(
        claims.not_after_ms,
        front_ok
            .claims
            .as_ref()
            .unwrap()
            .not_after_ms
            .min(service_ok.claims.as_ref().unwrap().not_after_ms)
    );

    let original = service_evidence.clone();
    let replay = service.wrap(STATE_PATH, original.clone());
    let duplicate = service.post(STATE_PATH, replay.clone()).await;
    assert_eq!(
        decode::<SubmitActrStateEvidenceResponse>(duplicate)
            .await
            .assurance
            .unwrap(),
        service_ok
    );
    rejected(
        service.post(STATE_PATH, replay).await,
        StatusCode::UNAUTHORIZED,
        "UNAUTHENTICATED",
    )
    .await;
    let mut forged = service.wrap(STATE_PATH, original.clone());
    forged.signature = vec![0; 64].into();
    rejected(
        service.post(STATE_PATH, forged).await,
        StatusCode::UNAUTHORIZED,
        "UNAUTHENTICATED",
    )
    .await;
    rejected(
        service
            .post(STATE_PATH, service.wrap(STATE_PATH, front_evidence.clone()))
            .await,
        StatusCode::FORBIDDEN,
        "PERMISSION_DENIED",
    )
    .await;

    service_evidence
        .capabilities
        .as_mut()
        .unwrap()
        .requested_capabilities[0]
        .capability_id = "net.https".into();
    refresh_digest(&mut service_evidence);
    rejected(
        service
            .post(
                STATE_PATH,
                service.wrap(STATE_PATH, service_evidence.clone()),
            )
            .await,
        StatusCode::BAD_REQUEST,
        "EVIDENCE_INVALID",
    )
    .await;
    service_evidence.state.as_mut().unwrap().revision += 1;
    refresh_digest(&mut service_evidence);
    let red = service.submit(&service_evidence).await;
    let result = batch(&front, &request).await;
    let Some(Application(app)) = result.application_outcome else {
        panic!("{result:?}")
    };
    let claims = verify_application_assurance(
        &binding,
        &app,
        &front.id(),
        &service.id(),
        &front_ok,
        &red,
        now_ms(),
    )
    .unwrap();
    assert_eq!(claims.result, AssuranceResult::Uncontrolled as i32);
    assert_eq!(red.claims.unwrap().findings[0].code, "POSSIBLE_EGRESS");
    rejected(
        service
            .post(STATE_PATH, service.wrap(STATE_PATH, original.clone()))
            .await,
        StatusCode::CONFLICT,
        "STATE_CHANGED",
    )
    .await;

    let mut pending = service_evidence.clone();
    pending.state.as_mut().unwrap().revision += 1;
    refresh_digest(&mut pending);
    signer_link.set_online(false);
    rejected(
        service
            .post(STATE_PATH, service.wrap(STATE_PATH, pending.clone()))
            .await,
        StatusCode::SERVICE_UNAVAILABLE,
        "VERIFIER_UNAVAILABLE",
    )
    .await;
    let result = batch(&front, &request).await;
    assert!(
        matches!(result.application_outcome, Some(ApplicationUnavailableCode(code)) if code == "MEMBER_ASSURANCE_UNAVAILABLE")
    );
    assert!(result.actrs.iter().any(|row| matches!(&row.outcome,
        Some(actr_assurance_item::Outcome::UnavailableCode(code)) if code == "ASSURANCE_PENDING")));
    signer_link.set_online(true);
    let recovered = service.submit(&pending).await;
    assert_eq!(
        recovered.claims.unwrap().subject.as_ref().unwrap().revision,
        3
    );
    service_evidence = pending;

    let detail = GetActrAssuranceRequest {
        actr_id: service.id(),
        policy_digest: request.policy_digest.clone(),
        include_state_data: true,
        expected_state_digest: Some(
            service_evidence
                .state
                .as_ref()
                .unwrap()
                .actr_state_digest
                .clone(),
        ),
    };
    let detail: GetActrAssuranceResponse = decode(
        front
            .post(ASSURANCE_PATH, front.wrap(ASSURANCE_PATH, detail))
            .await,
    )
    .await;
    assert_eq!(detail.layout_version, Some(LAYOUT_VERSION));
    assert_eq!(
        detail.capabilities.unwrap().requested_capabilities[0].capability_id,
        "net.https"
    );
    let nonexistent = format!("9.{OTHER_REALM}");
    let foreign = GetApplicationAssuranceRequest {
        service_actr_id: Some(nonexistent),
        ..request.clone()
    };
    rejected(
        front
            .post(APPLICATION_PATH, front.wrap(APPLICATION_PATH, foreign))
            .await,
        StatusCode::FORBIDDEN,
        "PERMISSION_DENIED",
    )
    .await;
    let stale = GetApplicationAssuranceRequest {
        profile_sequence: request.profile_sequence - 1,
        ..request.clone()
    };
    rejected(
        front
            .post(APPLICATION_PATH, front.wrap(APPLICATION_PATH, stale))
            .await,
        StatusCode::CONFLICT,
        "STATE_CHANGED",
    )
    .await;
    rejected(
        service
            .post(
                APPLICATION_PATH,
                service.wrap(APPLICATION_PATH, request.clone()),
            )
            .await,
        StatusCode::FORBIDDEN,
        "PERMISSION_DENIED",
    )
    .await;
    request.service_actr_id = None;
    assert!(
        matches!(batch(&front, &request).await.application_outcome, Some(ApplicationUnavailableCode(code)) if code == "MEMBERS_UNCONFIRMED")
    );

    use actr_protocol::realm_membership::{MembershipOp, Role};
    let mut invite = membership_request(MembershipOp::CreateInvite, REALM);
    invite.role = Some(Role::Viewer);
    invite.invite_expires_at = Some((chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339());
    let (status, invite) = membership(&base, invite, label).await;
    assert_eq!(status, StatusCode::OK);
    let viewer_label = "verifier-viewer";
    let (status, viewer) = join(
        &base,
        REALM,
        invite["invite"].as_str().unwrap(),
        viewer_label,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let viewer_front =
        Reporter::register(&harness, REALM, &front_archive, &key, viewer_label).await;
    let find_service = GetActrAssuranceRequest {
        actr_id: service.id(),
        policy_digest: request.policy_digest.clone(),
        expected_state_digest: Some(
            service_evidence
                .state
                .as_ref()
                .unwrap()
                .actr_state_digest
                .clone(),
        ),
        include_state_data: false,
    };
    decode::<GetActrAssuranceResponse>(
        viewer_front
            .post(
                ASSURANCE_PATH,
                viewer_front.wrap(ASSURANCE_PATH, find_service.clone()),
            )
            .await,
    )
    .await;
    let raw_state = GetActrAssuranceRequest {
        include_state_data: true,
        ..find_service.clone()
    };
    rejected(
        viewer_front
            .post(ASSURANCE_PATH, viewer_front.wrap(ASSURANCE_PATH, raw_state))
            .await,
        StatusCode::FORBIDDEN,
        "PERMISSION_DENIED",
    )
    .await;
    let mut remove = membership_request(MembershipOp::RemoveMember, REALM);
    remove.member_id = Some(viewer["member_id"].as_str().unwrap().into());
    let (status, _) = membership(&base, remove, label).await;
    assert_eq!(status, StatusCode::OK);
    rejected(
        viewer_front
            .post(
                ASSURANCE_PATH,
                viewer_front.wrap(ASSURANCE_PATH, find_service.clone()),
            )
            .await,
        StatusCode::UNAUTHORIZED,
        "UNAUTHENTICATED",
    )
    .await;

    let mut expired = front.clone();
    let mut claims = IdentityClaims::decode(expired.identity.credential.claims.clone()).unwrap();
    claims.expires_at = now_ms() / 1000 - 1;
    let raw_claims = claims.encode_to_vec();
    let mut signer = GrpcClient::new(&GrpcClientConfig {
        endpoint: format!("http://127.0.0.1:{}", harness.signer_port),
        loran_shared_key: LORAN_SHARED_KEY.into(),
        timeout_seconds: 2,
        enable_tls: false,
        tls_domain: None,
        ca_cert: None,
        client_cert: None,
        client_key: None,
    })
    .await
    .unwrap();
    expired.identity.credential.signature = signer
        .sign(expired.identity.credential.key_id, &raw_claims)
        .await
        .unwrap()
        .into();
    expired.identity.credential.claims = raw_claims.into();
    rejected(
        expired
            .post(ASSURANCE_PATH, expired.wrap(ASSURANCE_PATH, find_service))
            .await,
        StatusCode::UNAUTHORIZED,
        "UNAUTHENTICATED",
    )
    .await;

    let mut report = front_evidence;
    for (revision, capability, components, profile, expected, reason) in [
        (
            2,
            "service.tell",
            vec![],
            KEEL_PROFILE,
            AssuranceResult::Uncontrolled,
            "UNIMPLEMENTED_HOST_CAPABILITY",
        ),
        (
            3,
            "service.call",
            vec!["Text".into()],
            KEEL_PROFILE,
            AssuranceResult::Uncontrolled,
            "UI_OUTPUT",
        ),
        (
            4,
            "unknown.method",
            vec![],
            KEEL_PROFILE,
            AssuranceResult::Unknown,
            "UNCLASSIFIED_CAPABILITY",
        ),
        (
            5,
            "service.call",
            vec![],
            LINKED_PROFILE,
            AssuranceResult::Unknown,
            "NATIVE_RUNTIME",
        ),
    ] {
        report.state.as_mut().unwrap().revision = revision;
        report.workload.as_mut().unwrap().profile = profile.into();
        report.capabilities.as_mut().unwrap().components = components;
        report.capabilities.as_mut().unwrap().requested_capabilities[0].capability_id =
            capability.into();
        refresh_digest(&mut report);
        let claims = front.submit(&report).await.claims.unwrap();
        assert_eq!(claims.result, expected as i32);
        assert_eq!(claims.findings[0].code, reason);
    }
    harness.shutdown();
}
