//! Exercises the authenticated upload, review and publication APIs against real Signers.

use std::fs;

use reqwest::{RequestBuilder, StatusCode, multipart::Form};
use serde_json::{Value, json};
use serial_test::serial;
use sha2::{Digest, Sha256};

use super::{DEFAULT_TOKEN_TTL, LoranHarness, list_published_packages, test_http_client};

async fn json_response(request: RequestBuilder) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert!(status.is_success(), "{status}: {body}");
    serde_json::from_str(&body).unwrap()
}

struct Site {
    server: LoranHarness,
    client: reqwest::Client,
    token: String,
    url: String,
}

impl Site {
    async fn start(publishers: &[&str]) -> Self {
        let server = LoranHarness::start_configured(
            DEFAULT_TOKEN_TTL,
            None,
            false,
            true,
            false,
            publishers.iter().copied(),
            |_, _, _| {},
        )
        .await;
        let base = server.base_url();
        let client = test_http_client();
        let login = json_response(
            client
                .post(format!("{base}/admin/api/auth/login"))
                .json(&json!({"password": "testpassword123"})),
        )
        .await;
        let token = login["token"].as_str().unwrap().to_owned();
        let url = format!("{base}/admin/api/publisher-signing-requests");
        Self {
            server,
            client,
            token,
            url,
        }
    }

    fn post(&self, path: &str) -> RequestBuilder {
        self.client
            .post(format!("{}{path}", self.url))
            .bearer_auth(&self.token)
    }

    async fn get(&self, path: &str) -> Value {
        json_response(
            self.client
                .get(format!("{}{path}", self.url))
                .bearer_auth(&self.token),
        )
        .await
    }

    async fn approve(&self, request: &Value) -> Value {
        let id = &request["id"];
        let review = self.get(&format!("/{id}/review")).await;
        assert_eq!(review["version_conflict"], false);
        assert!(!review["changes"].as_array().unwrap().is_empty());
        let approved = json_response(
            self.post(&format!("/{id}/approve"))
                .json(&json!({"review_sha256":review["review_sha256"]})),
        )
        .await;
        assert_eq!(approved["status"], "approved");
        review
    }
}

