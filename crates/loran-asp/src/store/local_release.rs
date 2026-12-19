//! Retain the independently authenticated manifest commitment with its
//! placement. Never substitute an absent package in the download catalog.
use super::{NewService, Service, Store, load_service, remember, request};
use actr_protocol::verifier::now_ms;
use anyhow::{Context, Result, ensure};
use asp_protocol::local::{Release, SignedRelease};
use ed25519_dalek::VerifyingKey;
use rusqlite::{OptionalExtension, params};

impl Store {
    /// Called by the authenticated local preparation route after checking
    /// publisher signatures, exact metadata, resource limits and hardware policy.
    pub(crate) fn prepare_local(
        &self,
        approval: &SignedRelease,
        operator: &VerifyingKey,
        manifest: &str,
        manifest_signature: &[u8],
        manifest_lock: Option<&str>,
    ) -> Result<Service> {
        let r = &approval.release;
        let fingerprint = hex::encode(r.digest()?);
        let key = format!("local-release:{fingerprint}");
        let raw = serde_json::to_vec(approval)?;
        self.placement_tx(|tx| {
            let verified = approval.verify(operator, r.pool_id, &r.audience, now_ms())?;
            let parsed = verified.verify_metadata(manifest.as_bytes(), manifest_signature)?;
            asp_protocol::local::checked_lock(&parsed, manifest_lock)?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS local_releases (
                service_id TEXT PRIMARY KEY REFERENCES services(id),
                operator BLOB NOT NULL, approval BLOB NOT NULL
            );
            CREATE TABLE IF NOT EXISTS local_release_metadata (
                service_id TEXT PRIMARY KEY REFERENCES services(id),
                manifest TEXT NOT NULL, signature BLOB NOT NULL, manifest_lock TEXT
            );",
            )?;
            let service = match request(tx, &key, &fingerprint)? {
                Some(id) => load_service(tx, id.parse()?)?,
                None => {
                    let service = self.configured_service_with_id(
                        tx,
                        r.package.name.clone(),
                        NewService {
                            package: r.package.clone(),
                            pool: r.pool_id,
                            resources: r.resources,
                            configuration: Default::default(),
                        },
                        r.service_id,
                    )?;
                    super::save_service(tx, &service)?;
                    remember(tx, &key, &fingerprint, service.id)?;
                    service
                }
            };
            ensure!(
                service.id == r.service_id
                    && service.pool_id == Some(r.pool_id)
                    && service.state != "deleted"
                    && service.resources() == r.resources
                    && serde_json::to_value(&service.package)? == serde_json::to_value(&r.package)?,
                "local release no longer matches its placement"
            );
            let id = service.id.to_string();
            tx.execute(
                "INSERT OR IGNORE INTO local_releases(service_id,operator,approval)
                VALUES (?1,?2,?3)",
                params![id, operator.as_bytes(), raw],
            )?;
            let same: bool = tx.query_row(
                "SELECT operator=?2 AND approval=?3 FROM local_releases WHERE service_id=?1",
                params![id, operator.as_bytes(), raw],
                |row| row.get(0),
            )?;
            ensure!(same, "conflicting local release or operator");
            tx.execute(
                "INSERT OR IGNORE INTO local_release_metadata
                 (service_id,manifest,signature,manifest_lock) VALUES (?1,?2,?3,?4)",
                params![id, manifest, manifest_signature, manifest_lock],
            )?;
            let same: bool = tx.query_row(
                "SELECT manifest=?2 AND signature=?3 AND manifest_lock IS ?4
                 FROM local_release_metadata WHERE service_id=?1",
                params![id, manifest, manifest_signature, manifest_lock],
                |row| row.get(0),
            )?;
            ensure!(same, "conflicting local release metadata");
            Ok(service)
        })
    }

    pub(crate) fn local_selection(
        &self,
        service: &Service,
        audience: &str,
    ) -> Result<Option<Release>> {
        self.tx(|tx| Self::verified_local_selection(tx, service, audience))
    }

    /// Revalidate an operator-approved target against the application selection
    /// and the detached, publisher-signed metadata supplied at preparation.
    pub(crate) fn local_application(
        &self,
        service: &Service,
        audience: &str,
        selection: &actr_protocol::app_profile::AppPackageSelection,
    ) -> Result<Option<Release>> {
        self.tx(|tx| {
            let Some(release) = Self::verified_local_selection(tx, service, audience)? else {
                return Ok(None);
            };
            release.verify_selection(selection)?;
            let (manifest, signature, manifest_lock): (String, Vec<u8>, Option<String>) = tx
                .query_row(
                    "SELECT manifest,signature,manifest_lock FROM local_release_metadata WHERE service_id=?1",
                    [service.id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .context("missing local release metadata")?;
            // Reverify with the same independently trusted operator key. Neither
            // a stored manifest nor a lock is an independent authority.
            let record: (Vec<u8>, Vec<u8>) = tx.query_row(
                "SELECT operator,approval FROM local_releases WHERE service_id=?1",
                [service.id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let key = VerifyingKey::from_bytes(record.0.as_slice().try_into()?)?;
            let signed: SignedRelease = serde_json::from_slice(&record.1)?;
            let checked = signed.verify(&key, release.pool_id, audience, now_ms())?;
            checked.verify_manifest_lock(
                selection,
                manifest.as_bytes(),
                &signature,
                manifest_lock.as_deref(),
            )?;
            Ok(Some(release))
        })
    }

    pub(super) fn verified_local_selection(
        tx: &rusqlite::Transaction<'_>,
        service: &Service,
        audience: &str,
    ) -> Result<Option<Release>> {
        let exists: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type='table' AND name='local_releases')",
            [], |row| row.get(0),
        )?;
        let id = service.id.to_string();
        let record: Option<(Vec<u8>, Vec<u8>)> = if exists {
            tx.query_row(
                "SELECT operator,approval FROM local_releases WHERE service_id=?1",
                [&id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
        } else {
            None
        };
        let Some((key, raw)) = record else {
            // Missing approval must not turn a local release into an ordinary placement.
            let local: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM requests WHERE result=?1 AND request_key GLOB 'local-release:*')",
                [&id], |row| row.get(0),
            )?;
            ensure!(!local, "missing local release approval");
            return Ok(None);
        };
        let operator = VerifyingKey::from_bytes(key.as_slice().try_into()?)?;
        let approval: SignedRelease = serde_json::from_slice(&raw)?;
        let pool = service.pool_id.context("local release has no pool")?;
        let verified = approval.verify(&operator, pool, audience, now_ms())?;
        let r = verified.release();
        let fingerprint = hex::encode(r.digest()?);
        ensure!(
            r.policy == actr_protocol::verifier::compute::POLICY_VERSION
                && request(tx, &format!("local-release:{fingerprint}"), &fingerprint)?
                    == Some(service.id.to_string())
                && service.id == r.service_id
                && service.resources() == r.resources
                && service.name == r.package.name
                && serde_json::to_value(&r.package)? == serde_json::to_value(&service.package)?
                && service.package.publisher_id.is_none(),
            "changed local release"
        );
        Ok(Some(approval.release))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Artifact, Backend, Capacity, Package, Resources};
    use actr_pack::{
        ActrPackageManifest,
        egress::{ACTR_CALL_CAPABILITY, PRIVACY_CONTRACT_PATH},
        oci::{ACTR_RECEIVE, DATA_READ_ONLY, GPU_CUDA},
    };
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use uuid::Uuid;

    fn entry(path: &str, role: &str, media: &str, bytes: &[u8]) -> Value {
        json!({"path":path, "role":role, "media-type":media,
            "size":bytes.len(), "sha256":hex::encode(Sha256::digest(bytes))})
    }

    type Fixture = (Release, String, Vec<u8>, Option<String>, SigningKey);

    fn fixture(
        pool: Uuid,
        service: Uuid,
        reference: &str,
        actor_name: &str,
        digest: &str,
        dependency: bool,
    ) -> Result<Fixture> {
        let publisher = SigningKey::from_bytes(&[42; 32]);
        let pk = publisher.verifying_key().to_bytes();
        let operator = SigningKey::from_bytes(&[21; 32]);
        let mut capabilities = vec![GPU_CUDA, DATA_READ_ONLY, ACTR_RECEIVE];
        let mut dependencies = json!({});
        let mut files = vec![
            entry("bin/model.oci.tar", "workload", "application/x-tar", b"oci"),
            entry("proto/model.proto", "contract", "text/plain", b"model"),
            entry(
                PRIVACY_CONTRACT_PATH,
                "contract",
                "application/toml",
                b"privacy",
            ),
            entry(
                "resources/model.index",
                "resource",
                "application/octet-stream",
                b"index",
            ),
            entry(
                "resources/model/config.json",
                "resource",
                "application/octet-stream",
                b"config",
            ),
        ];
        let lock = if dependency {
            capabilities.push(ACTR_CALL_CAPABILITY);
            dependencies["next"] = json!({
                "actr":"example.org/worker", "version":"^1", "contract":"proto/worker.proto"
            });
            files.push(entry(
                "proto/worker.proto",
                "contract",
                "text/plain",
                b"worker",
            ));
            let raw = format!(
                r#"
[metadata]
version = 2
generated_at = "2026-01-01T00:00:00Z"
[[dependency]]
name = "worker"
alias = "next"
actr_type = "example.org/worker@1.0.0"
package-sha256 = "{}"
fingerprint = "service_semantic:fixture"
cached_at = "2026-01-01T00:00:00Z"
files = [{{ path = "worker.proto", fingerprint = "semantic:fixture" }}]
"#,
                "02".repeat(32)
            );
            files.push(entry(
                "manifest.lock.toml",
                "lock",
                "application/toml",
                raw.as_bytes(),
            ));
            Some(raw)
        } else {
            None
        };
        let key_id = actr_pack::compute_key_id(&pk);
        let manifest: ActrPackageManifest = serde_json::from_value(json!({
            "format":"actr-package/2",
            "actr":{"publisher":"example.org","name":actor_name,"version":"1.0.0"},
            "workload":{"profile":"actr.container/1", "entry":"bin/model.oci.tar",
                "rpc-contract":"proto/model.proto", "oci":{"digest":format!("sha256:{}", "04".repeat(32)),
                "platform":"linux/amd64","ipc":"actr.oci-ipc/1","args":["/app/model"]}},
            "host":{"profile":"actr.oci-host/1","api":"1.0.0", "required-capabilities":capabilities},
            "dependencies":dependencies,
            "signature":{"algorithm":"ed25519","key-id":key_id}, "files":files
        }))?;
        let raw = manifest.to_toml()?;
        let sig = publisher.sign(raw.as_bytes()).to_bytes().to_vec();
        let now = now_ms();
        let release = Release {
            package_ref: reference.into(),
            service_id: service,
            pool_id: pool,
            audience: "pool.example".into(),
            policy: actr_protocol::verifier::compute::POLICY_VERSION.into(),
            public_only: true,
            issued_ms: now - 1000,
            expires_ms: now + 60_000,
            package: Package {
                name: format!("demo-{actor_name}"),
                profile: "actr.container/1".into(),
                publisher_id: None,
                front: None,
                service: Artifact {
                    actor_type: format!("example.org/{actor_name}@1.0.0"),
                    public_key: STANDARD.encode(pk),
                    key_id,
                    sha256: digest.into(),
                },
            },
            size: 32768,
            resources: Resources::for_profile("actr.container/1"),
            manifest_sha256: hex::encode(Sha256::digest(raw.as_bytes())),
            rpc_sha256: hex::encode(Sha256::digest(b"model")),
            oci_sha256: "04".repeat(32),
            model_sha256: hex::encode(Sha256::digest(b"index")),
            hardware_profile_sha256: "06".repeat(32),
        };
        Ok((release, raw, sig, lock, operator))
    }

    fn selection(dependency: bool) -> Result<actr_protocol::app_profile::AppPackageSelection> {
        let mut packages = json!({
            "ui":{"href":"https://pool.example/ui.actr", "type":"example.org/ui@1.0.0", "sha256":"03".repeat(32), "dependencies":{"service":"api"}},
            "api":{"href":"https://pool.example/api.actr", "type":"example.org/api@1.0.0", "sha256":"05".repeat(32), "dependencies":{"model":"backend"}},
            "backend":{"href":format!("https://pool.example/packages/{}.actr", "01".repeat(32)), "type":"example.org/model@1.0.0", "sha256":"01".repeat(32)},
            "worker":{"href":"https://pool.example/worker.actr", "type":"example.org/worker@1.0.0", "sha256":"02".repeat(32)}
        });
        if dependency {
            packages["backend"]["dependencies"] = json!({"next":"worker"});
        }
        Ok(serde_json::from_value(json!({
            "primary_package":"api", "front_package":"ui", "packages":packages
        }))?)
    }

    fn local_store() -> Result<(tempfile::TempDir, Store, Uuid)> {
        let home = tempfile::tempdir()?;
        let store = Store::open(&home.path().join("asp.db"))?;
        let pool = Uuid::new_v4();
        let capacity = Capacity {
            backend: Backend::Vm,
            architecture: "x86_64".into(),
            cpu_millis: 8000,
            memory_bytes: 16 << 30,
            storage_bytes: 16 << 30,
            profiles: vec!["actr.container/1".into()],
            storage_class: None,
            kubernetes: None,
        };
        store.tx(|tx| {
            tx.execute(
                "INSERT INTO pools VALUES (?1,'Fixture','fixture',1,?2,?3)",
                params![
                    pool.to_string(),
                    serde_json::to_string(&capacity)?,
                    super::super::now()
                ],
            )?;
            Ok(())
        })?;
        Ok((home, store, pool))
    }

    #[test]
    fn local_service_approval_is_independent_and_bound_to_its_application() -> Result<()> {
        let (_home, store, pool) = local_store()?;
        let id = Uuid::new_v4();
        let (release, manifest, sig, lock, operator) =
            fixture(pool, id, "backend", "model", &"01".repeat(32), false)?;
        let signed = release.clone().sign(&operator)?;
        assert!(
            store
                .prepare_local(
                    &signed,
                    &operator.verifying_key(),
                    &manifest,
                    &sig,
                    Some("unexpected")
                )
                .is_err()
        );
        for _ in 0..2 {
            assert_eq!(
                store
                    .prepare_local(
                        &signed,
                        &operator.verifying_key(),
                        &manifest,
                        &sig,
                        lock.as_deref()
                    )?
                    .id,
                id
            );
        }
        let stored = store.service(id)?;
        assert!(stored.package.front.is_none());
        let selected = selection(false)?;
        assert!(
            store
                .local_application(&stored, &release.audience, &selected)?
                .is_some()
        );
        let mut minimal = selected.clone();
        minimal
            .packages
            .retain(|name, _| name == "ui" || name == "backend");
        minimal.primary_package = "backend".into();
        minimal
            .packages
            .get_mut("ui")
            .unwrap()
            .dependencies
            .insert("service".into(), "backend".into());
        assert!(
            store
                .local_application(&stored, &release.audience, &minimal)?
                .is_some()
        );
        let mut wrong_reference = selected.clone();
        let target = wrong_reference.packages.remove("backend").unwrap();
        wrong_reference
            .packages
            .insert("replacement".into(), target);
        wrong_reference
            .packages
            .get_mut("api")
            .unwrap()
            .dependencies
            .insert("model".into(), "replacement".into());
        assert!(
            store
                .local_application(&stored, &release.audience, &wrong_reference)
                .is_err()
        );
        let mut unapproved_package = stored.clone();
        unapproved_package.package.front = Some(unapproved_package.package.service.clone());
        assert!(
            store
                .local_application(&unapproved_package, &release.audience, &selected)
                .is_err()
        );
        assert!(
            store
                .local_application(&stored, "other.example", &selected)
                .is_err()
        );
        assert!(store.local_application(&stored, "", &selected).is_err());
        let mut wrong = selected.clone();
        wrong.packages.get_mut("backend").unwrap().sha256 = "07".repeat(32);
        assert!(
            store
                .local_application(&stored, &release.audience, &wrong)
                .is_err()
        );
        let mut wrong = selected.clone();
        wrong.packages.get_mut("backend").unwrap().r#type = "example.org/other@1.0.0".into();
        assert!(
            store
                .local_application(&stored, &release.audience, &wrong)
                .is_err()
        );
        let lease = store.reserve(id, pool)?.lease_id.unwrap();
        assert!(
            store
                .initialize(id, lease, "standalone", &release.audience, false)
                .is_err()
        );
        assert!(
            store
                .prepare_local(
                    &signed,
                    &operator.verifying_key(),
                    &manifest,
                    &[0; 64],
                    None
                )
                .is_err()
        );
        store.tx(|tx| {
            tx.execute(
                "DELETE FROM local_releases WHERE service_id=?1",
                [id.to_string()],
            )?;
            Ok(())
        })?;
        assert!(
            store
                .local_selection(&store.service(id)?, &release.audience)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn local_dependencies_require_a_matching_signed_lock_and_reference() -> Result<()> {
        let (_home, store, pool) = local_store()?;
        let id = Uuid::new_v4();
        let (release, manifest, sig, lock, operator) =
            fixture(pool, id, "backend", "model", &"01".repeat(32), true)?;
        let signed = release.clone().sign(&operator)?;
        assert!(
            store
                .prepare_local(&signed, &operator.verifying_key(), &manifest, &sig, None)
                .is_err()
        );
        let wrong_lock = format!("{}\n", lock.as_deref().unwrap());
        assert!(
            store
                .prepare_local(
                    &signed,
                    &operator.verifying_key(),
                    &manifest,
                    &sig,
                    Some(&wrong_lock)
                )
                .is_err()
        );
        let stored = store.prepare_local(
            &signed,
            &operator.verifying_key(),
            &manifest,
            &sig,
            lock.as_deref(),
        )?;
        let selected = selection(true)?;
        assert!(
            store
                .local_application(&stored, &release.audience, &selected)?
                .is_some()
        );
        let mut wrong = selected.clone();
        wrong.packages.get_mut("worker").unwrap().sha256 = "08".repeat(32);
        assert!(
            store
                .local_application(&stored, &release.audience, &wrong)
                .is_err()
        );
        let mut wrong = selected.clone();
        wrong
            .packages
            .get_mut("backend")
            .unwrap()
            .dependencies
            .clear();
        assert!(
            store
                .local_application(&stored, &release.audience, &wrong)
                .is_err()
        );
        let mut wrong = selected.clone();
        wrong
            .packages
            .get_mut("backend")
            .unwrap()
            .dependencies
            .insert("other".into(), "worker".into());
        assert!(
            store
                .local_application(&stored, &release.audience, &wrong)
                .is_err()
        );
        store.tx(|tx| {
            tx.execute(
                "UPDATE local_release_metadata SET manifest_lock=?2 WHERE service_id=?1",
                params![id.to_string(), wrong_lock],
            )?;
            Ok(())
        })?;
        assert!(
            store
                .local_application(&stored, &release.audience, &selected)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn two_independently_approved_services_can_use_different_pools() -> Result<()> {
        let (_home, store, pool_a) = local_store()?;
        let pool_b = Uuid::new_v4();
        store.tx(|tx| {
            tx.execute(
                "INSERT INTO pools SELECT ?1,'Second','fixture-b',enabled,capacity,last_seen FROM pools WHERE id=?2",
                params![pool_b.to_string(), pool_a.to_string()],
            )?;
            Ok(())
        })?;
        let id_a = Uuid::new_v4();
        let id_b = Uuid::new_v4();
        let (a, m_a, s_a, l_a, key_a) =
            fixture(pool_a, id_a, "backend", "model", &"01".repeat(32), false)?;
        let (b, m_b, s_b, l_b, key_b) =
            fixture(pool_b, id_b, "summary", "summary", &"07".repeat(32), false)?;
        let svc_a = store.prepare_local(
            &a.clone().sign(&key_a)?,
            &key_a.verifying_key(),
            &m_a,
            &s_a,
            l_a.as_deref(),
        )?;
        let svc_b = store.prepare_local(
            &b.clone().sign(&key_b)?,
            &key_b.verifying_key(),
            &m_b,
            &s_b,
            l_b.as_deref(),
        )?;
        let mut selected = selection(false)?;
        selected.packages.insert(
            "summary".into(),
            serde_json::from_value(json!({
                "href":format!("https://pool.example/packages/{}.actr", "07".repeat(32)),
                "type":"example.org/summary@1.0.0", "sha256":"07".repeat(32)
            }))?,
        );
        assert!(
            store
                .local_application(&svc_a, &a.audience, &selected)?
                .is_some()
        );
        assert!(
            store
                .local_application(&svc_b, &b.audience, &selected)?
                .is_some()
        );
        assert_ne!(svc_a.pool_id, svc_b.pool_id);
        let mut substituted = svc_a;
        substituted.pool_id = svc_b.pool_id;
        assert!(
            store
                .local_application(&substituted, &a.audience, &selected)
                .is_err()
        );
        Ok(())
    }
}
