//! A registered distribution endpoint, an ASP cache and no local Loran Package Store.
use super::*;
use actr_pack::{ActrPackOptions, ActrPackageManifest, pack_actr_package};
use axum::{Json, Router, http::StatusCode, routing::get};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    sync::{
        RwLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

struct Registry(SigningKey, AtomicBool);

#[async_trait::async_trait]
impl PublisherTrust for Registry {
    async fn accept_profile(&self, _: &str, _: &[u8], _: bool) -> Result<TrustedKey> {
        anyhow::bail!("distribution host is not the Publisher")
    }

    async fn refresh_registered_domain(&self, domain: &str) -> Result<()> {
        ensure!(domain == "v2-publisher.example", "unknown domain");
        Ok(())
    }

    async fn package_key(&self, _: &str, key_id: &str) -> Result<TrustedKey> {
        let key = self.0.verifying_key();
        ensure!(!self.1.load(Ordering::SeqCst), "suspended");
        ensure!(
            key_id == actr_pack::compute_key_id(key.as_bytes()),
            "untrusted key"
        );
        Ok(TrustedKey {
            key_id: key_id.into(),
            public_key: STANDARD.encode(key.as_bytes()),
        })
    }
}

fn sign(mut payload: Value, key: &SigningKey) -> Value {
    let signature = key.sign(actr_protocol::app_profile::jcs(&payload).as_bytes());
    payload["signature"] = json!({
        "algorithm":"ed25519", "key_id":actr_pack::compute_key_id(key.verifying_key().as_bytes()),
        "value":URL_SAFE_NO_PAD.encode(signature.to_bytes())
    });
    payload
}

#[tokio::test]
async fn concurrent_previews_skip_archive_and_prepare_checks_projection() -> Result<()> {
    check_external(false).await
}

#[tokio::test]
async fn required_fields_cannot_bypass_a_missing_or_invalid_profile() -> Result<()> {
    check_external(true).await
}

async fn check_external(configured: bool) -> Result<()> {
    let registry = Arc::new(Registry(
        SigningKey::from_bytes(&[23; 32]),
        AtomicBool::new(false),
    ));
    let mut manifest = ActrPackageManifest::from_toml(include_str!(
        "../../actr-pack/tests/fixtures/registration-v2.toml"
    ))?;
    manifest.workload.profile = "actr.native/1".into();
    manifest.workload.entry = "bin/echo.so".into();
    manifest.files[0].path = manifest.workload.entry.clone();
    manifest.files[0].media_type = "application/octet-stream".into();
    if configured {
        manifest.workload.config.insert(
            "model".into(),
            serde_json::from_value(json!({
                "type":"string", "required":true
            }))?,
        );
    }
    let bytes = pack_actr_package(&ActrPackOptions {
        manifest,
        signing_key: registry.0.clone(),
        payloads: [("bin/echo.so".to_owned(), b"native payload".to_vec())].into(),
    })?;
    let digest = hex::encode(Sha256::digest(&bytes));
    let mut file = tempfile::tempfile()?;
    file.write_all(&bytes)?;
    let (payload, _, key_id) = package_profile::document(&file, &digest)?;
    let signed = sign(payload.clone(), &registry.0);
    let listing = json!([{
        "sha256": digest, "size": bytes.len(), "signing_key_id": key_id,
        "type": payload["package"]["actr_type"], "profile": "actr.native/1",
        "profile_href": package_profile::path(&digest)
    }]);
    let inventory = Arc::new(RwLock::new(listing.clone()));
    let profile = Arc::new(RwLock::new(Some(signed.clone())));
    let downloads = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/actr/publisher/v1/packages",
            get({
                let inventory = inventory.clone();
                move || async move { Json(inventory.read().unwrap().clone()) }
            }),
        )
        .route(
            &package_profile::path(&digest),
            get({
                let profile = profile.clone();
                move || async move {
                    profile
                        .read()
                        .unwrap()
                        .clone()
                        .map(Json)
                        .ok_or(StatusCode::NOT_FOUND)
                }
            }),
        )
        .route(
            &format!("/actr/publisher/v1/packages/{digest}"),
            get({
                let downloads = downloads.clone();
                move || async move {
                    downloads.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    bytes
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let publisher = Publisher {
        summary: PublisherSummary {
            id: Uuid::new_v4(),
            name: "Mirror".into(),
            key_id: String::new(),
            url: format!("http://{}/", listener.local_addr()?).parse()?,
        },
    };
    let task = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = ConsolePublishers::new(registry.clone())?;
    let preview = || client.preview(&publisher, &digest);
    let (first, second) = tokio::try_join!(preview(), preview())?;
    assert_eq!(first, signed);
    assert_eq!(first, second);
    assert_eq!(downloads.load(Ordering::SeqCst), 0);

    let dir = tempfile::tempdir()?;
    let catalog = Catalog::default().with_cache(dir.path().into())?;
    let prepare = || client.prepare(&publisher, &digest, None, &catalog);
    for href in [Value::Null, json!("https://other.example/profile")] {
        inventory.write().unwrap()[0]["profile_href"] = href;
        assert!(preview().await.is_err());
        assert!(prepare().await.is_err());
    }
    *inventory.write().unwrap() = listing;
    *profile.write().unwrap() = None;
    assert!(prepare().await.is_err());
    let mut invalid = signed.clone();
    invalid["fields"] = json!([{"name":"forged"}]);
    *profile.write().unwrap() = Some(invalid);
    assert!(preview().await.is_err());
    assert!(prepare().await.is_err());
    let mut other = payload.clone();
    other["package"]["sha256"] = json!("f".repeat(64));
    *profile.write().unwrap() = Some(sign(other, &registry.0));
    assert!(preview().await.is_err());
    *profile.write().unwrap() = Some(signed.clone());
    registry.1.store(true, Ordering::SeqCst);
    assert!(prepare().await.is_err());
    registry.1.store(false, Ordering::SeqCst);
    assert_eq!(downloads.load(Ordering::SeqCst), 0);

    // This signature and release identity are valid. Only the archive exposes the lie.
    let mut different = payload;
    different["fields"] = if configured {
        json!([])
    } else {
        json!([{
            "name":"extra", "type":"string", "required":true, "input":"text"
        }])
    };
    *profile.write().unwrap() = Some(sign(different, &registry.0));
    preview().await?;
    for _ in 0..2 {
        let error = prepare().await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("does not match the verified archive"),
            "{error}"
        );
    }
    assert_eq!(downloads.load(Ordering::SeqCst), 1);
    *profile.write().unwrap() = Some(signed);
    let package = prepare().await?;
    assert_eq!(package.service.sha256, digest);
    let values = crate::protocol::WorkloadConfig::default();
    let check = asp_protocol::artifact::network_grants(
        &std::fs::File::open(catalog.path(&digest)?)?,
        &values,
        &digest,
    );
    assert_eq!(check.is_err(), configured);
    task.abort();
    Ok(())
}