#[tokio::test]
#[serial]
async fn publisher_template_rejects_tampering_and_revoked_authority() {
    let site = Site::start(&["a.example", "b.example"]).await;
    let signer = &site.get("/signers").await[0];
    assert_eq!(signer["publisher"], "a.example");
    let form = |bytes: &'static str| {
        let manifest = format!(
            r#"format = "actr-package/2"
[actr]
name = "front"
version = "1.0.0"
[workload]
profile = "keel.guest/1"
entry = "guest.js"
[workload.keel]
runtime = "js"
guest-api = "keel.guest/1"
[host]
profile = "actr.host/1"
api = "^1.0.0"
[[files]]
path = "guest.js"
role = "workload"
media-type = "text/javascript"
size = 3
sha256 = "{:x}"
"#,
            Sha256::digest(b"abc")
        );
        Form::new()
            .text("manifest.toml", manifest)
            .text("path", "guest.js")
            .text("file", bytes)
    };
    let status = async |request: RequestBuilder| request.send().await.unwrap().status();
    // Reject tampered inputs even before looking up the requested Publisher.
    assert_eq!(
        status(
            site.post("?publisher=unknown.example")
                .multipart(form("bad"))
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status(
            site.post("?publisher=unknown.example")
                .multipart(form("abc"))
        )
        .await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status(
            site.post("").multipart(
                form("abc")
                    .text("path", "manifest.sig")
                    .text("file", "signed")
            )
        )
        .await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        status(site.post("").multipart(form("abc"))).await,
        StatusCode::BAD_REQUEST
    );
    let request = json_response(site.post("?publisher=a.example").multipart(form("abc"))).await;
    assert_eq!(request["signing_key_id"], signer["signing_key_id"]);
    let id = request["id"].as_i64().unwrap();
    let sign = || site.post(&format!("/{id}/sign"));
    assert_eq!(
        status(
            site.post(&format!("/{id}/approve"))
                .json(&json!({"review_sha256":"stale"}))
        )
        .await,
        StatusCode::CONFLICT
    );
    assert_eq!(status(sign()).await, StatusCode::CONFLICT);
    site.approve(&request).await;
    let db = platform::storage::db::Database::new(&site.server.data_dir)
        .await
        .unwrap();
    let staged: String = sqlx::query_scalar(
        "SELECT staged_sha256 FROM publisher_signing_artifact WHERE request_id = ?",
    )
    .bind(id)
    .fetch_one(db.get_pool())
    .await
    .unwrap();
    let path = site
        .server
        .data_dir
        .join(format!("publisher-downloads/staged-{staged}.zip"));
    let saved = fs::read(&path).unwrap();
    fs::write(&path, b"changed").unwrap();
    assert_eq!(status(sign()).await, StatusCode::CONFLICT);
    fs::write(&path, saved).unwrap();
    assert_eq!(status(sign()).await, StatusCode::CONFLICT);
    site.approve(&request).await;
    let set_key = async |key_id: &str| {
        sqlx::query("UPDATE publisher_signing_request SET signing_key_id = ? WHERE id = ?")
            .bind(key_id)
            .bind(id)
            .execute(db.get_pool())
            .await
            .unwrap();
    };
    set_key("actr-pub-0123456789abcdef").await;
    assert_eq!(status(sign()).await, StatusCode::CONFLICT);
    set_key(signer["signing_key_id"].as_str().unwrap()).await;
    assert_eq!(status(sign()).await, StatusCode::CONFLICT);
    site.approve(&request).await;
    let registry = loran_publisher_registry::PublisherRegistryManager::new(db.get_pool().clone());
    let other = registry.resolve_by_name("b.example").await.unwrap();
    registry.admin_suspend(other.id).await.unwrap();
    assert_eq!(site.get("/signers").await, json!([signer]));
    let publisher = registry.resolve_by_name("a.example").await.unwrap();
    registry
        .admin_revoke_active_key(publisher.id)
        .await
        .unwrap();
    assert_eq!(site.get("/signers").await, json!([]));
    assert_eq!(
        status(site.post("").multipart(form("abc"))).await,
        StatusCode::CONFLICT
    );
    assert_eq!(status(sign()).await, StatusCode::CONFLICT);
    assert!(
        list_published_packages(&site.client, &site.server.base_url(), &site.token)
            .await
            .is_empty()
    );
    site.server.shutdown();
}

#[cfg(feature = "test-wasm-echo")]
mod echo {
    use super::*;
    use actr_pack::{InspectedActrPackage, read_actr_workload, verify_actr_package};
    use actr_protocol::{ActrType, RpcEnvelope, prost::Message};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::VerifyingKey;
    use reqwest::multipart::Part;
    use std::path::Path;

