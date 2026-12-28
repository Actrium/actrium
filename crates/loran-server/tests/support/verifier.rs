#[path = "verifier_provisioning.rs"]
mod provisioning;

use super::*;
use actr_pack::{ActrPackOptions, ActrPackageManifest, pack_actr_package};
use actr_protocol::{IdentityClaims, app_profile::AppProfile, verifier::*};
use ed25519_dalek::{Signer as _, SigningKey};
use reqwest::StatusCode;
use serial_test::serial;
use std::sync::atomic::{AtomicU64, Ordering};

const REALM: &str = "precheck@localhost";
const RED_REALM: &str = "red-check@localhost";
const OTHER_REALM: &str = "other-check@localhost";
const FRONT: &str = "precheck-front";
const SERVICE: &str = "precheck-service";
const UNSCOPED_SERVICE: &str = "precheck-unscoped-service";
const HTTPS_SERVICE: &str = "precheck-https-service";
const UI_FRONT: &str = "precheck-ui-front";
const PUBLISHER: &str = "example.test";
const PING_PROTO: &[u8] = b"syntax = \"proto3\"; package check; message Ping { string text = 1; } service Echo { rpc Ping(Ping) returns (Ping); }";

fn signed_front_archive(
    program: &str,
    service_program: &str,
    capabilities: &[&str],
    components: &[&str],
    signer: &SigningKey,
) -> Vec<u8> {
    let mut manifest = ActrPackageManifest::from_toml(include_str!(
        "../../../actr-pack/tests/fixtures/registration-v2.toml"
    ))
    .unwrap();
    manifest.actr.publisher = PUBLISHER.into();
    manifest.actr.name = program.into();
    manifest.workload.profile = KEEL_PROFILE.into();
    manifest.workload.entry = "workload/guest.js".into();
    manifest.workload.keel = Some(actr_pack::actr_package::KeelGuestDescriptor {
        runtime: "js".into(),
        guest_api: KEEL_PROFILE.into(),
        capabilities: Some("workload/capabilities.json".into()),
        contract: None,
    });
    manifest.host.profile = "actr.host/1".into();
    manifest.host.required_capabilities = capabilities.iter().map(|c| (*c).into()).collect();
    manifest.files[0].path = manifest.workload.entry.clone();
    manifest.files[0].media_type = "application/javascript".into();
    let mut caps_file = manifest.files[0].clone();
    caps_file.path = "workload/capabilities.json".into();
    caps_file.role = "profile".into();
    caps_file.media_type = "application/json".into();
    manifest.files.push(caps_file);
    let mut contract_file = manifest.files[0].clone();
    contract_file.path = "contracts/ping.proto".into();
    contract_file.role = "contract".into();
    contract_file.media_type = "text/x-protobuf".into();
    manifest.files.push(contract_file);
    manifest.dependencies.insert(
        "service".into(),
        actr_pack::actr_package::ActrDependency {
            actr: format!("{PUBLISHER}/{service_program}"),
            version: "^1.0.0".into(),
            contract: Some("contracts/ping.proto".into()),
            required: true,
        },
    );
    let mut payloads = std::collections::BTreeMap::new();
    payloads.insert("contracts/ping.proto".into(), PING_PROTO.to_vec());
    payloads.insert(
        "workload/capabilities.json".into(),
        serde_json::to_vec(&json!({
            "schemaVersion": 1,
            "keelApi": "1.0",
            "guestEntry": "workload/guest.js",
            "imports": [],
            "components": components,
        }))
        .unwrap(),
    );
    payloads.insert(
        manifest.workload.entry.clone(),
        b"module.exports = {};".to_vec(),
    );
    pack_actr_package(&ActrPackOptions {
        manifest,
        signing_key: signer.clone(),
        payloads,
    })
    .unwrap()
}

