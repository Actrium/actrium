use super::*;
use actr_protocol::{RealmSigningKeys, realm_membership::MembershipOp};
use issuer::app_profile::{realm_signing_key_id, unsigned_realm_signing_keys};
use loran_asp::{protocol::*, store::Store};
use platform::{realm::VerifierPolicyBinding, storage::db::Database};
use std::sync::atomic::Ordering;

const AFP_REALM: &str = "afp-verifier@localhost";
const LATER_REALM: &str = "later-verifier@localhost";

struct Instance {
    harness: LoranHarness,
    config: PathBuf,
    signer: SignerLink,
    asp_port: u16,
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = self.harness.child.kill();
        let _ = self.harness.child.wait();
    }
}

impl Instance {
    async fn start(
        rules: &PrecheckPolicy,
        next_rules: &PrecheckPolicy,
        hosts: &[HostManifest],
        artifacts: &[(&str, &[u8])],
        publisher: &SigningKey,
    ) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let port = choose_port();
        let (config, signer_port) = write_fullstack_config(dir, port, DEFAULT_TOKEN_TTL);
        let asp_port = choose_port();
        let signer = SignerLink::new().await;
        signer.target.store(signer_port, Ordering::Release);
        let data_dir = dir.join("data");
        let root_keys = {
            let storage = signer::storage::KeyStorage::from_config(
                &Default::default(),
                signer::crypto::KeyEncryptor::no_encryption(),
                &data_dir,
            )
            .await
            .unwrap();
            let name = realm_signing_key_id(PROVIDER_ID);
            let key = storage.ensure_named_key(&name).await.unwrap();
            let public = base64::engine::general_purpose::STANDARD
                .decode(&key.verifying_key)
                .unwrap()
                .try_into()
                .unwrap();
            let (mut member, payload) = unsigned_realm_signing_keys(&name, &public);
            member.signature.value = base64::engine::general_purpose::STANDARD
                .encode(storage.sign(key.key_id, payload.as_bytes()).await.unwrap());
            member
        };
        let (cert, key, _) = test_tls();
        let cert_path = dir.join("tls.pem");
        let key_path = dir.join("tls-key.pem");
        fs::write(&cert_path, cert).unwrap();
        fs::write(&key_path, key).unwrap();
        let mut parsed: toml::Value = fs::read_to_string(&config).unwrap().parse().unwrap();
        let http = parsed["bind"]["http"].as_table_mut().unwrap();
        http.insert("cert".into(), cert_path.display().to_string().into());
        http.insert("key".into(), key_path.display().to_string().into());
        fs::write(&config, toml::to_string(&parsed).unwrap()).unwrap();

        let mut ca = rcgen::CertificateParams::new(vec![]).unwrap();
        ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign];
        let ca_key = rcgen::KeyPair::generate().unwrap();
        fs::write(
            dir.join("agent-ca.pem"),
            ca.self_signed(&ca_key).unwrap().pem(),
        )
        .unwrap();
        fs::write(dir.join("agent-ca-key.pem"), ca_key.serialize_pem()).unwrap();
        fs::write(dir.join("password"), "testpassword123").unwrap();
        fs::write(
            dir.join("app-signing-keys.json"),
            serde_json::to_vec(&root_keys).unwrap(),
        )
        .unwrap();

        fs::write(dir.join("rules.json"), serde_json::to_vec(rules).unwrap()).unwrap();
        fs::write(
            dir.join("next-rules.json"),
            serde_json::to_vec(next_rules).unwrap(),
        )
        .unwrap();
        let mut mismatched = rules.clone();
        mismatched.host_catalogs[0].catalog_digest = "00".repeat(32);
        fs::write(
            dir.join("mismatched-rules.json"),
            serde_json::to_vec(&mismatched).unwrap(),
        )
        .unwrap();
        let host_paths: Vec<String> = hosts
            .iter()
            .enumerate()
            .map(|(i, host)| {
                let name = format!("host-{i}.json");
                fs::write(dir.join(&name), serde_json::to_vec(host).unwrap()).unwrap();
                name
            })
            .collect();
        let mut file = fs::OpenOptions::new().append(true).open(&config).unwrap();
        writeln!(
            file,
            r#"
[services.issuer.dependencies.signer]
endpoint = "http://{}"
timeout_seconds = 1
enable_tls = false

[services.verifier]
default_policy = "v1"

[services.verifier.policies.v1]
rules_file = "rules.json"
host_manifest_files = {host_paths:?}

[services.verifier.policies.v2]
rules_file = "next-rules.json"
host_manifest_files = {host_paths:?}

[services.verifier.policies.unavailable]
rules_file = "mismatched-rules.json"
host_manifest_files = {host_paths:?}

[services.asp]
listen = "127.0.0.1:{asp_port}"
public_url = "https://localhost:{asp_port}"
database = {:?}
tls_certificate = {cert_path:?}
tls_private_key = {key_path:?}
agent_ca = {:?}
agent_ca_key = {:?}
loran_url = "https://localhost:{port}"
loran_password_file = {:?}
loran_ca = {cert_path:?}
realm_signing_keys = {:?}
"#,
            signer.address,
            dir.join("asp.db"),
            dir.join("agent-ca.pem"),
            dir.join("agent-ca-key.pem"),
            dir.join("password"),
            dir.join("app-signing-keys.json"),
        )
        .unwrap();
        for (name, archive) in artifacts {
            let path = dir.join(format!("{name}.actr"));
            fs::write(&path, archive).unwrap();
            writeln!(
                file,
                "\n[[services.packages.artifacts]]\npath = {path:?}\npublisher_public_key = {:?}",
                base64::engine::general_purpose::STANDARD
                    .encode(publisher.verifying_key().to_bytes()),
            )
            .unwrap();
        }

        let log_path = dir.join("loran_fullstack.log");
        let child = spawn_loran(&config, &log_path);
        let mut instance = Self {
            harness: LoranHarness {
                tmp,
                port,
                tls: true,
                signer_port,
                log_path,
                data_dir,
                child,
            },
            config,
            signer,
            asp_port,
        };
        instance.wait().await;
        instance
    }

    async fn wait(&mut self) {
        let base = self.harness.base_url();
        let LoranHarness {
            signer_port,
            child,
            log_path,
            ..
        } = &mut self.harness;
        wait_for_signer_ready(&format!("http://127.0.0.1:{signer_port}"), child, log_path).await;
        wait_for_health(&format!("{base}/issuer/health"), child, log_path).await;
        wait_for_health(
            &format!("https://127.0.0.1:{}/healthz", self.asp_port),
            child,
            log_path,
        )
        .await;
    }

    async fn restart_with_default(&mut self, version: &str) {
        let mut config: toml::Value = fs::read_to_string(&self.config).unwrap().parse().unwrap();
        config["services"]["verifier"]["default_policy"] = version.into();
        self.harness.child.kill().unwrap();
        self.harness.child.wait().unwrap();
        fs::write(&self.config, toml::to_string(&config).unwrap()).unwrap();
        self.harness.child = spawn_loran(&self.config, &self.harness.log_path);
        self.wait().await;
    }

    async fn prepare_service(&self, archive: &[u8], publisher: &SigningKey) -> Uuid {
        // Enroll and report availability over ASP HTTPS and mutual TLS. The
        // test provides a prepared slot and registers reporters independently.
        let asp = format!("https://127.0.0.1:{}", self.asp_port);
        let store = Store::open(&self.harness.tmp.path().join("asp.db")).unwrap();
        let invitation = Uuid::new_v4().simple().to_string().repeat(2);
        store
            .invite(
                "Verifier test pool",
                &hex::encode(hash_bytes(invitation.as_bytes())),
            )
            .unwrap();
        let key = rcgen::KeyPair::generate().unwrap();
        let csr = rcgen::CertificateParams::new(vec!["localhost".to_owned()])
            .unwrap()
            .serialize_request(&key)
            .unwrap()
            .pem()
            .unwrap();
        let workload = actr_pack::inspect_actr_package(archive).unwrap().manifest;
        let profile = workload.workload.profile.clone();
        let resources = Resources::for_profile(&profile);
        let capacity = Capacity {
            backend: Backend::Vm,
            architecture: "x86_64".into(),
            cpu_millis: resources.cpu_millis,
            memory_bytes: resources.memory_bytes,
            storage_bytes: resources.storage_bytes,
            profiles: vec![profile.clone()],
            storage_class: None,
            kubernetes: None,
        };
        let enrollment: Enrollment = test_http_client()
            .post(format!("{asp}/v1/agent/enroll"))
            .json(&Enroll {
                invitation,
                csr,
                capacity: capacity.clone(),
                pool_id: None,
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        store.enable_pool(enrollment.pool_id, true).unwrap();
        let identity = format!("{}\n{}", enrollment.certificate, key.serialize_pem());
        reqwest::Client::builder()
            .use_rustls_tls()
            .add_root_certificate(reqwest::Certificate::from_der(&test_tls().2).unwrap())
            .identity(reqwest::Identity::from_pem(identity.as_bytes()).unwrap())
            .build()
            .unwrap()
            .post(format!("{asp}/v1/agent/{}/poll", enrollment.pool_id))
            .json(&Poll {
                capacity,
                reports: vec![],
                observations: vec![],
                busy: true,
                managed_service_invite_v1: true,
                ready_boot: None,
                fresh_asp_deployment_v1: false,
            })
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        store
            .prepare(
                Package {
                    name: "Verifier Service".into(),
                    profile,
                    service: Artifact {
                        sha256: hex::encode(hash_bytes(archive)),
                        actor_type: workload.actr_type(),
                        public_key: base64::engine::general_purpose::STANDARD
                            .encode(publisher.verifying_key().to_bytes()),
                        key_id: workload.signature.key_id,
                    },
                    front: None,
                    publisher_id: None,
                },
                "Verifier Service".into(),
                enrollment.pool_id,
                resources,
                "verifier-fixture",
                "verifier-fixture",
            )
            .unwrap()
            .id
    }
}

async fn json_response(response: reqwest::Response, expected: StatusCode) -> Value {
    let status = response.status();
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        status,
        expected,
        "{}",
        body["error"].as_str().unwrap_or_default()
    );
    body
}