    async fn publish(site: &Site, dir: &Path, publisher: &str) -> (Vec<u8>, InspectedActrPackage) {
        let document = fs::read(dir.join("manifest.toml")).unwrap();
        let paths = json_response(site.post("/check-manifest").body(document.clone())).await;
        let mut form = Form::new().part("manifest.toml", Part::bytes(document));
        for path in paths.as_array().unwrap() {
            let path = path.as_str().unwrap();
            form = form
                .text("path", path.to_owned())
                .part("file", Part::bytes(fs::read(dir.join(path)).unwrap()));
        }
        let request = json_response(site.post("").multipart(form)).await;
        assert_eq!(request["publisher"], publisher);
        let review = site.approve(&request).await;
        let release = json_response(site.post(&format!("/{}/sign", request["id"]))).await;
        let base = site.server.base_url();
        let digest = release["package_sha256"].as_str().unwrap();
        let inventory = json_response(
            site.client
                .get(format!("{base}/actr/publisher/v1/packages")),
        )
        .await;
        let item = inventory
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["sha256"] == digest)
            .unwrap();
        let key_id = item["signing_key_id"].as_str().unwrap();
        let info = json_response(site.client.get(format!(
            "{base}/registry/publishers/{publisher}/verifying-key?key_id={key_id}"
        )))
        .await;
        assert_eq!(info["key_id"], key_id);
        let key = VerifyingKey::from_bytes(
            &STANDARD
                .decode(info["public_key"].as_str().unwrap())
                .unwrap()
                .try_into()
                .unwrap(),
        )
        .unwrap();
        let profile = json_response(
            site.client
                .get(format!("{base}{}", item["profile_href"].as_str().unwrap())),
        )
        .await;
        loran_asp::package_profile::verify(
            &profile,
            digest,
            item["type"].as_str().unwrap(),
            item["profile"].as_str().unwrap(),
            key_id,
            &key,
        )
        .unwrap();
        let bytes = site
            .client
            .get(release["published_href"].as_str().unwrap())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap()
            .to_vec();
        assert_eq!(hex::encode(Sha256::digest(&bytes)), digest);
        let package = verify_actr_package(&bytes, &key).unwrap();
        let manifest = &package.manifest;
        assert_eq!(manifest.actr.publisher, publisher);
        assert_eq!(manifest.actr_type(), item["type"]);
        assert_eq!(manifest.signature.key_id, key_id);
        assert_eq!(review["files"], json!(manifest.files));
        assert_eq!(
            read_actr_workload(&bytes, &package).unwrap(),
            fs::read(dir.join(&manifest.workload.entry)).unwrap()
        );
        (bytes, package)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[serial]
    #[ignore = "requires ACTR_ECHO_UPLOAD from build-bundled-echo.py --unsigned and Keel test dependencies"]
    async fn publisher_echo_on_two_afps() {
        let root = std::path::PathBuf::from(std::env::var_os("ACTR_ECHO_UPLOAD").unwrap());
        let mut keys = std::collections::HashSet::new();
        for publisher in ["a.example", "b.example"] {
            let site = Site::start(&[publisher]).await;
            let (service, wasm) = publish(&site, &root.join("service"), publisher).await;
            let (front, js) = publish(&site, &root.join("front"), publisher).await;
            assert!(keys.insert(wasm.manifest.signature.key_id.clone()));
            assert_eq!(js.manifest.signature.key_id, wasm.manifest.signature.key_id);
            let target = ActrType::from_string_repr(&wasm.manifest.actr_type()).unwrap();
            actr_hyper::validate_realm_front_dependency(
                &front,
                &js.manifest,
                &target,
                actr_pack::DEFAULT_MAX_VERIFIED_ENTRY_BYTES,
            )
            .unwrap();
            dispatch_echo(
                &read_actr_workload(&front, &js).unwrap(),
                &read_actr_workload(&service, &wasm).unwrap(),
            )
            .await;
            site.server.shutdown();
        }
    }

    async fn dispatch_echo(guest: &[u8], wasm: &[u8]) {
        use actr_hyper::{
            test_support::instantiate_wasm_workload,
            wasm::WasmHost,
            workload::{HostAbiFn, InvocationContext},
        };
        use std::{
            io::{BufRead, BufReader, Write},
            process::{Command, Stdio},
        };
        let host = WasmHost::compile(wasm).unwrap();
        let mut workload = instantiate_wasm_workload(&host).await.unwrap();
        let mut child = Command::new("node")
            .arg("tests/support/echo-front.mjs")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{}", STANDARD.encode(guest)).unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let rpc: Value = serde_json::from_str(&line).unwrap();
        let ctx = InvocationContext {
            self_id: Default::default(),
            caller_id: None,
            request_id: "echo".into(),
        };
        let request = RpcEnvelope {
            route_key: rpc["route"].as_str().unwrap().to_owned(),
            payload: Some(
                STANDARD
                    .decode(rpc["payloadBase64"].as_str().unwrap())
                    .unwrap()
                    .into(),
            ),
            direction: Some(actr_protocol::Direction::Request as i32),
            request_id: ctx.request_id.clone(),
            ..Default::default()
        };
        let bridge: HostAbiFn = std::sync::Arc::new(|_| panic!("unexpected outbound RPC"));
        let reply = workload
            .handle(&request.encode_to_vec(), ctx, &bridge)
            .await
            .unwrap();
        writeln!(stdin, "{}", STANDARD.encode(reply)).unwrap();
        drop(stdin);
        assert!(child.wait().unwrap().success());
    }
}