fn signed_service_archive(
    program: &str,
    capabilities: &[&str],
    with_privacy_contract: bool,
    signer: &SigningKey,
) -> Vec<u8> {
    let mut manifest = ActrPackageManifest::from_toml(include_str!(
        "../../../actr-pack/tests/fixtures/registration-v2.toml"
    ))
    .unwrap();
    manifest.actr.publisher = PUBLISHER.into();
    manifest.actr.name = program.into();
    manifest.host.required_capabilities = capabilities.iter().map(|c| (*c).into()).collect();
    let mut payloads = std::collections::BTreeMap::new();
    payloads.insert(
        manifest.workload.entry.clone(),
        include_bytes!("../../../actr-hyper/tests/fixtures/v1_synclift_guest.wasm").to_vec(),
    );
    if with_privacy_contract || capabilities.contains(&"net.https") {
        let actr_type = manifest.actr_type();
        let mut privacy_file = manifest.files[0].clone();
        privacy_file.path = "contracts/privacy.toml".into();
        privacy_file.role = "contract".into();
        privacy_file.media_type = "application/toml".into();
        manifest.files.push(privacy_file);
        let terminal = if capabilities.contains(&"net.https") {
            r#"
[[privacy_contract.terminal]]
alias = "external-api"
source = "service"
url = "https://api.example.test/v1/echo"
method = "POST"
required = true
data_classes = ["public"]
"#
        } else {
            ""
        };
        payloads.insert(
            "contracts/privacy.toml".into(),
            format!(
                r#"
[privacy_contract]
schema_version = 1
release_id = {actr_type:?}
[[privacy_contract.actr_role]]
role = "service"
actr_type = {actr_type:?}
{terminal}"#
            )
            .into_bytes(),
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
    HostManifest {
        workload_profile: profile.into(),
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
        Self::register_with_access(harness, realm, archive, publisher, label, None).await
    }

    async fn register_with_access(
        harness: &LoranHarness,
        realm: &str,
        archive: &[u8],
        publisher: &SigningKey,
        label: &str,
        allowed_from: Option<&str>,
    ) -> Self {
        let package = actr_pack::inspect_actr_package(archive).unwrap_or_else(|_| {
            actr_pack::oci::OciArchive::snapshot(archive, Default::default())
                .unwrap()
                .metadata()
                .clone()
        });
        let kind = ActrType::from_program_identity(&package.manifest.actr_type()).unwrap();
        let key = actr_key(&format!("{}/{}", kind.publisher, kind.name));
        let mut request = RegisterRequest {
            actr_type: kind,
            realm: realm.into(),
            manifest_raw: Some(package.manifest_raw.into()),
            publisher_signature: Some(package.signature_raw.into()),
            signing_public_key: Some(publisher.verifying_key().to_bytes().to_vec().into()),
            auth_mode: Some(RegisterAuthMode::Package as i32),
            acl: allowed_from.map(|from| Acl {
                rules: vec![AclRule {
                    from_type: ActrType::from_program_identity(&format!(
                        "{PUBLISHER}/{from}@1.0.0"
                    ))
                    .unwrap(),
                    permission: actr_protocol::acl_rule::Permission::Allow as i32,
                    source_realm: Some(actr_protocol::acl_rule::SourceRealm::Realm(realm.into())),
                }],
            }),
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
        capabilities: &[&str],
        components: &[&str],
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
                version: Some("1.0.0".into()),
                artifact_digest: hash_bytes(archive).to_vec().into(),
                host_api: Some(if host.workload_profile == OCI_PROFILE {
                    "1.0.0".into()
                } else {
                    "^1.0.0".into()
                }),
            }),
            capabilities: Some(CapabilityFacts {
                catalog_digest: Some(host.catalog_digest().to_vec().into()),
                components: components.iter().map(|c| (*c).into()).collect(),
                requested_capabilities: capabilities
                    .iter()
                    .map(|capability| RequestedCapability {
                        capability_id: (*capability).into(),
                        optional_request: false,
                    })
                    .collect(),
            }),
            host: Some(HostFacts {
                host_build_digest: None,
                isolation_profile: if host.workload_profile == OCI_PROFILE {
                    "oci".into()
                } else {
                    host.workload_profile.clone()
                },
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

async fn check_rpc_authorization(
    front: &Reporter,
    service: &Reporter,
    profile_sequence: u64,
    config: &RealmVerifier,
) {
    use actr_protocol::verifier::rpc::{self, Channel, Grant, Request};

    let channel = Channel {
        caller: front.id(),
        service: service.id(),
        caller_runtime: "front-instance".into(),
        service_runtime: "service-instance".into(),
        transport: "relay".into(),
        channel_id: "channel-1".into(),
        caller_key: front.key.verifying_key().to_bytes().to_vec(),
        service_key: service.key.verifying_key().to_bytes().to_vec(),
        caller_noise: vec![3; 32],
        service_noise: vec![4; 32],
        handshake_hash: vec![5; 32],
        transcript_digest: vec![6; 32],
        transport_binding: vec![7; 32],
        generation: 1,
    };
    let mut request = Request {
        policy_digest: config.policy_bytes().unwrap().to_vec(),
        profile_sequence,
        channel: Some(channel),
        route: "check.Echo.Ping".into(),
        nonce: vec![8; 32],
        requester: front.id(),
        invocation_digest: vec![10; 32],
    };
    for (index, endpoint) in [front, service].into_iter().enumerate() {
        request.nonce[0] = 8 + index as u8;
        request.requester = endpoint.id();
        let grant: Grant = decode(
            endpoint
                .post(rpc::PATH, endpoint.wrap(rpc::PATH, request.clone()))
                .await,
        )
        .await;
        let claims = grant.claims.as_ref().unwrap();
        let credential_claims =
            IdentityClaims::decode(endpoint.identity.credential.claims.clone()).unwrap();
        assert_eq!(claims.request_digest, request.digest().to_vec());
        assert!(!claims.measured);
        assert_eq!(claims.authority_digest, claims.profile_digest);
        assert!(claims.not_after_ms > claims.issued_at_ms);
        assert_eq!(
            claims.not_after_ms,
            credential_claims.expires_at.saturating_mul(1000)
        );
        assert!(claims.not_after_ms - claims.issued_at_ms > 5_000);
        check_proof(
            &config.key().unwrap(),
            &rpc::signing_input(claims).unwrap(),
            &grant.signature,
        )
        .unwrap();
        assert!(grant.verify(config, &request, claims.issued_at_ms).is_ok());
        for change in [
            |value: &mut Request| value.invocation_digest[0] ^= 1,
            |value: &mut Request| value.channel.as_mut().unwrap().transcript_digest[0] ^= 1,
            |value: &mut Request| value.route.push('x'),
        ] {
            let mut changed = request.clone();
            change(&mut changed);
            assert!(grant.verify(config, &changed, claims.issued_at_ms).is_err());
        }
    }
    // A fresh HTTPS envelope cannot replay the previous RPC nonce.
    rejected(
        service
            .post(rpc::PATH, service.wrap(rpc::PATH, request.clone()))
            .await,
        StatusCode::UNAUTHORIZED,
        "UNAUTHENTICATED",
    )
    .await;
    request.nonce[0] += 1;
    request.requester = front.id();
    rejected(
        service
            .post(rpc::PATH, service.wrap(rpc::PATH, request.clone()))
            .await,
        StatusCode::FORBIDDEN,
        "PERMISSION_DENIED",
    )
    .await;
    request.nonce[0] += 1;
    request.channel.as_mut().unwrap().service_key[0] ^= 1;
    rejected(
        front
            .post(rpc::PATH, front.wrap(rpc::PATH, request.clone()))
            .await,
        StatusCode::CONFLICT,
        "STATE_CHANGED",
    )
    .await;
    request.nonce[0] += 1;
    request.requester = service.id();
    let channel = request.channel.as_mut().unwrap();
    channel.service_key = service.key.verifying_key().to_bytes().to_vec();
    std::mem::swap(&mut channel.caller, &mut channel.service);
    std::mem::swap(&mut channel.caller_key, &mut channel.service_key);
    rejected(
        service
            .post(rpc::PATH, service.wrap(rpc::PATH, request))
            .await,
        StatusCode::FORBIDDEN,
        "PERMISSION_DENIED",
    )
    .await;
}

fn assert_unverified_package(assurance: &ActrAssurance) {
    let claims = assurance.claims.as_ref().unwrap();
    assert_eq!(claims.result, AssuranceResult::Unknown as i32, "{claims:?}");
    assert!(
        claims
            .findings
            .iter()
            .any(|finding| finding.code == "UNVERIFIED_PACKAGE_ARTIFACT"),
        "{claims:?}"
    );
}

/// Install a signed successor in the disposable server's accepted Profile store.
async fn replace_accepted_front(
    pool: &sqlx::SqlitePool,
    signer: &mut GrpcClient,
    keys: &actr_protocol::RealmSigningKeys,
    document: &mut Value,
    front: Value,
) -> AppProfile {
    let previous = AppProfile::verify(document.to_string().as_bytes(), REALM, keys).unwrap();
    let mut signature = document
        .as_object_mut()
        .unwrap()
        .remove("signature")
        .unwrap();
    let (signer_id, _) = signer
        .ensure_named_key(signature["key_id"].as_str().unwrap())
        .await
        .unwrap();
    document["sequence"] = json!(previous.sequence + 1);
    document["packages"]["front"] = front;
    let payload = actr_protocol::app_profile::jcs(document);
    let signed = signer.sign(signer_id, payload.as_bytes()).await.unwrap();
    signature["value"] = json!(base64::engine::general_purpose::STANDARD.encode(signed));
    document["signature"] = signature;

    let raw = document.to_string();
    let next = AppProfile::verify(raw.as_bytes(), REALM, keys).unwrap();
    previous.check_successor(&next).unwrap();
    let updated = sqlx::query(
        "UPDATE realm_profile SET sequence = ?, digest = ?, document = ?, accepted_at = ?
         WHERE realm = ? AND sequence = ?",
    )
    .bind(next.sequence as i64)
    .bind(hex::encode(hash_bytes(raw.as_bytes())))
    .bind(&raw)
    .bind(chrono::Utc::now().timestamp())
    .bind(REALM)
    .bind(previous.sequence as i64)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(updated.rows_affected(), 1);
    next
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
async fn verifier_admin_reports_zero_realms_and_on_demand_enablement() {
    const UNCONFIGURED: &str = "unconfigured@localhost";

    let key = SigningKey::from_bytes(&[87; 32]);
    let front_archive = signed_front_archive(FRONT, SERVICE, &["host:service.call"], &[], &key);
    let service_archive = signed_service_archive(SERVICE, &["actr.receive"], true, &key);
    let keel = host(KEEL_PROFILE, &[("host:service.call", true)]);
    let rules = PrecheckPolicy {
        assurance_ttl_ms: "30000".into(),
        host_catalogs: vec![HostPolicy {
            workload_profile: KEEL_PROFILE.into(),
            catalog_digest: hex::encode(keel.catalog_digest()),
            capability_classes: [("host:service.call".into(), CapabilityClass::NoEgress)].into(),
        }],
    };
    let mut harness = LoranHarness::start_configured(
        DEFAULT_TOKEN_TTL,
        None,
        false,
        true,
        false,
        None,
        |dir, config, _| {
            fs::write(dir.join("rules.json"), serde_json::to_vec(&rules).unwrap()).unwrap();
            fs::write(dir.join("keel.json"), serde_json::to_vec(&keel).unwrap()).unwrap();
            let mut file = fs::OpenOptions::new().append(true).open(config).unwrap();
            for (name, archive) in [(FRONT, &front_archive), (SERVICE, &service_archive)] {
                let path = dir.join(format!("{name}.actr"));
                fs::write(&path, archive).unwrap();
                writeln!(
                    file,
                    "\n[[services.packages.artifacts]]\npath = {:?}\npublisher_public_key = {:?}",
                    path,
                    base64::engine::general_purpose::STANDARD
                        .encode(key.verifying_key().as_bytes())
                )
                .unwrap();
            }
            writeln!(file, "\n[services.verifier]").unwrap();
        },
    )
    .await;
    let client = test_http_client();
    let base = harness.base_url();
    let endpoint = format!("https://localhost:{}{VERIFIER_PATH}", harness.port);
    let admin_url = format!("{base}/admin/api/services/verifier");
    let login = || async {
        let result: Value = client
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
        result["token"].as_str().unwrap().to_owned()
    };
    let read_status = |token: String| {
        let request = client.get(&admin_url).bearer_auth(token);
        async move {
            let response = request.send().await.unwrap().error_for_status().unwrap();
            assert_eq!(response.headers()["cache-control"], "no-store");
            response.json::<Value>().await.unwrap()
        }
    };
    assert_eq!(
        client.get(&admin_url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );

    for path in [STATE_PATH, ASSURANCE_PATH, APPLICATION_PATH] {
        let response = client
            .post(format!("{base}{VERIFIER_PATH}{path}"))
            .header("content-type", CONTENT_TYPE)
            .send()
            .await
            .unwrap();
        rejected(response, StatusCode::UNAUTHORIZED, "UNAUTHENTICATED").await;
    }

    let token = login().await;
    let mut status = read_status(token.clone()).await;
    let deadline = Instant::now() + START_TIMEOUT;
    while status["ready"] != true && Instant::now() < deadline {
        sleep(Duration::from_millis(100)).await;
        status = read_status(token.clone()).await;
    }
    assert_eq!(status["configured"], true);
    assert_eq!(status["ready"], true, "{status}");
    assert_eq!(status["url"], endpoint);
    assert_eq!(status["content_type"], CONTENT_TYPE);
    assert!(status["default_policy"].is_null());
    assert_eq!(status["enabled_realm_count"], 0);
    assert_eq!(status["realms"], json!([]));
    let routes = status["endpoints"].as_array().unwrap();
    assert_eq!(routes.len(), 3);
    for path in [STATE_PATH, ASSURANCE_PATH, APPLICATION_PATH] {
        assert!(routes.iter().any(|route| {
            route["method"] == "POST" && route["url"] == format!("{endpoint}{path}")
        }));
    }

    let selected = |program: &str, archive: &[u8]| {
        let digest = hex::encode(hash_bytes(archive));
        json!({ "href": format!("{base}/actr/packages/artifact?sha256={digest}"),
            "sha256": digest, "type": format!("{PUBLISHER}/{program}@1.0.0") })
    };
    let mut front_package = selected(FRONT, &front_archive);
    front_package["dependencies"] = json!({ "service": "service" });
    for (realm, label) in [
        (REALM, "verifier-on-demand"),
        (UNCONFIGURED, "verifier-unconfigured"),
    ] {
        let created = create_provider_realm_with(
            &client,
            &base,
            &token,
            json!({
                "app_id": realm, "application_template_id": "precheck", "front_package": "front",
                "primary_package": "service", "packages": {
                    "front": front_package, "service": selected(SERVICE, &service_archive)
                }
            }),
        )
        .await;
        let (status, _) = join(
            &base,
            realm,
            created["owner_invite"].as_str().unwrap(),
            label,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    let front =
        Reporter::register(&harness, REALM, &front_archive, &key, "verifier-on-demand").await;
    let other = Reporter::register(
        &harness,
        UNCONFIGURED,
        &front_archive,
        &key,
        "verifier-unconfigured",
    )
    .await;
    let query = |reporter: &Reporter| GetActrAssuranceRequest {
        actr_id: reporter.id(),
        policy_digest: rules.digest().to_vec().into(),
        ..Default::default()
    };
    rejected(
        front
            .post(ASSURANCE_PATH, front.wrap(ASSURANCE_PATH, query(&front)))
            .await,
        StatusCode::CONFLICT,
        "VERIFIER_NOT_CONFIGURED",
    )
    .await;

    async fn read_profile(client: &reqwest::Client, base: &str, realm: &str) -> Vec<u8> {
        let app = realm.split_once('@').unwrap().0;
        client
            .get(format!("{base}/actr/apps/localhost/{app}"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap()
            .to_vec()
    }
    let old = read_profile(&client, &base, REALM).await;
    let other_profile = read_profile(&client, &base, UNCONFIGURED).await;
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
        actr_protocol::RealmSigningKeys::accept(&descriptor["app_signing_keys"], None).unwrap();
    let old = AppProfile::verify(&old, REALM, &keys).unwrap();
    assert!(old.verifier.is_none());

    // Reopen an older schema without the additive binding table. A new
    // default applies only to creation, even when an existing Realm gets an
    // explicit policy on the same restart.
    let config = harness.tmp.path().join("config.toml");
    let mut toml: toml::Value = fs::read_to_string(&config).unwrap().parse().unwrap();
    let verifier = toml["services"]["verifier"].as_table_mut().unwrap();
    verifier.insert("default_policy".into(), "new-default".into());
    let files: toml::Value = toml::from_str(
        r#"rules_file = "rules.json"
host_manifest_files = ["keel.json"]"#,
    )
    .unwrap();
    verifier.insert(
        "policies".into(),
        toml::Value::Table(
            [("new-default".into(), files.clone())]
                .into_iter()
                .collect(),
        ),
    );
    verifier.insert(
        "realms".into(),
        toml::Value::Table([(REALM.into(), files)].into_iter().collect()),
    );
    fs::write(&config, toml::to_string(&toml).unwrap()).unwrap();
    harness.child.kill().unwrap();
    harness.child.wait().unwrap();
    let db = platform::storage::db::Database::new(&harness.data_dir)
        .await
        .unwrap();
    sqlx::query("DROP TABLE realm_verifier_policy")
        .execute(db.get_pool())
        .await
        .unwrap();
    db.get_pool().close().await;
    harness.child = spawn_loran(&config, &harness.log_path);
    wait_for_signer_ready(
        &format!("http://127.0.0.1:{}", harness.signer_port),
        &mut harness.child,
        &harness.log_path,
    )
    .await;
    wait_for_health(
        &format!("{base}/issuer/health"),
        &mut harness.child,
        &harness.log_path,
    )
    .await;

    let token = login().await;
    let deadline = Instant::now() + START_TIMEOUT;
    let mut status = read_status(token.clone()).await;
    while (status["ready"] != true || status["realms"][0]["profile_status"] != "published")
        && Instant::now() < deadline
    {
        sleep(Duration::from_millis(100)).await;
        status = read_status(token.clone()).await;
    }
    assert_eq!(status["ready"], true, "{status}");
    assert_eq!(status["enabled_realm_count"], 1);
    let published = read_profile(&client, &base, REALM).await;
    let published = AppProfile::verify(&published, REALM, &keys).unwrap();
    assert!(published.sequence > old.sequence);
    assert_eq!(
        status["realms"],
        json!([{
            "realm": REALM, "enabled": true, "policy_loaded": true,
            "policy_version": null, "policy_digest": hex::encode(rules.digest()),
            "profile_status": "published", "profile_sequence": published.sequence
        }])
    );
    let config = published.verifier.unwrap();
    assert_eq!(config.url, endpoint);
    assert_eq!(config.policy_bytes().unwrap(), rules.digest());
    let assurance = front
        .submit(&front.evidence(
            1,
            &front_archive,
            &keel,
            &rules,
            &["host:service.call"],
            &[],
        ))
        .await;
    verify_actr_assurance(&config, &assurance, &front.id(), now_ms()).unwrap();

    assert_eq!(
        read_profile(&client, &base, UNCONFIGURED).await,
        other_profile
    );
    rejected(
        other
            .post(ASSURANCE_PATH, other.wrap(ASSURANCE_PATH, query(&other)))
            .await,
        StatusCode::CONFLICT,
        "VERIFIER_NOT_CONFIGURED",
    )
    .await;
    harness.shutdown();
}

#[tokio::test]
#[serial]
async fn verifier_checks_identity_revisions_members_and_signatures_over_https() {
    let key = SigningKey::from_bytes(&[86; 32]);
    let keel = host(
        KEEL_PROFILE,
        &[("host:service.call", true), ("host:service.tell", false)],
    );
    let wasm = host(
        WASM_PROFILE,
        &[
            ("actr.receive", true),
            ("net.https", true),
            (WASM_DATA_STREAM_CAPABILITY, true),
            (WASM_LEGACY_RPC_CAPABILITY, true),
            (WASM_GUEST_LOG_CAPABILITY, true),
        ],
    );
    let rules = PrecheckPolicy {
        assurance_ttl_ms: "30000".into(),
        host_catalogs: [&keel, &wasm]
            .into_iter()
            .map(|host| HostPolicy {
                workload_profile: host.workload_profile.clone(),
                catalog_digest: hex::encode(host.catalog_digest()),
                capability_classes: host
                    .catalog
                    .capabilities
                    .iter()
                    // Keep the implicit WASM Host capabilities unclassified so
                    // WASM stays UNKNOWN until #486 / #484 account for them.
                    .filter(|(name, _)| {
                        !matches!(
                            name.as_str(),
                            WASM_DATA_STREAM_CAPABILITY
                                | WASM_LEGACY_RPC_CAPABILITY
                                | WASM_GUEST_LOG_CAPABILITY
                        )
                    })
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
    let front_archive = signed_front_archive(FRONT, SERVICE, &["host:service.call"], &[], &key);
    let replacement_front_archive =
        signed_front_archive(FRONT, SERVICE, &["host:service.call"], &["Text"], &key);
    let service_archive = signed_service_archive(SERVICE, &["actr.receive"], true, &key);
    let unscoped_service_archive = signed_service_archive(UNSCOPED_SERVICE, &[], false, &key);
    let https_service_archive =
        signed_service_archive(HTTPS_SERVICE, &["actr.receive", "net.https"], true, &key);
    let clean_same_type_https_service_archive =
        signed_service_archive(HTTPS_SERVICE, &["actr.receive"], true, &key);
    assert_ne!(
        hash_bytes(&https_service_archive),
        hash_bytes(&clean_same_type_https_service_archive)
    );
    let ui_front_archive = signed_front_archive(
        UI_FRONT,
        HTTPS_SERVICE,
        &["host:service.call"],
        &["Text"],
        &key,
    );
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
        for (program, archive) in [
            (FRONT, &front_archive),
            ("precheck-front-replacement", &replacement_front_archive),
            (SERVICE, &service_archive),
            (UNSCOPED_SERVICE, &unscoped_service_archive),
            (HTTPS_SERVICE, &https_service_archive),
            ("precheck-https-service-clean", &clean_same_type_https_service_archive),
            (UI_FRONT, &ui_front_archive),
        ] {
            let path = dir.join(format!("{program}.actr"));
            fs::write(&path, archive).unwrap();
            writeln!(file, "\n[[services.packages.artifacts]]\npath = {:?}\npublisher_public_key = {:?}",
                path, base64::engine::general_purpose::STANDARD.encode(key.verifying_key().as_bytes())).unwrap();
        }
        // A single platform setting must coexist with both Realm policies.
        // Without a hosted ASP, existing discovery ACL checks still apply.
        writeln!(file, r#"
[services.verifier.inspection]
enabled = true
scope = "app_binding"
"#).unwrap();
        for realm in [REALM, RED_REALM] {
            writeln!(file, "\n[services.verifier.realms.\"{realm}\"]\nrules_file = \"rules.json\"\nhost_manifest_files = [\"keel.json\", \"wasm.json\"]").unwrap();
        }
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
    let mut front_package = selected(FRONT, &front_archive);
    front_package["dependencies"] = json!({ "service": "service" });
    let mut service_package = selected(SERVICE, &service_archive);
    service_package["dependencies"] = json!({ "worker": "worker" });
    let created = create_provider_realm_with(&client, &base, token, json!({
        "app_id": REALM, "application_template_id": "precheck", "front_package":"front", "primary_package":"service", "packages": {
            "front": front_package, "service": service_package,
            "worker": selected(HTTPS_SERVICE, &https_service_archive),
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
    let service =
        Reporter::register_with_access(&harness, REALM, &service_archive, &key, label, Some(FRONT))
            .await;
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
        actr_protocol::RealmSigningKeys::accept(&descriptor["app_signing_keys"], None).unwrap();
    let raw = client
        .get(format!("{base}/actr/apps/localhost/precheck"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let profile = AppProfile::verify(&raw, REALM, &keys).unwrap();
    let config = profile.verifier.unwrap();
    assert_eq!(config.policy_bytes().unwrap(), rules.digest());
    check_rpc_authorization(&front, &service, profile.sequence, &config).await;

    let front_evidence = front.evidence(
        1,
        &front_archive,
        &keel,
        &rules,
        &["host:service.call"],
        &[],
    );
    // Malicious scoped WASM omitting the effective `host:wasm.data-stream` capability
    // must be rejected with 400 EVIDENCE_INVALID before persistence.
    let omitting_data_stream =
        service.evidence(1, &service_archive, &wasm, &rules, &["actr.receive"], &[]);
    rejected(
        service
            .post(STATE_PATH, service.wrap(STATE_PATH, omitting_data_stream))
            .await,
        StatusCode::BAD_REQUEST,
        "EVIDENCE_INVALID",
    )
    .await;
    // Reporting only one of the two unscoped capabilities is also invalid.
    let half_unscoped = service.evidence(
        1,
        &service_archive,
        &wasm,
        &rules,
        &[
            "actr.receive",
            WASM_DATA_STREAM_CAPABILITY,
            WASM_LEGACY_RPC_CAPABILITY,
        ],
        &[],
    );
    rejected(
        service
            .post(STATE_PATH, service.wrap(STATE_PATH, half_unscoped))
            .await,
        StatusCode::BAD_REQUEST,
        "EVIDENCE_INVALID",
    )
    .await;
    let mut service_evidence = service.evidence(
        1,
        &service_archive,
        &wasm,
        &rules,
        &["actr.receive", WASM_DATA_STREAM_CAPABILITY],
        &[],
    );
    let front_ok = front.submit(&front_evidence).await;
    assert_eq!(
        front_ok.claims.as_ref().unwrap().result,
        AssuranceResult::PrecheckControlled as i32
    );
    assert_eq!(
        front_ok.claims.as_ref().unwrap().findings[0].code,
        "UNVERIFIED_HOST_EVIDENCE"
    );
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
    // Explicit deployment inspection remains unavailable without a hosted ASP.
    let lookup = GetProfileBindingRequest {
        policy_digest: request.policy_digest.clone(),
        scope: Some(ProfileServiceScope {
            service_actr_id: service.id(),
            profile_sequence: profile.sequence,
        }),
        target_type: format!("{PUBLISHER}/{HTTPS_SERVICE}@1.0.0"),
    };
    rejected(
        front
            .post(BINDING_PATH, front.wrap(BINDING_PATH, lookup))
            .await,
        StatusCode::NOT_IMPLEMENTED,
        BINDING_UNSUPPORTED,
    )
    .await;
    let partial = batch(&front, &request).await;
    use get_application_assurance_response::ApplicationOutcome::*;
    assert!(
        matches!(partial.application_outcome, Some(ApplicationUnavailableCode(code)) if code == "MEMBERS_UNCONFIRMED")
    );
    assert!(partial.actrs.iter().any(|row| matches!(
        row.outcome,
        Some(actr_assurance_item::Outcome::Assurance(_))
    )));
    let service_ok = service.submit(&service_evidence).await;
    let service_claims = service_ok.claims.as_ref().unwrap();
    // Scoped WASM carries the unclassified `host:wasm.data-stream` output path
    // until #486 gates DataStream, so it must evaluate to UNKNOWN (never green).
    assert_eq!(service_claims.result, AssuranceResult::Unknown as i32);
    assert_eq!(service_claims.findings.len(), 1);
    assert_eq!(service_claims.findings[0].code, "UNCLASSIFIED_CAPABILITY");
    assert_eq!(
        service_claims.findings[0].capability_id.as_deref(),
        Some(WASM_DATA_STREAM_CAPABILITY)
    );
    // The unlisted, unscoped WASM package must report all three implicit Host
    // capabilities, each of which remains unclassified.
    let unscoped_service = Reporter::register_with_access(
        &harness,
        REALM,
        &unscoped_service_archive,
        &key,
        label,
        Some(FRONT),
    )
    .await;
    let fake_scoped = unscoped_service.evidence(
        1,
        &unscoped_service_archive,
        &wasm,
        &rules,
        &[WASM_DATA_STREAM_CAPABILITY],
        &[],
    );
    rejected(
        unscoped_service
            .post(STATE_PATH, unscoped_service.wrap(STATE_PATH, fake_scoped))
            .await,
        StatusCode::BAD_REQUEST,
        "EVIDENCE_INVALID",
    )
    .await;
    let unscoped_ok = unscoped_service
        .submit(&unscoped_service.evidence(
            1,
            &unscoped_service_archive,
            &wasm,
            &rules,
            &[
                WASM_DATA_STREAM_CAPABILITY,
                WASM_LEGACY_RPC_CAPABILITY,
                WASM_GUEST_LOG_CAPABILITY,
            ],
            &[],
        ))
        .await;
    assert_unverified_package(&unscoped_ok);
    assert_eq!(
        unscoped_ok
            .claims
            .as_ref()
            .unwrap()
            .findings
            .iter()
            .filter(|finding| finding.code == "UNCLASSIFIED_CAPABILITY")
            .count(),
        3
    );
    let batch_reply = batch(&front, &request).await;
    // V1 leaves server-side application membership unconfirmed while still returning
    // verified per-node assurances for the desktop to summarize locally.
    assert!(
        matches!(&batch_reply.application_outcome, Some(ApplicationUnavailableCode(code)) if code == "MEMBERS_UNCONFIRMED"),
        "{batch_reply:?}"
    );
    let node_assurance = |reply: &GetApplicationAssuranceResponse, id: &str| {
        reply
            .actrs
            .iter()
            .find(|row| row.actr_id == id)
            .and_then(|row| match &row.outcome {
                Some(actr_assurance_item::Outcome::Assurance(assurance)) => Some(assurance.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing signed assurance for {id}: {reply:?}"))
    };
    let batch_front = node_assurance(&batch_reply, &front.id());
    let batch_service = node_assurance(&batch_reply, &service.id());
    assert_eq!(
        verify_actr_assurance(&config, &batch_front, &front.id(), now_ms())
            .unwrap()
            .result,
        AssuranceResult::PrecheckControlled as i32
    );
    assert_eq!(
        verify_actr_assurance(&config, &batch_service, &service.id(), now_ms())
            .unwrap()
            .result,
        AssuranceResult::Unknown as i32
    );
    assert_eq!(batch_front, front_ok);
    assert_eq!(batch_service, service_ok);

    // The Service has a direct grant to the worker. Only the replica
    // also grants business discovery to the Front.
    let worker = Reporter::register_with_access(
        &harness,
        REALM,
        &https_service_archive,
        &key,
        label,
        Some(SERVICE),
    )
    .await;
    // Package registration writes the type-wide ACL. Give the replica an
    // instance rule so it cannot overwrite the worker's Service grant.
    let replica = Reporter::register(&harness, REALM, &https_service_archive, &key, label).await;
    let db = platform::storage::db::Database::new(&harness.data_dir)
        .await
        .unwrap();
    let mut tx = db.get_pool().begin().await.unwrap();
    platform::realm::acl::ActrAcl::save_instance_policy(
        &mut tx,
        &replica.identity.actr_id,
        &Acl {
            rules: vec![AclRule {
                from_type: ActrType::from_program_identity(&format!("{PUBLISHER}/{FRONT}@1.0.0"))
                    .unwrap(),
                permission: actr_protocol::acl_rule::Permission::Allow as i32,
                source_realm: Some(actr_protocol::acl_rule::SourceRealm::Realm(REALM.into())),
            }],
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_ne!(worker.id(), replica.id());
    let evidence = |peer: &Reporter| {
        peer.evidence(
            1,
            &https_service_archive,
            &wasm,
            &rules,
            &["actr.receive", "net.https", WASM_DATA_STREAM_CAPABILITY],
            &[],
        )
    };
    worker.submit(&evidence(&worker)).await;
    let replica_assurance = replica.submit(&evidence(&replica)).await;
    let graph_query = GetApplicationAssuranceRequest {
        dependency_actr_ids: vec![
            worker.id(),
            replica.id(),
            worker.id(),
            unscoped_service.id(),
        ],
        ..request.clone()
    };
    let graph_reply = batch(&front, &graph_query).await;
    assert_eq!(graph_reply.actrs.len(), 5);
    assert!(matches!(&graph_reply.application_outcome,
        Some(ApplicationUnavailableCode(code)) if code == "MEMBERS_UNCONFIRMED"));
    assert_eq!(
        verify_actr_assurance(&config, &replica_assurance, &replica.id(), now_ms())
            .unwrap()
            .result,
        AssuranceResult::Uncontrolled as i32,
    );
    let replica_state_digest = replica_assurance
        .claims
        .unwrap()
        .subject
        .unwrap()
        .actr_state_digest;
    let denied = |reply: &GetApplicationAssuranceResponse, id: &str| {
        assert!(reply.actrs.iter().any(|row| row.actr_id == id && matches!(&row.outcome,
            Some(actr_assurance_item::Outcome::UnavailableCode(code)) if code == "PERMISSION_DENIED")));
    };
    // This fixture has no ASP. A direct ACL grant cannot establish a binding.
    denied(&graph_reply, &replica.id());
    denied(&graph_reply, &worker.id());
    denied(&graph_reply, &unscoped_service.id());
    let wrong_primary = GetApplicationAssuranceRequest {
        service_actr_id: Some(worker.id()),
        ..request.clone()
    };
    denied(&batch(&front, &wrong_primary).await, &worker.id());
    let service_query = GetApplicationAssuranceRequest {
        service_actr_id: Some(worker.id()),
        dependency_actr_ids: vec![replica.id()],
        ..request.clone()
    };
    let service_reply = batch(&service, &service_query).await;
    assert_eq!(
        verify_actr_assurance(
            &config,
            &node_assurance(&service_reply, &worker.id()),
            &worker.id(),
            now_ms()
        )
        .unwrap()
        .result,
        AssuranceResult::Uncontrolled as i32,
    );
    denied(&service_reply, &replica.id());
    let revoked =
        sqlx::query("UPDATE actr_instance_acl SET acl = ? WHERE realm = ? AND serial_number = ?")
            .bind(Acl::default().encode_to_vec())
            .bind(REALM)
            .bind(replica.identity.actr_id.serial_number as i64)
            .execute(db.get_pool())
            .await
            .unwrap();
    assert_eq!(revoked.rows_affected(), 1);
    let graph_reply = batch(&front, &graph_query).await;
    denied(&graph_reply, &worker.id());
    denied(&graph_reply, &replica.id());
    let denied_detail = GetActrAssuranceRequest {
        scope: None,
        actr_id: replica.id(),
        policy_digest: graph_query.policy_digest.clone(),
        expected_state_digest: Some(replica_state_digest),
        include_state_data: true,
    };
    for include_state_data in [false, true] {
        let denied_query = GetActrAssuranceRequest {
            include_state_data,
            ..denied_detail.clone()
        };
        rejected(
            front
                .post(ASSURANCE_PATH, front.wrap(ASSURANCE_PATH, denied_query))
                .await,
            StatusCode::FORBIDDEN,
            "PERMISSION_DENIED",
        )
        .await;
    }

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

    // Tampered evidence contradicting the verified signed package must be rejected
    // with 400 EVIDENCE_INVALID even at a higher revision.
    let mut tampered = service_evidence.clone();
    tampered.state.as_mut().unwrap().revision = 2;
    tampered
        .capabilities
        .as_mut()
        .unwrap()
        .requested_capabilities[0]
        .capability_id = "net.https".into();
    refresh_digest(&mut tampered);
    rejected(
        service
            .post(STATE_PATH, service.wrap(STATE_PATH, tampered))
            .await,
        StatusCode::BAD_REQUEST,
        "EVIDENCE_INVALID",
    )
    .await;
    // Omitting a declared capability from a verified package is also rejected.
    let mut omitted = service_evidence.clone();
    omitted.state.as_mut().unwrap().revision = 2;
    omitted
        .capabilities
        .as_mut()
        .unwrap()
        .requested_capabilities
        .clear();
    refresh_digest(&mut omitted);
    rejected(
        service
            .post(STATE_PATH, service.wrap(STATE_PATH, omitted))
            .await,
        StatusCode::BAD_REQUEST,
        "EVIDENCE_INVALID",
    )
    .await;
    // Cross-package substitution (Service claiming Front's hosted artifact) is rejected.
    let mut substituted = service_evidence.clone();
    substituted.state.as_mut().unwrap().revision = 2;
    substituted.workload.as_mut().unwrap().profile = KEEL_PROFILE.into();
    substituted.workload.as_mut().unwrap().artifact_digest =
        hash_bytes(&front_archive).to_vec().into();
    substituted.capabilities.as_mut().unwrap().catalog_digest =
        Some(keel.catalog_digest().to_vec().into());
    substituted
        .capabilities
        .as_mut()
        .unwrap()
        .requested_capabilities[0]
        .capability_id = "host:service.call".into();
    refresh_digest(&mut substituted);
    rejected(
        service
            .post(STATE_PATH, service.wrap(STATE_PATH, substituted))
            .await,
        StatusCode::BAD_REQUEST,
        "EVIDENCE_INVALID",
    )
    .await;
    // Fabricating Keel components on a verified Front package is rejected.
    let mut fake_ui = front_evidence.clone();
    fake_ui.state.as_mut().unwrap().revision = 2;
    fake_ui.capabilities.as_mut().unwrap().components = vec!["Text".into()];
    refresh_digest(&mut fake_ui);
    rejected(
        front
            .post(STATE_PATH, front.wrap(STATE_PATH, fake_ui))
            .await,
        StatusCode::BAD_REQUEST,
        "EVIDENCE_INVALID",
    )
    .await;

    // Text alone permits a light-green Front, while net.https makes the Service red.
    // Both declarations must still match their signed packages.
    let mut red_front_package = selected(UI_FRONT, &ui_front_archive);
    red_front_package["dependencies"] = json!({"service":"service"});
    let red_created = create_provider_realm_with(&client, &base, token, json!({
        "app_id": RED_REALM, "application_template_id": "precheck-red", "front_package": "front", "primary_package": "service", "packages": {
            "front": red_front_package,
            "service": selected(HTTPS_SERVICE, &https_service_archive),
        }
    })).await;
    let red_label = "red-verifier-owner";
    let (status, _) = join(
        &base,
        RED_REALM,
        red_created["owner_invite"].as_str().unwrap(),
        red_label,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let red_front =
        Reporter::register(&harness, RED_REALM, &ui_front_archive, &key, red_label).await;
    let red_service = Reporter::register_with_access(
        &harness,
        RED_REALM,
        &https_service_archive,
        &key,
        red_label,
        Some(UI_FRONT),
    )
    .await;
    let red_raw = client
        .get(format!("{base}/actr/apps/localhost/red-check"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let red_profile = AppProfile::verify(&red_raw, RED_REALM, &keys).unwrap();
    let red_config = red_profile.verifier.unwrap();
    // Compromised Hyper trying to hide net.https on https_service_archive => 400 EVIDENCE_INVALID
    let lying_service = red_service.evidence(
        1,
        &https_service_archive,
        &wasm,
        &rules,
        &["actr.receive", WASM_DATA_STREAM_CAPABILITY],
        &[],
    );
    rejected(
        red_service
            .post(STATE_PATH, red_service.wrap(STATE_PATH, lying_service))
            .await,
        StatusCode::BAD_REQUEST,
        "EVIDENCE_INVALID",
    )
    .await;
    // Compromised Hyper trying to hide Text component on ui_front_archive => 400 EVIDENCE_INVALID
    let lying_front = red_front.evidence(
        1,
        &ui_front_archive,
        &keel,
        &rules,
        &["host:service.call"],
        &[],
    );
    rejected(
        red_front
            .post(STATE_PATH, red_front.wrap(STATE_PATH, lying_front))
            .await,
        StatusCode::BAD_REQUEST,
        "EVIDENCE_INVALID",
    )
    .await;
    let red_front_ok = red_front
        .submit(&red_front.evidence(
            1,
            &ui_front_archive,
            &keel,
            &rules,
            &["host:service.call"],
            &["Text"],
        ))
        .await;
    let red_service_ok = red_service
        .submit(&red_service.evidence(
            1,
            &https_service_archive,
            &wasm,
            &rules,
            &["actr.receive", "net.https", WASM_DATA_STREAM_CAPABILITY],
            &[],
        ))
        .await;
    assert_eq!(
        red_front_ok.claims.as_ref().unwrap().findings[0].code,
        "UNVERIFIED_HOST_EVIDENCE"
    );
    assert!(
        red_service_ok
            .claims
            .as_ref()
            .unwrap()
            .findings
            .iter()
            .any(|f| f.code == "POSSIBLE_EGRESS" && f.capability_id.as_deref() == Some("net.https"))
    );
    let red_batch = batch(
        &red_front,
        &GetApplicationAssuranceRequest {
            policy_digest: rules.digest().to_vec().into(),
            service_actr_id: Some(red_service.id()),
            profile_sequence: red_profile.sequence,
            ..Default::default()
        },
    )
    .await;
    assert!(
        matches!(&red_batch.application_outcome, Some(ApplicationUnavailableCode(code)) if code == "MEMBERS_UNCONFIRMED"),
        "{red_batch:?}"
    );
    let red_batch_front = node_assurance(&red_batch, &red_front.id());
    let red_batch_service = node_assurance(&red_batch, &red_service.id());
    assert_eq!(
        verify_actr_assurance(&red_config, &red_batch_front, &red_front.id(), now_ms())
            .unwrap()
            .result,
        AssuranceResult::PrecheckControlled as i32
    );
    assert_eq!(
        verify_actr_assurance(&red_config, &red_batch_service, &red_service.id(), now_ms())
            .unwrap()
            .result,
        AssuranceResult::Uncontrolled as i32
    );
    assert_eq!(red_batch_front, red_front_ok);
    assert_eq!(red_batch_service, red_service_ok);

    // The same verified archive that passed in REALM has no pin in RED_REALM.
    let unlisted_front =
        Reporter::register(&harness, RED_REALM, &front_archive, &key, red_label).await;
    let unlisted_evidence = unlisted_front.evidence(
        1,
        &front_archive,
        &keel,
        &rules,
        &["host:service.call"],
        &[],
    );
    assert_unverified_package(&unlisted_front.submit(&unlisted_evidence).await);

    // A second signed archive of the same ActrType & version with clean
    // capabilities (not pinned by RED_REALM's accepted App Profile) cannot
    // earn PRECHECK_CONTROLLED.
    let unpinned_red_service = Reporter::register(
        &harness,
        RED_REALM,
        &clean_same_type_https_service_archive,
        &key,
        red_label,
    )
    .await;
    let unpinned_claims = unpinned_red_service
        .submit(&unpinned_red_service.evidence(
            1,
            &clean_same_type_https_service_archive,
            &wasm,
            &rules,
            &["actr.receive", WASM_DATA_STREAM_CAPABILITY],
            &[],
        ))
        .await
        .claims
        .unwrap();
    assert_eq!(unpinned_claims.result, AssuranceResult::Unknown as i32);
    assert!(
        unpinned_claims
            .findings
            .iter()
            .any(|f| f.code == "UNVERIFIED_PACKAGE_ARTIFACT"),
        "expected UNVERIFIED_PACKAGE_ARTIFACT in {:?}",
        unpinned_claims.findings
    );

    // Same revision with a different digest is rejected with 400 EVIDENCE_INVALID.
    let mut same_rev_diff = service_evidence.clone();
    same_rev_diff.host.as_mut().unwrap().debug_enabled = Some(false);
    refresh_digest(&mut same_rev_diff);
    rejected(
        service
            .post(STATE_PATH, service.wrap(STATE_PATH, same_rev_diff))
            .await,
        StatusCode::BAD_REQUEST,
        "EVIDENCE_INVALID",
    )
    .await;

    // Higher revision with updated Host fact succeeds, and older revision is rejected.
    service_evidence.state.as_mut().unwrap().revision = 2;
    service_evidence.host.as_mut().unwrap().debug_enabled = Some(false);
    refresh_digest(&mut service_evidence);
    let rev2 = service.submit(&service_evidence).await;
    assert_eq!(
        rev2.claims.as_ref().unwrap().result,
        AssuranceResult::Unknown as i32
    );
    rejected(
        service
            .post(STATE_PATH, service.wrap(STATE_PATH, original.clone()))
            .await,
        StatusCode::CONFLICT,
        "STATE_CHANGED",
    )
    .await;

    let mut pending = service_evidence.clone();
    pending.state.as_mut().unwrap().revision = 3;
    pending.host.as_mut().unwrap().debug_enabled = Some(true);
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
        matches!(result.application_outcome, Some(ApplicationUnavailableCode(code)) if code == "MEMBERS_UNCONFIRMED")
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
        scope: None,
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
        "actr.receive"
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
        StatusCode::BAD_REQUEST,
        "EVIDENCE_INVALID",
    )
    .await;
    request.service_actr_id = None;
    assert!(
        matches!(batch(&front, &request).await.application_outcome, Some(ApplicationUnavailableCode(code)) if code == "MEMBERS_UNCONFIRMED")
    );

    use actr_protocol::realm_membership::{MembershipOp, Role};
    let find_service = GetActrAssuranceRequest {
        scope: None,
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
    let raw_state = GetActrAssuranceRequest {
        include_state_data: true,
        ..find_service.clone()
    };
    for (role, member_label) in [
        (Role::Viewer, "verifier-viewer"),
        (Role::Editor, "verifier-editor"),
    ] {
        let mut invite = membership_request(MembershipOp::CreateInvite, REALM);
        invite.role = Some(role);
        invite.invite_expires_at =
            Some((chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339());
        let (status, invite) = membership(&base, invite, label).await;
        assert_eq!(status, StatusCode::OK);
        let (status, member) = join(
            &base,
            REALM,
            invite["invite"].as_str().unwrap(),
            member_label,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let member_front =
            Reporter::register(&harness, REALM, &front_archive, &key, member_label).await;
        let summary: GetActrAssuranceResponse = decode(
            member_front
                .post(
                    ASSURANCE_PATH,
                    member_front.wrap(ASSURANCE_PATH, find_service.clone()),
                )
                .await,
        )
        .await;
        assert!(summary.assurance.is_some());
        assert!(summary.workload.is_none());
        assert!(summary.capabilities.is_none());
        assert!(summary.host.is_none());
        let detail: GetActrAssuranceResponse = decode(
            member_front
                .post(
                    ASSURANCE_PATH,
                    member_front.wrap(ASSURANCE_PATH, raw_state.clone()),
                )
                .await,
        )
        .await;
        assert_eq!(detail.assurance, summary.assurance);
        assert_eq!(detail.layout_version, Some(service_evidence.layout_version));
        assert_eq!(detail.workload, service_evidence.workload);
        assert_eq!(detail.capabilities, service_evidence.capabilities);
        assert_eq!(detail.host, service_evidence.host);
        rejected(
            member_front
                .post(
                    ASSURANCE_PATH,
                    member_front.wrap(ASSURANCE_PATH, denied_detail.clone()),
                )
                .await,
            StatusCode::FORBIDDEN,
            "PERMISSION_DENIED",
        )
        .await;
        let mut remove = membership_request(MembershipOp::RemoveMember, REALM);
        remove.member_id = Some(member["member_id"].as_str().unwrap().into());
        let (status, _) = membership(&base, remove, label).await;
        assert_eq!(status, StatusCode::OK);
        for query in [find_service.clone(), raw_state.clone()] {
            rejected(
                member_front
                    .post(ASSURANCE_PATH, member_front.wrap(ASSURANCE_PATH, query))
                    .await,
                StatusCode::UNAUTHORIZED,
                "UNAUTHENTICATED",
            )
            .await;
        }
    }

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

    // Unhosted / unverified artifact digest cannot earn PRECHECK_CONTROLLED
    // (clean caps => UNKNOWN + UNVERIFIED_PACKAGE_ARTIFACT; red still wins).
    let mut report = front_evidence;
    report.workload.as_mut().unwrap().artifact_digest = vec![0xee; 32].into();
    for (revision, capability, components, profile, expected, reason) in [
        (
            2,
            "host:service.call",
            vec![],
            KEEL_PROFILE,
            AssuranceResult::Unknown,
            "UNVERIFIED_PACKAGE_ARTIFACT",
        ),
        (
            3,
            "host:service.tell",
            vec![],
            KEEL_PROFILE,
            AssuranceResult::Uncontrolled,
            "UNIMPLEMENTED_HOST_CAPABILITY",
        ),
        (
            4,
            "host:service.call",
            vec!["Text".into()],
            KEEL_PROFILE,
            AssuranceResult::Unknown,
            "UNVERIFIED_PACKAGE_ARTIFACT",
        ),
        (
            5,
            "unknown.method",
            vec![],
            KEEL_PROFILE,
            AssuranceResult::Unknown,
            "UNCLASSIFIED_CAPABILITY",
        ),
        (
            6,
            "host:service.call",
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
        assert!(
            claims.findings.iter().any(|finding| finding.code == reason),
            "expected {reason} in {:?}",
            claims.findings
        );
    }

    // Keep a live green result while the accepted Front moves through an
    // unpinned rebuild configuration to a different digest for the same type.
    let cached_front = Reporter::register(&harness, REALM, &front_archive, &key, label).await;
    let unchanged = cached_front.evidence(
        1,
        &front_archive,
        &keel,
        &rules,
        &["host:service.call"],
        &[],
    );
    let cached = cached_front.submit(&unchanged).await;
    let lookup = GetActrAssuranceRequest {
        actr_id: cached_front.id(),
        policy_digest: unchanged.policy_digest.clone(),
        ..Default::default()
    };
    let cached_claims =
        verify_actr_assurance(&config, &cached, &cached_front.id(), now_ms()).unwrap();
    assert_eq!(
        cached_claims.result,
        AssuranceResult::PrecheckControlled as i32
    );
    let initial: GetActrAssuranceResponse = decode(
        cached_front
            .post(
                ASSURANCE_PATH,
                cached_front.wrap(ASSURANCE_PATH, lookup.clone()),
            )
            .await,
    )
    .await;
    assert_eq!(initial.assurance.as_ref(), Some(&cached));

    let db = platform::storage::db::Database::new(&harness.data_dir)
        .await
        .unwrap();
    let mut document: Value = serde_json::from_slice(&raw).unwrap();
    let mut local_front = json!({
        "href": "front.actr",
        "type": document["packages"]["front"]["type"],
        "dependencies": { "service": "service" },
        "local_path": {
            "signing_key_id": actr_pack::compute_key_id(key.verifying_key().as_bytes()),
            "allow_rebuild": true,
        },
    });
    replace_accepted_front(
        db.get_pool(),
        &mut signer,
        &keys,
        &mut document,
        local_front.clone(),
    )
    .await;
    let rebuild_evidence = front.evidence(
        7,
        &front_archive,
        &keel,
        &rules,
        &["host:service.call"],
        &[],
    );
    assert_unverified_package(&front.submit(&rebuild_evidence).await);

    let replacement = hex::encode(hash_bytes(&replacement_front_archive));
    assert_ne!(replacement, hex::encode(hash_bytes(&front_archive)));
    local_front["sha256"] = json!(replacement);
    local_front["local_path"]["allow_rebuild"] = json!(false);
    let updated = replace_accepted_front(
        db.get_pool(),
        &mut signer,
        &keys,
        &mut document,
        local_front,
    )
    .await;
    assert_eq!(updated.verifier.as_ref(), Some(&config));
    assert!(cached_claims.not_after_ms.saturating_sub(now_ms()) > rules.ttl().unwrap() / 3);
    rejected(
        cached_front
            .post(
                ASSURANCE_PATH,
                cached_front.wrap(ASSURANCE_PATH, lookup.clone()),
            )
            .await,
        StatusCode::CONFLICT,
        "ASSURANCE_PENDING",
    )
    .await;
    let after_switch = batch(
        &cached_front,
        &GetApplicationAssuranceRequest {
            policy_digest: unchanged.policy_digest.clone(),
            profile_sequence: updated.sequence,
            ..Default::default()
        },
    )
    .await;
    assert!(matches!(
        &after_switch.actrs[..],
        [ActrAssuranceItem {
            outcome: Some(actr_assurance_item::Outcome::UnavailableCode(code)), ..
        }] if code == "ASSURANCE_PENDING"
    ));

    let reevaluated = cached_front.submit(&unchanged).await;
    assert_unverified_package(&reevaluated);
    let new_claims =
        verify_actr_assurance(&config, &reevaluated, &cached_front.id(), now_ms()).unwrap();
    assert_eq!(new_claims.subject, cached_claims.subject);
    assert_ne!(reevaluated.signature, cached.signature);
    let current: GetActrAssuranceResponse = decode(
        cached_front
            .post(ASSURANCE_PATH, cached_front.wrap(ASSURANCE_PATH, lookup))
            .await,
    )
    .await;
    assert_eq!(current.assurance.as_ref(), Some(&reevaluated));
    harness.shutdown();
}