async fn admin_token(client: &reqwest::Client, base: &str) -> String {
    let login = client
        .post(format!("{base}/admin/api/auth/login"))
        .json(&json!({ "password": "testpassword123" }))
        .send()
        .await
        .unwrap();
    json_response(login, StatusCode::OK).await["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn admin_status(client: &reqwest::Client, base: &str, token: &str) -> Value {
    let response = client
        .get(format!("{base}/admin/api/services/verifier"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    json_response(response, StatusCode::OK).await
}

async fn admin_ready(client: &reqwest::Client, base: &str, token: &str) -> Value {
    tokio::time::timeout(START_TIMEOUT, async {
        loop {
            let status = admin_status(client, base, token).await;
            if status["ready"] == true {
                return status;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("Verifier did not become ready")
}

async fn app_signing_keys(client: &reqwest::Client, base: &str) -> RealmSigningKeys {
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
    let (keys, _) = RealmSigningKeys::accept(&descriptor["app_signing_keys"], None).unwrap();
    keys
}

fn profile_url(base: &str, realm: &str) -> String {
    let (id, domain) = realm.split_once('@').unwrap();
    format!("{base}/actr/apps/{domain}/{id}")
}

async fn profile_bytes(client: &reqwest::Client, base: &str, realm: &str) -> Vec<u8> {
    client
        .get(profile_url(base, realm))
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

fn package_selection(base: &str, front_archive: &[u8], service_archive: &[u8]) -> Value {
    let archive_ref = |name: &str, archive: &[u8]| {
        let digest = hex::encode(hash_bytes(archive));
        json!({ "type": format!("{PUBLISHER}/{name}@1.0.0"), "sha256": digest,
                "href": format!("{base}/actr/packages/artifact?sha256={digest}") })
    };
    let mut front = archive_ref(FRONT, front_archive);
    front["dependencies"] = json!({"service":"service"});
    json!({
        "front_package": "front", "primary_package": "service",
        "packages": {"front": front, "service": archive_ref(SERVICE, service_archive)},
    })
}

struct DefaultFixture {
    instance: Instance,
    publisher: SigningKey,
    front_archive: Vec<u8>,
    service_archive: Vec<u8>,
    keel: HostManifest,
    rules: PrecheckPolicy,
    next_rules: PrecheckPolicy,
}

async fn start_with_default() -> DefaultFixture {
    let publisher = SigningKey::from_bytes(&[91; 32]);
    let front_archive =
        signed_front_archive(FRONT, SERVICE, &["host:service.call"], &[], &publisher);
    let service_archive = signed_service_archive(SERVICE, &["actr.receive"], true, &publisher);
    let keel = host(KEEL_PROFILE, &[("host:service.call", true)]);
    let rules = PrecheckPolicy {
        assurance_ttl_ms: "30000".into(),
        host_catalogs: vec![HostPolicy {
            workload_profile: KEEL_PROFILE.into(),
            catalog_digest: hex::encode(keel.catalog_digest()),
            capability_classes: [("host:service.call".into(), CapabilityClass::NoEgress)].into(),
        }],
    };
    let next_rules = PrecheckPolicy {
        assurance_ttl_ms: "40000".into(),
        ..rules.clone()
    };
    let instance = Instance::start(
        &rules,
        &next_rules,
        std::slice::from_ref(&keel),
        &[(FRONT, &front_archive), (SERVICE, &service_archive)],
        &publisher,
    )
    .await;

    DefaultFixture {
        instance,
        publisher,
        front_archive,
        service_archive,
        keel,
        rules,
        next_rules,
    }
}

#[tokio::test]
#[serial]
async fn package_profile_routes_external_requests_without_a_local_store() {
    let DefaultFixture { instance, .. } = start_with_default().await;
    let base = instance.harness.base_url();
    let client = test_http_client();
    let token = admin_token(&client, &base).await;
    let url = format!(
        "{base}/admin/api/services/asp/package-profile?service_digest={}",
        "a".repeat(64)
    );
    let get = |url: String| client.get(url).bearer_auth(&token).send();
    assert_eq!(
        get(url.clone()).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    // An unknown external ID must reach ASP's publisher registry instead of failing
    // at the missing local store. The ASP tests exercise a registered HTTP source.
    let response = get(format!("{url}&publisher_id={}", Uuid::new_v4()))
        .await
        .unwrap();
    let body = json_response(response, StatusCode::CONFLICT).await;
    assert_eq!(body["error"], "unknown actr publisher");
}

/// Pause only the admin RPC. Forward health checks, key provisioning and
/// signing to the disposable Loran's real Signer without waiting on this gate.
#[tokio::test]
#[serial]
async fn pending_admin_key_lookup_does_not_block_assurance_signing() {
    use tokio::sync::{mpsc, oneshot};
    use tonic::transport::{
        Endpoint, Server,
        server::{TcpConnectInfo, TcpIncoming},
    };
    use tower::ServiceExt as _;

    let DefaultFixture {
        mut instance,
        publisher,
        front_archive,
        service_archive,
        keel,
        rules,
        ..
    } = start_with_default().await;
    let incoming = TcpIncoming::bind(([127, 0, 0, 1], 0).into()).unwrap();
    let proxy_port = incoming.local_addr().unwrap().port();
    let signer =
        Endpoint::from_shared(format!("http://127.0.0.1:{}", instance.harness.signer_port))
            .unwrap()
            .connect_lazy();
    let (started, mut pending) = mpsc::unbounded_channel();
    let proxy = tower::service_fn(move |request: axum::http::Request<tonic::body::Body>| {
        let started = started.clone();
        let signer = signer.clone();
        async move {
            if request.uri().path() == "/signer.v1.Signer/LookupNamedKeys" {
                let peer = request
                    .extensions()
                    .get::<TcpConnectInfo>()
                    .unwrap()
                    .remote_addr()
                    .unwrap();
                let (release, wait) = oneshot::channel::<()>();
                started.send((peer, release)).unwrap();
                let _ = wait.await;
            }
            signer.oneshot(request).await
        }
    });
    let server = tokio::spawn(Server::builder().serve_with_incoming(proxy, incoming));
    // Reconnect every client through the proxy before provisioning this Realm.
    instance.signer.target.store(proxy_port, Ordering::Release);
    instance.restart_with_default("v1").await;

    let client = test_http_client();
    let base = instance.harness.base_url();
    let token = admin_token(&client, &base).await;
    admin_ready(&client, &base, &token).await;
    let mut body = package_selection(&base, &front_archive, &service_archive);
    body["app_id"] = json!(REALM);
    body["application_template_id"] = json!("precheck");
    let created = create_provider_realm_with(&client, &base, &token, body).await;
    let label = "concurrent-verifier";
    assert_eq!(
        join(
            &base,
            REALM,
            created["owner_invite"].as_str().unwrap(),
            label
        )
        .await
        .0,
        StatusCode::OK
    );
    let front =
        Reporter::register(&instance.harness, REALM, &front_archive, &publisher, label).await;
    let keys = app_signing_keys(&client, &base).await;
    let profile =
        AppProfile::verify(&profile_bytes(&client, &base, REALM).await, REALM, &keys).unwrap();
    let verifier = profile.verifier.unwrap();

    let mut lookup_peer = None;
    for revision in 1..=2 {
        // Each fresh revision requires a real signature, even within the cache TTL.
        let evidence = front.evidence(
            revision,
            &front_archive,
            &keel,
            &rules,
            &["host:service.call"],
            &[],
        );
        let status = admin_status(&client, &base, &token);
        tokio::pin!(status);
        let (peer, release) = tokio::select! {
            result = &mut status => panic!("admin returned before lookup: {result}"),
            event = tokio::time::timeout(START_TIMEOUT, pending.recv()) => event.unwrap().unwrap(),
        };
        assert_eq!(
            *lookup_peer.get_or_insert(peer),
            peer,
            "admin client must be reused"
        );
        let assurance = tokio::select! {
            biased;
            result = &mut status => panic!("admin finished before fresh Assurance: {result}"),
            signed = front.submit(&evidence) => signed,
        };
        let claims = verify_actr_assurance(&verifier, &assurance, &front.id(), now_ms()).unwrap();
        assert_eq!(claims.subject, evidence.state);
        release
            .send(())
            .expect("lookup still pending after signing");
        let result = status.await;
        assert_eq!(result["realms"][0]["profile_status"], "published");
        assert_eq!(result["enabled_realm_count"], 1);
    }
    server.abort();
}

#[tokio::test]
#[serial]
async fn verifier_admin_requires_the_current_signer_key_without_creating_it() {
    let DefaultFixture {
        instance,
        front_archive: front,
        service_archive: service,
        ..
    } = start_with_default().await;
    let client = test_http_client();
    let base = instance.harness.base_url();
    let token = admin_token(&client, &base).await;
    admin_ready(&client, &base, &token).await;
    for realm in [REALM, AFP_REALM] {
        let mut body = package_selection(&base, &front, &service);
        body["app_id"] = json!(realm);
        body["application_template_id"] = json!("precheck");
        create_provider_realm_with(&client, &base, &token, body).await;
    }
    let read = || admin_status(&client, &base, &token);
    let assert_status = |status: Value, expected: &str, count: usize| {
        let row = status["realms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["realm"] == REALM)
            .unwrap();
        assert_eq!(row["profile_status"], expected, "{status}");
        assert_eq!(row["enabled"], expected == "published");
        assert_eq!(status["enabled_realm_count"], count, "{status}");
    };
    assert_status(read().await, "published", 2);
    instance.signer.set_online(false);
    assert_status(read().await, "key_unverified", 0);
    instance.signer.set_online(true);
    assert_status(admin_ready(&client, &base, &token).await, "published", 2);

    // Simulate a valid domain signature over another Realm's Verifier key.
    let keys = app_signing_keys(&client, &base).await;
    let original = profile_bytes(&client, &base, REALM).await;
    let other = AppProfile::verify(
        &profile_bytes(&client, &base, AFP_REALM).await,
        AFP_REALM,
        &keys,
    )
    .unwrap();
    let mut doc: Value = serde_json::from_slice(&original).unwrap();
    let other_key = other.verifier.unwrap().public_key;
    assert_ne!(doc["verifier"]["public_key"], other_key);
    doc["verifier"]["public_key"] = json!(other_key);
    let mut signature = doc.as_object_mut().unwrap().remove("signature").unwrap();
    let dir = &instance.harness.data_dir;
    let signer_db = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new().filename(dir.join("signer_keys.db")),
    )
    .await
    .unwrap();
    let key_id: i64 = sqlx::query_scalar("SELECT key_id FROM key_names WHERE name = ?")
        .bind(signature["key_id"].as_str().unwrap())
        .fetch_one(&signer_db)
        .await
        .unwrap();
    let mut signer = GrpcClient::new(&GrpcClientConfig {
        endpoint: format!("http://127.0.0.1:{}", instance.harness.signer_port),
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
    let signed = signer
        .sign(
            key_id as u32,
            actr_protocol::app_profile::jcs(&doc).as_bytes(),
        )
        .await
        .unwrap();
    signature["value"] = json!(base64::engine::general_purpose::STANDARD.encode(signed));
    doc["signature"] = signature;
    let db = Database::new(dir).await.unwrap();
    let install = async |raw: Vec<u8>| {
        AppProfile::verify(&raw, REALM, &keys).unwrap();
        let result =
            sqlx::query("UPDATE realm_profile SET digest = ?, document = ? WHERE realm = ?")
                .bind(hex::encode(hash_bytes(&raw)))
                .bind(String::from_utf8(raw).unwrap())
                .bind(REALM)
                .execute(db.get_pool())
                .await
                .unwrap();
        assert_eq!(result.rows_affected(), 1);
    };
    install(doc.to_string().into_bytes()).await;
    assert_status(read().await, "out_of_date", 1);
    install(original).await;
    assert_status(read().await, "published", 2);

    // Hide the name in this disposable Signer. Status reads must not restore it.
    let name = format!("realm-verifier:{REALM}");
    let changed = sqlx::query("UPDATE key_names SET name = 'hidden' WHERE name = ?")
        .bind(&name)
        .execute(&signer_db)
        .await
        .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    assert_status(read().await, "key_missing", 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM key_names WHERE name = ?")
            .bind(&name)
            .fetch_one(&signer_db)
            .await
            .unwrap(),
        0
    );
}

#[test]
fn bundled_policy_matches_engine_enabled_service_catalogs() {
    use actr_hyper::verifier::{oci_host_manifest, wasm_host_manifest};
    use platform::config::verifier::VerifierConfig;

    let config = VerifierConfig {
        default_policy: Some("bundled-v1".into()),
        ..Default::default()
    };
    let policies = config.load(std::path::Path::new("."), String::new());
    let policy = policies.default_policy().unwrap().1.unwrap();
    for mut host in [wasm_host_manifest(), oci_host_manifest()] {
        // Engine support depends on build flags and the target OS of the test runner.
        for enabled in host.catalog.capabilities.values_mut() {
            *enabled = true;
        }
        assert!(
            policy
                .catalog(&host.workload_profile, &host.catalog_digest())
                .is_some()
        );
    }
}

#[tokio::test]
#[serial]
async fn bundled_policy_serves_keel_without_deployed_manifests() {
    let publisher = SigningKey::from_bytes(&[91; 32]);
    let front = signed_front_archive(
        FRONT,
        SERVICE,
        &["host:service.call"],
        &["Text"],
        &publisher,
    );
    let service = signed_service_archive(SERVICE, &["actr.receive"], true, &publisher);
    let harness = LoranHarness::start_configured(
        DEFAULT_TOKEN_TTL,
        None,
        false,
        true,
        false,
        None,
        |dir, config, _| {
            let mut file = fs::OpenOptions::new().append(true).open(config).unwrap();
            writeln!(
                file,
                "\n[services.verifier]\ndefault_policy = \"bundled-v1\""
            )
            .unwrap();
            for (name, bytes) in [(FRONT, &front), (SERVICE, &service)] {
                let path = dir.join(format!("{name}.actr"));
                fs::write(&path, bytes).unwrap();
                writeln!(
                    file,
                    "[[services.packages.artifacts]]\npath = {path:?}\npublisher_public_key = {:?}",
                    base64::engine::general_purpose::STANDARD
                        .encode(publisher.verifying_key().as_bytes())
                )
                .unwrap();
            }
        },
    )
    .await;
    let client = test_http_client();
    let base = harness.base_url();
    let token = admin_token(&client, &base).await;
    let rules = PrecheckPolicy::parse(include_bytes!(
        "../../../loran-platform/verifier/v1/rules.json"
    ))
    .unwrap();
    let ready = admin_ready(&client, &base, &token).await;
    assert_eq!(
        ready["default_policy"],
        json!({"version":"bundled-v1", "digest":hex::encode(rules.digest())})
    );
    let mut body = package_selection(&base, &front, &service);
    body["app_id"] = json!(REALM);
    body["application_template_id"] = json!("precheck");
    let created = create_provider_realm_with(&client, &base, &token, body).await;
    let label = "bundled-verifier";
    assert_eq!(
        join(
            &base,
            REALM,
            created["owner_invite"].as_str().unwrap(),
            label
        )
        .await
        .0,
        StatusCode::OK
    );
    let reporter = Reporter::register(&harness, REALM, &front, &publisher, label).await;
    let host = parse_host_manifest(include_bytes!(
        "../../../loran-platform/verifier/v1/keel-host.json"
    ))
    .unwrap();
    let mut evidence =
        reporter.evidence(1, &front, &host, &rules, &["host:service.call"], &["Text"]);
    assert_eq!(
        reporter.submit(&evidence).await.claims.unwrap().result,
        AssuranceResult::PrecheckControlled as i32
    );
    // Older clients still sign the optional build field. It cannot affect the verdict.
    evidence.state.as_mut().unwrap().revision = 2;
    evidence.host.as_mut().unwrap().host_build_digest = Some(vec![42; 32].into());
    refresh_digest(&mut evidence);
    assert_eq!(
        reporter.submit(&evidence).await.claims.unwrap().result,
        AssuranceResult::PrecheckControlled as i32
    );
    // A missing or mismatched catalog blocks even an otherwise clean Front.
    for (revision, digest) in [(3, None), (4, Some(vec![0; 32].into()))] {
        evidence.state.as_mut().unwrap().revision = revision;
        evidence.capabilities.as_mut().unwrap().catalog_digest = digest;
        refresh_digest(&mut evidence);
        let claims = reporter.submit(&evidence).await.claims.unwrap();
        assert_eq!(claims.result, AssuranceResult::Uncontrolled as i32);
        assert_eq!(claims.findings[0].code, "UNKNOWN_HOST_CAPABILITY_CATALOG");
    }
}

#[tokio::test]
#[serial]
async fn new_realms_serve_verifier_from_the_first_profile_through_asp_and_afp() {
    let DefaultFixture {
        mut instance,
        publisher,
        front_archive,
        service_archive,
        keel,
        rules,
        next_rules,
    } = start_with_default().await;
    let original_pid = instance.harness.child.id();
    let original_config = fs::read(&instance.config).unwrap();
    let original_mtime = fs::metadata(&instance.config).unwrap().modified().unwrap();
    let db = Database::new(&instance.harness.data_dir).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM realm")
            .fetch_one(db.get_pool())
            .await
            .unwrap(),
        0
    );

    let client = test_http_client();
    let base = instance.harness.base_url();
    let token = admin_token(&client, &base).await;
    let ready = admin_ready(&client, &base, &token).await;
    assert_eq!(
        ready["default_policy"],
        json!({ "version": "v1", "digest": hex::encode(rules.digest()) })
    );
    assert_eq!(ready["enabled_realm_count"], 0);
    assert_eq!(ready["realms"], json!([]));
    let endpoint = format!("https://localhost:{}{VERIFIER_PATH}", instance.harness.port);

    let selection = package_selection(&base, &front_archive, &service_archive);
    let template = json_response(
        client
            .post(format!("{base}/admin/api/application-templates"))
            .bearer_auth(&token)
            .json(&json!({ "name": "Verifier test app", "selection": selection }))
            .send()
            .await
            .unwrap(),
        StatusCode::CREATED,
    )
    .await;
    let service_id = instance.prepare_service(&service_archive, &publisher).await;

    let request_id = Uuid::new_v4();
    let asp_realm = format!("app-{}@localhost", request_id.simple());
    let application = json!({
        "name": "ASP Verifier", "request_id": request_id, "service_id": service_id,
        "template_id": template["id"], "open": true,
    });
    let asp_create = || {
        client
            .post(format!("{base}/admin/api/services/asp/applications"))
            .bearer_auth(&token)
            .json(&application)
            .send()
    };
    let afp_body = |realm: &str| json!({ "app_id": realm, "template_id": template["id"] });

    instance.signer.set_online(false);
    let unavailable =
        json_response(asp_create().await.unwrap(), StatusCode::SERVICE_UNAVAILABLE).await;
    assert!(
        unavailable["error"]
            .as_str()
            .unwrap()
            .contains("App Profile not signed")
    );
    assert!(
        VerifierPolicyBinding::get(&asp_realm, db.get_pool())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        client
            .get(profile_url(&base, &asp_realm))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    instance.signer.set_online(true);
    admin_ready(&client, &base, &token).await;
    let receipt = json_response(asp_create().await.unwrap(), StatusCode::ACCEPTED).await;
    assert_eq!(receipt["id"], request_id.to_string());
    assert_eq!(receipt["service_id"], service_id.to_string());
    let queued = sqlx::query_scalar::<_, bool>(
        "SELECT queued FROM asp_application_dispatch WHERE operation_id = ?",
    )
    .bind(request_id.to_string())
    .fetch_one(db.get_pool())
    .await
    .unwrap();
    assert!(
        queued,
        "the ASP deployment was not accepted by its HTTPS dispatcher"
    );
    assert_eq!(
        json_response(asp_create().await.unwrap(), StatusCode::ACCEPTED).await["id"],
        receipt["id"]
    );

    let created = create_provider_realm_with(&client, &base, &token, afp_body(AFP_REALM)).await;
    assert_eq!(created["app"]["app_id"], AFP_REALM);
    assert_eq!(instance.harness.child.id(), original_pid);
    assert!(instance.harness.child.try_wait().unwrap().is_none());
    assert_eq!(fs::read(&instance.config).unwrap(), original_config);
    assert_eq!(
        fs::metadata(&instance.config).unwrap().modified().unwrap(),
        original_mtime
    );

    let keys = app_signing_keys(&client, &base).await;

    let open_label = "asp-verifier-test";
    let mut join_request = membership_request(MembershipOp::Join, &asp_realm);
    join_request.public_key = Some(
        base64::engine::general_purpose::STANDARD
            .encode(client_key(open_label).verifying_key().as_bytes()),
    );
    assert_eq!(
        membership(&base, join_request, open_label).await.0,
        StatusCode::OK
    );
    let afp_label = "afp-verifier-test";
    assert_eq!(
        join(
            &base,
            AFP_REALM,
            created["owner_invite"].as_str().unwrap(),
            afp_label
        )
        .await
        .0,
        StatusCode::OK
    );

    let mut observed = Vec::new();
    let mut verifier_keys = HashSet::new();
    for (realm, label) in [(&asp_realm[..], open_label), (AFP_REALM, afp_label)] {
        let signed = profile_bytes(&client, &base, realm).await;
        let profile = AppProfile::verify(&signed, realm, &keys).unwrap();
        assert_eq!(profile.sequence, 1);
        let verifier = profile.verifier.unwrap();
        assert_eq!(verifier.url, endpoint);
        assert_eq!(verifier.policy_bytes().unwrap(), rules.digest());
        assert!(verifier_keys.insert(verifier.public_key.clone()));
        let binding = VerifierPolicyBinding::get(realm, db.get_pool())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(binding.policy_version, "v1");
        assert_eq!(binding.policy_digest, rules.digest());
        let reporter =
            Reporter::register(&instance.harness, realm, &front_archive, &publisher, label).await;
        let evidence = reporter.evidence(
            1,
            &front_archive,
            &keel,
            &rules,
            &["host:service.call"],
            &[],
        );
        let assurance = reporter.submit(&evidence).await;
        verify_actr_assurance(&verifier, &assurance, &reporter.id(), now_ms()).unwrap();
        let query = GetApplicationAssuranceRequest {
            profile_sequence: profile.sequence,
            policy_digest: rules.digest().to_vec().into(),
            ..Default::default()
        };
        let batch: GetApplicationAssuranceResponse = decode(
            reporter
                .post(
                    APPLICATION_PATH,
                    reporter.wrap(APPLICATION_PATH, query.clone()),
                )
                .await,
        )
        .await;
        assert!(matches!(batch.application_outcome,
            Some(get_application_assurance_response::ApplicationOutcome::ApplicationUnavailableCode(ref code))
            if code == "MEMBERS_UNCONFIRMED"));
        let node = batch
            .actrs
            .iter()
            .find(|node| node.actr_id == reporter.id())
            .unwrap();
        let Some(actr_assurance_item::Outcome::Assurance(node)) = &node.outcome else {
            panic!("no signed node assurance in batch");
        };
        verify_actr_assurance(&verifier, node, &reporter.id(), now_ms()).unwrap();
        observed.push((realm.to_owned(), signed, reporter, evidence, verifier));
    }
    let ready = admin_ready(&client, &base, &token).await;
    assert_eq!(ready["enabled_realm_count"], 2);
    assert!(ready["realms"].as_array().unwrap().iter().all(|row| {
        row["enabled"] == true
            && row["policy_version"] == "v1"
            && row["profile_status"] == "published"
    }));

    // A bad new default affects only creation. The existing bindings and
    // profiles remain usable and are never assigned the new version.
    instance.restart_with_default("unavailable").await;
    let token = admin_token(&client, &base).await;
    let ready = admin_ready(&client, &base, &token).await;
    assert_eq!(
        ready["default_policy"],
        json!({ "version": "unavailable", "digest": null })
    );
    assert_eq!(ready["enabled_realm_count"], 2);
    let failed = json_response(
        client
            .post(format!("{base}/admin/api/apps"))
            .bearer_auth(&token)
            .json(&afp_body(LATER_REALM))
            .send()
            .await
            .unwrap(),
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .contains("Default Verifier policy")
    );
    assert!(
        VerifierPolicyBinding::get(LATER_REALM, db.get_pool())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        client
            .get(profile_url(&base, LATER_REALM))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    instance.restart_with_default("v2").await;
    let token = admin_token(&client, &base).await;
    assert_eq!(
        admin_ready(&client, &base, &token).await["enabled_realm_count"],
        2
    );
    for (realm, signed, reporter, evidence, verifier) in observed {
        assert_eq!(profile_bytes(&client, &base, &realm).await, signed);
        let binding = VerifierPolicyBinding::get(&realm, db.get_pool())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(binding.policy_version, "v1");
        // Fresh state evidence remains verifiable with v1 even after restart.
        let mut evidence = evidence;
        evidence.state.as_mut().unwrap().revision = 2;
        refresh_digest(&mut evidence);
        let assurance = reporter.submit(&evidence).await;
        verify_actr_assurance(&verifier, &assurance, &reporter.id(), now_ms()).unwrap();
    }

    create_provider_realm_with(&client, &base, &token, afp_body(LATER_REALM)).await;
    let new = profile_bytes(&client, &base, LATER_REALM).await;
    let profile = AppProfile::verify(&new, LATER_REALM, &keys).unwrap();
    assert_eq!(profile.sequence, 1);
    assert_eq!(
        profile.verifier.unwrap().policy_bytes().unwrap(),
        next_rules.digest()
    );
    let binding = VerifierPolicyBinding::get(LATER_REALM, db.get_pool())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(binding.policy_version, "v2");
    assert_eq!(
        admin_ready(&client, &base, &token).await["enabled_realm_count"],
        3
    );
}

// The upload endpoint validates the current SDK export, unlike the legacy
// component used in static-package fixtures. Generate it without a guest build.
fn publishable_service(publisher: &SigningKey) -> Vec<u8> {
    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve
        .push_str(
            "actr-workload.wit",
            actr_framework::guest::WASM_WORKLOAD_WIT,
        )
        .unwrap();
    let world = resolve
        .select_world(&[pkg], Some("actr-workload-guest-v2"))
        .unwrap();
    let mut module =
        wit_component::dummy_module(&resolve, world, wit_parser::ManglingAndAbi::Standard32);
    wit_component::embed_component_metadata(
        &mut module,
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
    )
    .unwrap();
    let wasm = wit_component::ComponentEncoder::default()
        .module(&module)
        .unwrap()
        .encode()
        .unwrap();
    let mut manifest = ActrPackageManifest::from_toml(include_str!(
        "../../../actr-pack/tests/fixtures/registration-v2.toml"
    ))
    .unwrap();
    manifest.actr.publisher = PUBLISHER.into();
    manifest.actr.name = SERVICE.into();
    manifest.host.required_capabilities = vec!["actr.receive".into()];
    pack_actr_package(&ActrPackOptions {
        payloads: [(manifest.workload.entry.clone(), wasm)].into(),
        manifest,
        signing_key: publisher.clone(),
    })
    .unwrap()
}

#[tokio::test]
#[serial]
async fn verifier_checks_published_packages_and_rechecks_trust_without_restart() {
    let publisher = SigningKey::from_bytes(&[91; 32]);
    let wasm = host(
        WASM_PROFILE,
        &[("actr.receive", true), (WASM_DATA_STREAM_CAPABILITY, true)],
    );
    check_published_service(
        &publisher,
        publishable_service(&publisher),
        wasm,
        WASM_DATA_STREAM_CAPABILITY,
        Some(CapabilityClass::NoEgress),
        true,
    )
    .await;
}

#[tokio::test]
#[serial]
async fn verifier_checks_published_oci_permissions_and_rechecks_trust() {
    use actr_pack::oci::{ACTR_RECEIVE, image_fixture, pack_oci_package};
    let publisher = SigningKey::from_bytes(&[91; 32]);
    let dir = tempfile::tempdir().unwrap();
    let diff_id = format!("sha256:{}", hex::encode(hash_bytes(&[0; 1024])));
    let mut manifest = image_fixture(dir.path(), diff_id);
    manifest.actr.publisher = PUBLISHER.into();
    manifest.actr.name = SERVICE.into();
    manifest.host.required_capabilities =
        vec![ACTR_RECEIVE.into(), OCI_GUEST_LOG_CAPABILITY.into()];
    let mut proto = manifest.files[0].clone();
    proto.path = "contracts/ping.proto".into();
    proto.role = "contract".into();
    proto.media_type = "text/x-protobuf".into();
    manifest.workload.rpc_contract = Some(proto.path.clone());
    fs::create_dir(dir.path().join("contracts")).unwrap();
    fs::write(dir.path().join(&proto.path), PING_PROTO).unwrap();
    manifest.files.push(proto);
    let mut no_log_manifest = manifest.clone();
    no_log_manifest.host.required_capabilities = vec![ACTR_RECEIVE.into()];
    let no_log_archive = pack_oci_package(
        no_log_manifest,
        dir.path(),
        &publisher,
        std::io::Cursor::new(Vec::new()),
        Default::default(),
    )
    .unwrap()
    .into_inner();
    let archive = pack_oci_package(
        manifest,
        dir.path(),
        &publisher,
        std::io::Cursor::new(Vec::new()),
        Default::default(),
    )
    .unwrap()
    .into_inner();
    let oci = host(
        OCI_PROFILE,
        &[(ACTR_RECEIVE, true), (OCI_GUEST_LOG_CAPABILITY, true)],
    );
    for class in [
        None,
        Some(CapabilityClass::PossibleEgress),
        Some(CapabilityClass::NoEgress),
    ] {
        check_published_service(
            &publisher,
            archive.clone(),
            oci.clone(),
            OCI_GUEST_LOG_CAPABILITY,
            class,
            true,
        )
        .await;
    }
    check_published_service(
        &publisher,
        no_log_archive,
        oci,
        OCI_GUEST_LOG_CAPABILITY,
        Some(CapabilityClass::NoEgress),
        false,
    )
    .await;
}

async fn check_published_service(
    publisher: &SigningKey,
    service_archive: Vec<u8>,
    service_host: HostManifest,
    implicit: &str,
    class: Option<CapabilityClass>,
    declared: bool,
) {
    let front_archive =
        signed_front_archive(FRONT, SERVICE, &["host:service.call"], &[], publisher);
    let keel = host(KEEL_PROFILE, &[("host:service.call", true)]);
    let rules = PrecheckPolicy {
        assurance_ttl_ms: "30000".into(),
        host_catalogs: [&keel, &service_host]
            .into_iter()
            .map(|host| HostPolicy {
                workload_profile: host.workload_profile.clone(),
                catalog_digest: hex::encode(host.catalog_digest()),
                capability_classes: host
                    .catalog
                    .capabilities
                    .keys()
                    .filter_map(|name| {
                        let risk = if name == implicit {
                            class?
                        } else {
                            CapabilityClass::NoEgress
                        };
                        Some((name.clone(), risk))
                    })
                    .collect(),
            })
            .collect(),
    };
    let harness = LoranHarness::start_configured(DEFAULT_TOKEN_TTL, None, false, true, true, None, |dir, config, _| {
        fs::write(dir.join("rules.json"), serde_json::to_vec(&rules).unwrap()).unwrap();
        fs::write(dir.join("keel.json"), serde_json::to_vec(&keel).unwrap()).unwrap();
        fs::write(dir.join("service.json"), serde_json::to_vec(&service_host).unwrap()).unwrap();
        let mut file = fs::OpenOptions::new().append(true).open(config).unwrap();
        writeln!(file, "\n[services.verifier.realms.\"{REALM}\"]\nrules_file = \"rules.json\"\nhost_manifest_files = [\"keel.json\", \"service.json\"]").unwrap();
    }).await;
    let base = harness.base_url();
    let client = test_http_client();
    let token = admin_token(&client, &base).await;
    for archive in [&front_archive, &service_archive] {
        let response = client
            .post(format!("{base}/admin/api/packages"))
            .bearer_auth(&token)
            .header("content-type", "application/octet-stream")
            .header(
                "x-actr-publisher-key",
                hex::encode(publisher.verifying_key().as_bytes()),
            )
            .body(archive.clone())
            .send()
            .await
            .unwrap();
        json_response(response, StatusCode::OK).await;
    }
    let db = Database::new(&harness.data_dir).await.unwrap();
    let service_digest = hex::encode(hash_bytes(&service_archive));
    let recorded = async || {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM verified_package_manifest WHERE archive_sha256 = ?",
        )
        .bind(&service_digest)
        .fetch_one(db.get_pool())
        .await
        .unwrap()
    };
    // Publication persists facts even before the first evidence submission.
    assert_eq!(recorded().await, 1);
    let mut body = package_selection(&base, &front_archive, &service_archive);
    body["app_id"] = json!(REALM);
    body["application_template_id"] = json!("precheck");
    let created = create_provider_realm_with(&client, &base, &token, body).await;
    let label = "published-verifier";
    assert_eq!(
        join(
            &base,
            REALM,
            created["owner_invite"].as_str().unwrap(),
            label
        )
        .await
        .0,
        StatusCode::OK
    );
    let front = Reporter::register(&harness, REALM, &front_archive, publisher, label).await;
    let service = Reporter::register_with_access(
        &harness,
        REALM,
        &service_archive,
        publisher,
        label,
        Some(FRONT),
    )
    .await;
    let profile = AppProfile::verify(
        &profile_bytes(&client, &base, REALM).await,
        REALM,
        &app_signing_keys(&client, &base).await,
    )
    .unwrap();
    let config = profile.verifier.unwrap();
    let evidence = front.evidence(
        1,
        &front_archive,
        &keel,
        &rules,
        &["host:service.call"],
        &[],
    );
    let requested = if declared {
        vec!["actr.receive", implicit]
    } else {
        vec!["actr.receive"]
    };
    let service_evidence =
        service.evidence(1, &service_archive, &service_host, &rules, &requested, &[]);
    // An operator-supplied upload key alone cannot establish package verification.
    assert_unverified_package(&front.submit(&evidence).await);
    let registry = loran_publisher_registry::PublisherRegistryManager::new(db.get_pool().clone());
    let root = SigningKey::from_bytes(&[42; 32]);
    let now = chrono::Utc::now();
    let key =
        base64::engine::general_purpose::STANDARD.encode(publisher.verifying_key().as_bytes());
    let mut document = json!({
        "schema": "actr.publisher/v1", "domain": PUBLISHER, "sequence": 1,
        "profile_issued_at": (now - chrono::Duration::minutes(1)).to_rfc3339(),
        "profile_expires_at": (now + chrono::Duration::days(1)).to_rfc3339(),
        "profile_signing_keys": [{"id":"root", "algorithm":"Ed25519", "status":"active",
            "public_key":base64::engine::general_purpose::STANDARD.encode(root.verifying_key().as_bytes())}],
        "keys": [{"id":actr_pack::compute_key_id(publisher.verifying_key().as_bytes()),
            "algorithm":"Ed25519", "public_key":key, "status":"active"}],
    });
    actr_protocol::app_profile::sign_document(&mut document, "root", &root);
    let publisher_profile: actr_protocol::PublisherProfile =
        serde_json::from_value(document).unwrap();
    let keys = publisher_profile.verify(PUBLISHER, now).unwrap();
    let record = registry
        .register_publisher(PUBLISHER, &publisher_profile, &keys)
        .await
        .unwrap();
    // Use a fresh revision so these rejections cannot come from the replay check.
    for mismatch in [
        front.evidence(2, &front_archive, &keel, &rules, &[], &[]),
        front.evidence(
            2,
            &front_archive,
            &keel,
            &rules,
            &["host:service.call"],
            &["Text"],
        ),
    ] {
        rejected(
            front
                .post(STATE_PATH, front.wrap(STATE_PATH, mismatch))
                .await,
            StatusCode::BAD_REQUEST,
            "EVIDENCE_INVALID",
        )
        .await;
    }
    // Missing a requested capability and inventing an unrequested capability
    // are both rejected against the signed manifest.
    let mismatch = if declared {
        vec!["actr.receive"]
    } else {
        vec!["actr.receive", implicit]
    };
    let omitted = service.evidence(2, &service_archive, &service_host, &rules, &mismatch, &[]);
    rejected(
        service
            .post(STATE_PATH, service.wrap(STATE_PATH, omitted))
            .await,
        StatusCode::BAD_REQUEST,
        "EVIDENCE_INVALID",
    )
    .await;
    front.submit(&evidence).await;
    let assurance = service.submit(&service_evidence).await;
    if class != Some(CapabilityClass::NoEgress) {
        let claims = verify_actr_assurance(&config, &assurance, &service.id(), now_ms()).unwrap();
        let (result, code) = if class.is_none() {
            (
                AssuranceResult::PrecheckControlled,
                "UNCLASSIFIED_CAPABILITY",
            )
        } else {
            (AssuranceResult::Uncontrolled, "POSSIBLE_EGRESS")
        };
        assert_eq!(claims.result, result as i32);
        assert!(
            claims.findings.iter().any(|finding| finding.code == code
                && finding.capability_id.as_deref() == Some(implicit))
        );
        return;
    }
    let batch = async || -> GetApplicationAssuranceResponse {
        let request = GetApplicationAssuranceRequest {
            profile_sequence: profile.sequence,
            policy_digest: rules.digest().to_vec().into(),
            service_actr_id: Some(service.id()),
            ..Default::default()
        };
        decode(
            front
                .post(APPLICATION_PATH, front.wrap(APPLICATION_PATH, request))
                .await,
        )
        .await
    };
    let response = batch().await;
    assert_eq!(response.actrs.len(), 2);
    for row in response.actrs {
        let Some(actr_assurance_item::Outcome::Assurance(node)) = row.outcome else {
            panic!("missing assurance")
        };
        let claims = verify_actr_assurance(&config, &node, &row.actr_id, now_ms()).unwrap();
        assert_eq!(
            claims.result,
            AssuranceResult::PrecheckControlled as i32,
            "{claims:?}"
        );
    }

    // Prechecks assess published permissions. A same-size payload change is
    // detected on download, without assembly on reports or assurance queries.
    let store = actr_pack::oci::delta::Store::new(harness.tmp.path().join("packages"));
    let index = store.index(&service_digest).unwrap();
    let path = store.blob_path(&index.segments[0].sha256).unwrap();
    let mut bytes = fs::read(&path).unwrap();
    bytes[0] ^= 1;
    fs::write(&path, &bytes).unwrap();
    assert_eq!(
        service
            .submit(&service_evidence)
            .await
            .claims
            .unwrap()
            .result,
        AssuranceResult::PrecheckControlled as i32
    );
    assert!(
        batch()
            .await
            .actrs
            .iter()
            .any(|row| row.actr_id == service.id()
                && matches!(
                    row.outcome,
                    Some(actr_assurance_item::Outcome::Assurance(_))
                ))
    );
    let download = client
        .get(format!(
            "{base}/actr/packages/artifact?sha256={service_digest}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), StatusCode::SERVICE_UNAVAILABLE);

    // Legacy entries cannot be backfilled from the catalog or damaged blobs.
    sqlx::query("DELETE FROM verified_package_manifest WHERE archive_sha256 = ?")
        .bind(&service_digest)
        .execute(db.get_pool())
        .await
        .unwrap();
    assert_unverified_package(&service.submit(&service_evidence).await);
    assert_eq!(recorded().await, 0);
    bytes[0] ^= 1;
    fs::write(&path, &bytes).unwrap();
    assert_eq!(
        service
            .submit(&service_evidence)
            .await
            .claims
            .unwrap()
            .result,
        AssuranceResult::PrecheckControlled as i32
    );
    assert_eq!(recorded().await, 1);

    // A record cannot authorize a withdrawn publication or a different key.
    fs::remove_file(store.indexes_dir().join(format!("{service_digest}.json"))).unwrap();
    assert_unverified_package(&service.submit(&service_evidence).await);
    store.publish(&index).unwrap();
    let set_key = async |public_key: &str| {
        sqlx::query(
            "UPDATE verified_package_manifest SET signing_public_key = ? WHERE archive_sha256 = ?",
        )
        .bind(public_key)
        .bind(&service_digest)
        .execute(db.get_pool())
        .await
        .unwrap();
    };
    set_key(&base64::engine::general_purpose::STANDARD.encode(root.verifying_key().as_bytes()))
        .await;
    assert_unverified_package(&service.submit(&service_evidence).await);
    set_key(&key).await;
    assert_eq!(
        service
            .submit(&service_evidence)
            .await
            .claims
            .unwrap()
            .result,
        AssuranceResult::PrecheckControlled as i32
    );

    // A missing or truncated segment still invalidates a passing verdict.
    let index = store
        .index(&hex::encode(hash_bytes(&front_archive)))
        .unwrap();
    let path = store.blob_path(&index.segments[0].sha256).unwrap();
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, &bytes[1..]).unwrap();
    let query = GetActrAssuranceRequest {
        actr_id: front.id(),
        policy_digest: rules.digest().to_vec().into(),
        ..Default::default()
    };
    rejected(
        front
            .post(ASSURANCE_PATH, front.wrap(ASSURANCE_PATH, query))
            .await,
        StatusCode::CONFLICT,
        "ASSURANCE_PENDING",
    )
    .await;
    assert_unverified_package(&front.submit(&evidence).await);
    fs::write(path, bytes).unwrap();
    assert_eq!(
        front.submit(&evidence).await.claims.unwrap().result,
        AssuranceResult::PrecheckControlled as i32
    );
    registry.admin_revoke_active_key(record.id).await.unwrap();
    let revoked = batch().await;
    assert_eq!(revoked.actrs.len(), 2);
    for row in revoked.actrs {
        assert!(
            matches!(row.outcome, Some(actr_assurance_item::Outcome::UnavailableCode(ref code)) if code == "ASSURANCE_PENDING")
        );
    }
    assert_unverified_package(&service.submit(&service_evidence).await);
}
