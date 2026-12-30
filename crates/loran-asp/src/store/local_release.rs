//! Retain the independently authenticated manifest commitment with its
//! placement. Never substitute an absent package in the download catalog.
use super::{
    NewService, Operation, Service, Store, begin_operation, cancel_operation,
    latest_service_operation, load_operation, load_service, queue, remember, request,
};
use crate::protocol::{Action, Phase, Resources, WorkloadHealth};
use actr_protocol::verifier::now_ms;
use anyhow::{Context, Result, ensure};
use asp_protocol::local::{Release, SignedRelease};
use ed25519_dalek::VerifyingKey;
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

#[derive(serde::Serialize)]
pub(crate) struct FixedState {
    pub operation: Operation,
    pub desired_state: &'static str,
    pub service_state: String,
    pub health: WorkloadHealth,
    pub ready: bool,
}

fn fixed_state(service: &Service, action: Action, operation: Operation) -> FixedState {
    let health = service.workload_health(super::now()).0;
    FixedState {
        operation,
        desired_state: if action == Action::Start {
            "running"
        } else {
            "stopped"
        },
        service_state: service.state.clone(),
        health,
        ready: health == WorkloadHealth::Ready,
    }
}

impl Store {
    /// Drive an already signed and placed local Service on its reserved pool.
    pub(crate) fn set_fixed_service_state(
        &self,
        id: Uuid,
        action: Action,
        request_id: Uuid,
        audience: &str,
    ) -> Result<FixedState> {
        ensure!(
            matches!(action, Action::Start | Action::Stop) && !request_id.is_nil(),
            "invalid fixed Service intent"
        );
        self.placement_tx(|tx| {
            let key = format!("fixed-service-state:{request_id}");
            let fingerprint = format!("{id}:{action:?}");
            let mut service = load_service(tx, id)?;
            if let Some(existing) = request(tx, &key, &fingerprint)? {
                return Ok(fixed_state(
                    &service,
                    action,
                    load_operation(tx, existing.parse()?)?,
                ));
            }
            ensure!(
                service.deployment.is_some()
                    && matches!(
                        service.state.as_str(),
                        "pending" | "running" | "stopped" | "failed" | "blocked"
                    ),
                "fixed Service has no usable application deployment"
            );
            let release =
                Self::checked_local_selection(tx, &service, audience, action == Action::Stop)?
                    .context("Service has no signed fixed placement")?;
            if action == Action::Start {
                super::authority::allow_start(tx, &release)?;
            }
            Self::bind_fixed_pool(tx, release.pool_id, service.id)?;
            let latest = latest_service_operation(tx, id)?;
            ensure!(
                latest.revision == service.revision,
                "Service operation changed"
            );
            let same_direction = latest.action == action
                || (action == Action::Start && latest.action == Action::Restart);
            let pending = matches!(service.state.as_str(), "pending" | "blocked");
            let satisfied = match action {
                Action::Start => service.state == "running",
                Action::Stop => service.state == "stopped",
                _ => unreachable!(),
            };
            let restart_unhealthy = action == Action::Start
                && satisfied
                && latest.phase == Phase::Succeeded
                && same_direction
                && service.workload_health(super::now()).0 == WorkloadHealth::NotReady;
            let supersede_start = pending
                && action == Action::Stop
                && matches!(latest.action, Action::Start | Action::Restart)
                && matches!(
                    latest.phase,
                    Phase::Queued
                        | Phase::WaitingForAgent
                        | Phase::WaitingForInvite
                        | Phase::Running
                );
            if supersede_start {
                cancel_operation(tx, latest, "Superseded by the fixed Service stop request")?;
            } else if pending || (satisfied && !restart_unhealthy) {
                ensure!(
                    same_direction,
                    "an opposite Service operation is still pending"
                );
                ensure!(
                    !pending
                        || matches!(
                            latest.phase,
                            Phase::Queued
                                | Phase::WaitingForAgent
                                | Phase::WaitingForInvite
                                | Phase::Running
                        ),
                    "inconsistent pending Service operation"
                );
                ensure!(
                    !satisfied || latest.phase == Phase::Succeeded,
                    "inconsistent completed Service operation"
                );
                remember(tx, &key, &fingerprint, latest.id)?;
                return Ok(fixed_state(&service, action, latest));
            }
            if action == Action::Start {
                let enabled: bool = tx.query_row(
                    "SELECT enabled FROM pools WHERE id=?1",
                    [release.pool_id.to_string()],
                    |row| row.get(0),
                )?;
                ensure!(enabled, "fixed resource pool is disabled");
            }
            let operation = begin_operation(
                tx,
                &mut service,
                if restart_unhealthy {
                    Action::Restart
                } else {
                    action
                },
            )?;
            queue(tx, &service, &operation)?;
            remember(tx, &key, &fingerprint, operation.id)?;
            Ok(fixed_state(&service, action, operation))
        })
    }

    pub(super) fn fixed_pool_services_allow(
        tx: &rusqlite::Transaction<'_>,
        pool: Uuid,
        service: Uuid,
    ) -> Result<bool> {
        Ok(tx.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM fixed_pool_services WHERE pool_id=?1 AND service_id<>?2)",
            params![pool.to_string(), service.to_string()],
            |row| row.get(0),
        )?)
    }

    fn bind_fixed_pool(tx: &rusqlite::Transaction<'_>, pool: Uuid, service: Uuid) -> Result<()> {
        ensure!(
            Self::fixed_pool_services_allow(tx, pool, service)?,
            "resource pool is dedicated to another Service"
        );
        let existing: Option<String> = tx
            .query_row(
                "SELECT pool_id FROM fixed_pool_services WHERE service_id=?1",
                [service.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(existing) = existing {
            ensure!(
                existing == pool.to_string(),
                "Service is dedicated to a different resource pool"
            );
            return Ok(());
        }
        let occupied: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM services WHERE id<>?2
             AND json_extract(document,'$.pool_id')=?1
             AND json_extract(document,'$.state')<>'deleted')",
            params![pool.to_string(), service.to_string()],
            |row| row.get(0),
        )?;
        ensure!(
            !occupied,
            "resource pool already has another Service placement"
        );
        ensure!(
            super::direct_deployment::fresh_test_pool(tx, pool)?.is_none(),
            "fresh Test pool cannot receive fixed legacy placements"
        );
        tx.execute(
            "INSERT INTO fixed_pool_services(pool_id,service_id) VALUES (?1,?2)",
            params![pool.to_string(), service.to_string()],
        )?;
        Ok(())
    }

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
            ensure!(
                super::direct_deployment::fresh_test_pool(tx, r.pool_id)?.is_none(),
                "fresh Test pool cannot use legacy local releases"
            );
            #[cfg(test)]
            super::authority::install_fixture(tx,r,None)?;
            super::authority::check_release(tx,r)?;
            let parsed = verified.verify_metadata(manifest.as_bytes(), manifest_signature)?;
            asp_protocol::local::checked_lock(&parsed, manifest_lock)?;
            let (enabled, capacity, last_seen): (bool, String, u64) = tx
                .query_row(
                    "SELECT enabled, capacity, last_seen FROM pools WHERE id=?1",
                    [r.pool_id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?
                .context("unknown local pool")?;
            let capacity: crate::protocol::Capacity = serde_json::from_str(&capacity)?;
            ensure!(
                enabled
                    && super::recent(last_seen)
                    && capacity.backend == crate::protocol::Backend::Vm
                    && capacity.architecture == "x86_64",
                "local OCI pool unavailable"
            );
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
            super::accelerator::ensure_schema(tx)?;
            let service = match request(tx, &key, &fingerprint)? {
                Some(id) => load_service(tx, id.parse()?)?,
                None if Self::has_fixed_placement(tx, r.service_id)? => {
                    let service = load_service(tx, r.service_id)?;
                    let previous: Vec<u8> = tx.query_row(
                        "SELECT approval FROM local_releases WHERE service_id=?1 AND operator=?2",
                        params![r.service_id.to_string(), operator.as_bytes()], |row|row.get(0))?;
                    let previous: SignedRelease=serde_json::from_slice(&previous)?;
                    previous.verify(operator,r.pool_id,&r.audience,now_ms())?;
                    let mut expected=previous.release;
                    ensure!(service.state=="stopped" && r.generation>expected.generation
                        && !tx.query_row("SELECT EXISTS(SELECT 1 FROM accelerator_leases WHERE pool_id=?1 AND state!='released')",[r.pool_id.to_string()],|row|row.get::<_,bool>(0))?,
                        "release rotation requires a stopped, drained Service and a higher generation");
                    expected.generation=r.generation;
                    expected.issued_ms=r.issued_ms;
                    expected.hardware_profile_sha256=r.hardware_profile_sha256.clone();
                    ensure!(expected.digest()?==r.digest()?,"different local Service release");
                    tx.execute("UPDATE local_releases SET approval=?1 WHERE service_id=?2",
                        params![raw,r.service_id.to_string()])?;
                    remember(tx,&key,&fingerprint,service.id)?;
                    service
                }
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
        Self::checked_local_selection(tx, service, audience, false)
    }

    fn checked_local_selection(
        tx: &rusqlite::Transaction<'_>,
        service: &Service,
        audience: &str,
        shutdown: bool,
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
            ensure!(
                !Self::has_fixed_placement(tx, service.id)?,
                "missing local release approval"
            );
            return Ok(None);
        };
        let operator = VerifyingKey::from_bytes(key.as_slice().try_into()?)?;
        let approval: SignedRelease = serde_json::from_slice(&raw)?;
        let pool = service.pool_id.context("local release has no pool")?;
        let verified = approval.verify(&operator, pool, audience, now_ms())?;
        if !shutdown {
            super::authority::check_release(tx, &approval.release)?;
        }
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

    pub(super) fn has_fixed_placement(
        tx: &rusqlite::Transaction<'_>,
        service: Uuid,
    ) -> Result<bool> {
        Ok(tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM requests WHERE result=?1 AND request_key GLOB 'local-release:*')",
            [service.to_string()],
            |row| row.get(0),
        )?)
    }

    pub(super) fn check_fixed_placement_change(
        tx: &rusqlite::Transaction<'_>,
        service: &Service,
        pool: Uuid,
        resources: Resources,
    ) -> Result<bool> {
        if !Self::has_fixed_placement(tx, service.id)? {
            return Ok(false);
        }
        ensure!(
            service.pool_id == Some(pool) && service.resources() == resources,
            "operator-approved Service cannot change pool or resources"
        );
        Ok(true)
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
            guest_log: false,
            issued_ms: now - 1000,
            generation: 1,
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
                "INSERT INTO pools (id,name,certificate_hash,enabled,capacity,last_seen) VALUES (?1,'Fixture','fixture',1,?2,?3)",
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
    fn fixed_service_reuses_its_pool_and_coalesces_desired_state() -> Result<()> {
        use super::super::{apply_observation, apply_report, save_operation, save_service};
        use crate::protocol::{Report, WorkloadObservation};

        let (_home, store, pool) = local_store()?;
        let id = Uuid::new_v4();
        let (release, manifest, sig, lock, operator) =
            fixture(pool, id, "backend", "model", &"01".repeat(32), false)?;
        store.prepare_local(
            &release.clone().sign(&operator)?,
            &operator.verifying_key(),
            &manifest,
            &sig,
            lock.as_deref(),
        )?;
        assert!(
            store
                .place_prepared(id, Uuid::new_v4(), release.resources)
                .is_err()
        );
        let mut changed_resources = release.resources;
        changed_resources.cpu_millis += 1;
        assert!(store.place_prepared(id, pool, changed_resources).is_err());
        assert_eq!(
            store.place_prepared(id, pool, release.resources)?.pool_id,
            Some(pool)
        );
        assert!(
            store
                .set_fixed_service_state(id, Action::Start, Uuid::new_v4(), &release.audience)
                .is_err()
        );

        // The application has already been placed once. The control loop only
        // works on its retained deployment and emits normal Agent tasks.
        let realm = "demo@pool.example";
        let profile = "{}";
        store.tx(|tx| {
            let mut service = load_service(tx, id)?;
            service.realm = Some(realm.into());
            service.deployment = Some(serde_json::from_value(json!({
                "package_ref": release.package_ref,
                "package": release.package,
                "realm": realm,
                "realm_profile": profile,
                "issuer": "https://pool.example/issuer",
                "signaling": "wss://pool.example/signaling",
                "ice_urls": [],
                "service_href": "",
                "open_join": false,
                "profile_sequence": 1,
                "cpu_millis": release.resources.cpu_millis,
                "memory_bytes": release.resources.memory_bytes,
                "storage_bytes": release.resources.storage_bytes,
            }))?);
            let mut initial = begin_operation(tx, &mut service, Action::Stop)?;
            initial.phase = Phase::Succeeded;
            service.state = "stopped".into();
            tx.execute(
                "INSERT INTO service_credentials (service_id) VALUES (?1)",
                [id.to_string()],
            )?;
            save_service(tx, &service)?;
            save_operation(tx, &initial)
        })?;
        // Publish a matching pool authorization so the fixed-placement Start task
        // passes the admission gate instead of parking in WaitingForAgent.
        let deployment_envelope =
            serde_json::to_vec(&actr_protocol::verifier::compute::execution::Deployment {
                package_ref: release.package_ref.clone(),
                realm: realm.into(),
                service: id,
                pool,
                release: release.digest()?,
                profile: actr_protocol::verifier::hash_bytes(profile.as_bytes()),
                profile_sequence: 1,
                archive: actr_protocol::verifier::decode_digest(&release.package.service.sha256)
                    .context("invalid archive digest")?,
                manifest: [1; 32],
                model: [2; 32],
                guest: [3; 32],
                reference: [4; 32],
                hardware_profile: [5; 32],
                inventory: [6; 32],
                device: [7; 32],
                launcher: [8; 32],
                verifier: [9; 32],
                generation: 1,
            })?;
        let delivery = asp_protocol::authorization::PoolAuthorization {
            sequence: 1,
            storage: STANDARD.encode(b"{}"),
            workload: Some(STANDARD.encode(b"{}")),
            deployment: Some(STANDARD.encode(deployment_envelope)),
        };
        assert!(store.publish_pool_authorization(pool, &delivery)?);
        let state = |action, key| store.set_fixed_service_state(id, action, key, &release.audience);
        let desired = |action, key| state(action, key).map(|result| result.operation);
        let original_request = Uuid::new_v4();
        let start = desired(Action::Start, original_request)?;
        let (other, manifest, sig, lock, operator) = fixture(
            pool,
            Uuid::new_v4(),
            "other",
            "other",
            &"05".repeat(32),
            false,
        )?;
        assert!(
            store
                .prepare_local(
                    &other.sign(&operator)?,
                    &operator.verifying_key(),
                    &manifest,
                    &sig,
                    lock.as_deref()
                )
                .err()
                .context("second Service was accepted")?
                .to_string()
                .contains("dedicated to another Service")
        );
        assert_eq!(desired(Action::Start, Uuid::new_v4())?.id, start.id);
        let poll = || {
            store.poll_with_grants(
                pool,
                "fixture",
                false,
                false,
                Some(&release.audience),
                |_| unreachable!(),
                |_| panic!("signed pool-local package should not access the external catalog"),
            )
        };
        let started = poll()?.context("fixed start was not dispatched")?.task;
        assert_eq!(started.pool_id, pool);
        assert_eq!(started.revision, start.revision);
        assert_eq!(started.action, Action::Start);
        assert_eq!(poll()?.unwrap().task.operation_id, start.id);
        store.tx(|tx| {
            apply_report(
                tx,
                pool,
                &Report {
                    operation_id: start.id,
                    service_id: id,
                    revision: start.revision,
                    phase: Phase::Succeeded,
                    actr_id: Some(format!("a.{realm}")),
                    detail: String::new(),
                },
            )
        })?;
        assert_eq!(desired(Action::Start, Uuid::new_v4())?.id, start.id);

        let observation = |health, received_at| {
            store.tx(|tx| {
                apply_observation(
                    tx,
                    pool,
                    &WorkloadObservation {
                        service_id: id,
                        revision: start.revision,
                        health,
                        reason: None,
                    },
                    received_at,
                )
            })
        };
        observation(WorkloadHealth::Ready, super::super::now())?;
        assert!(state(Action::Start, Uuid::new_v4())?.ready);

        // Evaluate freshness using a supplied time so the exact boundary and
        // a backwards clock cannot turn an old or future sample into health.
        observation(WorkloadHealth::Ready, 100)?;
        let health_at = |at| store.tx(|tx| Ok(load_service(tx, id)?.workload_health(at)));
        assert_eq!(health_at(99)?, (WorkloadHealth::Unknown, None, None));
        assert_eq!(health_at(100)?, (WorkloadHealth::Ready, None, Some(100)));
        assert_eq!(health_at(159)?, (WorkloadHealth::Ready, None, Some(100)));
        assert_eq!(health_at(160)?, (WorkloadHealth::Unknown, None, None));
        store.tx(|tx| {
            apply_observation(
                tx,
                pool,
                &WorkloadObservation {
                    service_id: id,
                    revision: start.revision + 1,
                    health: WorkloadHealth::NotReady,
                    reason: None,
                },
                101,
            )
        })?;
        assert_eq!(health_at(101)?, (WorkloadHealth::Ready, None, Some(100)));

        observation(
            WorkloadHealth::Ready,
            super::super::now().saturating_sub(61),
        )?;
        let stale = state(Action::Start, Uuid::new_v4())?;
        assert_eq!(stale.desired_state, "running");
        assert_eq!(stale.health, WorkloadHealth::Unknown);
        assert!(!stale.ready);
        observation(WorkloadHealth::NotReady, super::super::now())?;

        // A completed Start is history, not evidence that the current
        // workload is healthy. An idempotent replay does not enqueue work.
        let unhealthy = state(Action::Start, original_request)?;
        assert_eq!(unhealthy.operation.id, start.id);
        assert_eq!(unhealthy.operation.phase, Phase::Succeeded);
        assert_eq!(unhealthy.operation.revision, store.service(id)?.revision);
        assert_eq!(unhealthy.service_state, "running");
        assert_eq!(unhealthy.health, WorkloadHealth::NotReady);
        assert!(!unhealthy.ready);
        assert!(poll()?.is_none());

        let retry = state(Action::Start, Uuid::new_v4())?;
        assert!(!retry.ready);
        assert_eq!(retry.operation.action, Action::Restart);
        assert_eq!(retry.operation.revision, start.revision + 1);
        assert_eq!(poll()?.unwrap().task.operation_id, retry.operation.id);
        store.tx(|tx| {
            apply_report(
                tx,
                pool,
                &Report {
                    operation_id: retry.operation.id,
                    service_id: id,
                    revision: retry.operation.revision,
                    phase: Phase::Succeeded,
                    actr_id: Some(format!("a.{realm}")),
                    detail: String::new(),
                },
            )
        })?;

        // Simulate a queued placement left behind by older control-plane state.
        // It must be filtered at dispatch even if it predates the binding check.
        let mut rogue = started.clone();
        rogue.service_id = Uuid::new_v4();
        rogue.operation_id = Uuid::new_v4();
        store.tx(|tx| {
            let mut service = load_service(tx, id)?;
            service.id = rogue.service_id;
            service.revision = rogue.revision;
            service.state = "pending".into();
            let mut operation = start.clone();
            operation.id = rogue.operation_id;
            operation.service_id = rogue.service_id;
            tx.execute(
                "INSERT INTO services (id,document) VALUES (?1,?2)",
                params![service.id.to_string(), serde_json::to_string(&service)?],
            )?;
            tx.execute(
                "INSERT INTO operations (id,service_id,document,task) VALUES (?1,?2,?3,?4)",
                params![
                    operation.id.to_string(),
                    operation.service_id.to_string(),
                    serde_json::to_string(&operation)?,
                    serde_json::to_string(&rogue)?,
                ],
            )?;
            Ok(())
        })?;
        assert!(poll()?.is_none());
        assert!(
            store
                .tx(|tx| { Ok(load_operation(tx, rogue.operation_id)?.phase == Phase::Failed) })?
        );

        store.tx(|tx| {
            tx.execute("UPDATE pools SET enabled=0 WHERE id=?1", [pool.to_string()])?;
            Ok(())
        })?;
        let stop = desired(Action::Stop, Uuid::new_v4())?;
        assert_eq!(desired(Action::Stop, Uuid::new_v4())?.id, stop.id);
        // The response's desired_state describes the replayed request. The
        // current operation remains Stop and must be read independently.
        let replayed_start = state(Action::Start, original_request)?;
        assert_eq!(replayed_start.operation.id, start.id);
        assert_eq!(replayed_start.desired_state, "running");
        assert_eq!(replayed_start.service_state, "pending");
        assert_eq!(replayed_start.health, WorkloadHealth::Unknown);
        assert_eq!(store.tx(|tx| latest_service_operation(tx, id))?.id, stop.id);
        let stopped = poll()?.context("fixed stop was not dispatched")?.task;
        assert_eq!(stopped.action, Action::Stop);
        assert_eq!(stopped.pool_id, pool);
        store.tx(|tx| {
            apply_report(
                tx,
                pool,
                &Report {
                    operation_id: stop.id,
                    service_id: id,
                    revision: stop.revision,
                    phase: Phase::Succeeded,
                    actr_id: None,
                    detail: String::new(),
                },
            )
        })?;
        assert_eq!(desired(Action::Stop, Uuid::new_v4())?.id, stop.id);
        let replayed_start = state(Action::Start, original_request)?;
        assert_eq!(replayed_start.operation.id, start.id);
        assert_eq!(replayed_start.service_state, "stopped");
        assert_eq!(replayed_start.health, WorkloadHealth::Unknown);
        assert_eq!(store.tx(|tx| latest_service_operation(tx, id))?.id, stop.id);
        assert!(poll()?.is_none());
        assert!(desired(Action::Start, Uuid::new_v4()).is_err());

        // Once re-enabled, the same already reserved pool can restart the
        // Service without another placement or a fresh capacity reservation.
        store.tx(|tx| {
            tx.execute(
                "UPDATE pools SET enabled=1, last_seen=0 WHERE id=?1",
                [pool.to_string()],
            )?;
            Ok(())
        })?;
        let restart = desired(Action::Start, Uuid::new_v4())?;
        assert_eq!(restart.revision, stop.revision + 1);
        assert_eq!(store.service(id)?.pool_id, Some(pool));
        let cancel = desired(Action::Stop, Uuid::new_v4())?;
        assert_eq!(store.operation(restart.id)?.phase, Phase::Canceled);
        let cleanup = poll()?
            .context("stop did not replace the unclaimed start")?
            .task;
        assert_eq!(cleanup.operation_id, cancel.id);
        assert_eq!(cleanup.action, Action::Stop);
        store.tx(|tx| {
            apply_report(
                tx,
                pool,
                &Report {
                    operation_id: cancel.id,
                    service_id: id,
                    revision: cancel.revision,
                    phase: Phase::Succeeded,
                    actr_id: None,
                    detail: String::new(),
                },
            )
        })?;
        let claimed = desired(Action::Start, Uuid::new_v4())?;
        assert_eq!(poll()?.unwrap().task.operation_id, claimed.id);
        let superseding = desired(Action::Stop, Uuid::new_v4())?;
        assert_eq!(store.operation(claimed.id)?.phase, Phase::Canceled);
        assert_eq!(poll()?.unwrap().task.operation_id, superseding.id);
        store.tx(|tx| {
            for op in [&claimed, &superseding] {
                apply_report(
                    tx,
                    pool,
                    &Report {
                        operation_id: op.id,
                        service_id: id,
                        revision: op.revision,
                        phase: Phase::Succeeded,
                        actr_id: None,
                        detail: String::new(),
                    },
                )?;
            }
            Ok(())
        })?;
        assert_eq!(store.service(id)?.state, "stopped");
        let restart = desired(Action::Start, Uuid::new_v4())?;
        store.tx(|tx| {
            tx.execute(
                "DELETE FROM local_releases WHERE service_id=?1",
                [id.to_string()],
            )?;
            Ok(())
        })?;
        assert!(poll()?.is_none());
        assert_eq!(store.operation(restart.id)?.phase, Phase::Failed);
        Ok(())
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
                "INSERT INTO pools (id,name,certificate_hash,enabled,capacity,last_seen) SELECT ?1,'Second','fixture-b',enabled,capacity,last_seen FROM pools WHERE id=?2",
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

    #[test]
    fn local_release_rejects_foreign_operator_and_stale_or_changed_revision() -> Result<()> {
        let (_home, store, pool) = local_store()?;
        let other_pool = Uuid::new_v4();
        store.tx(|tx| {
            tx.execute(
                "INSERT INTO pools (id,name,certificate_hash,enabled,capacity,last_seen) SELECT ?1,'Second','fixture-b',enabled,capacity,last_seen FROM pools WHERE id=?2",
                params![other_pool.to_string(), pool.to_string()],
            )?;
            Ok(())
        })?;
        let id = Uuid::new_v4();
        let (release, manifest, sig, lock, operator) =
            fixture(pool, id, "backend", "model", &"01".repeat(32), false)?;
        let signed = release.clone().sign(&operator)?;
        let prepare = |approval: &SignedRelease, key: &VerifyingKey| {
            store.prepare_local(approval, key, &manifest, &sig, lock.as_deref())
        };
        let service = prepare(&signed, &operator.verifying_key())?;
        assert_eq!(prepare(&signed, &operator.verifying_key())?.id, id);

        let foreign = SigningKey::from_bytes(&[22; 32]);
        assert!(prepare(&signed, &foreign.verifying_key()).is_err());
        let foreign_signed = release.clone().sign(&foreign)?;
        assert!(
            prepare(&foreign_signed, &foreign.verifying_key())
                .err()
                .context("foreign operator was accepted")?
                .to_string()
                .contains("conflicting local release or operator")
        );

        store.tx(|tx| {
            let mut service = load_service(tx, id)?;
            service.state = "stopped".into();
            super::super::save_service(tx, &service)
        })?;
        let mut next = release.clone();
        next.generation += 1;
        next.issued_ms += 1;
        assert!(
            prepare(&next.clone().sign(&foreign)?, &foreign.verifying_key()).is_err(),
            "a different operator must not replace a stopped Service's release"
        );
        let mut changed = next.clone();
        changed.package_ref = "other".into();
        assert!(
            prepare(&changed.sign(&operator)?, &operator.verifying_key())
                .err()
                .context("changed package reference was accepted")?
                .to_string()
                .contains("different local Service release")
        );
        let mut moved = next.clone();
        moved.pool_id = other_pool;
        assert!(prepare(&moved.sign(&operator)?, &operator.verifying_key()).is_err());
        assert_eq!(
            store
                .local_selection(&service, &release.audience)?
                .context("original release was changed by a rejected update")?
                .generation,
            release.generation
        );

        let next_signed = next.clone().sign(&operator)?;
        let current = prepare(&next_signed, &operator.verifying_key())?;
        assert_eq!(prepare(&next_signed, &operator.verifying_key())?.id, id);
        assert!(prepare(&signed, &operator.verifying_key()).is_err());
        assert_eq!(
            store
                .local_selection(&current, &next.audience)?
                .context("current release was changed by a stale retry")?
                .digest()?,
            next.digest()?
        );
        Ok(())
    }

    #[test]
    fn local_release_rotation_requires_stopped_and_released_accelerator() -> Result<()> {
        let (_home, store, pool) = local_store()?;
        let id = Uuid::new_v4();
        let (release, manifest, sig, lock, operator) =
            fixture(pool, id, "backend", "model", &"01".repeat(32), false)?;
        let prepare = |approval: &SignedRelease| {
            store.prepare_local(
                approval,
                &operator.verifying_key(),
                &manifest,
                &sig,
                lock.as_deref(),
            )
        };
        prepare(&release.clone().sign(&operator)?)?;
        let mut next = release;
        next.generation += 1;
        next.issued_ms += 1;
        let signed = next.clone().sign(&operator)?;
        assert!(prepare(&signed).is_err(), "available is not stopped");

        store.tx(|tx| {
            let mut service = load_service(tx, id)?;
            let operation = begin_operation(tx, &mut service, Action::Start)?;
            service.state = "stopped".into();
            super::super::save_service(tx, &service)?;
            tx.execute(
                "INSERT INTO accelerator_leases
                 (pool_id,slot,operation_id,instance_id,owner,issued_ms,observed_ms,state)
                 VALUES (?1,0,?2,?3,?4,1,1,'active')",
                params![
                    pool.to_string(),
                    operation.id.to_string(),
                    Uuid::new_v4().to_string(),
                    json!({"service_id": id}).to_string(),
                ],
            )?;
            Ok(())
        })?;
        for state in ["active", "fenced", "quarantined"] {
            store.tx(|tx| {
                tx.execute(
                    "UPDATE accelerator_leases SET state=?1 WHERE pool_id=?2",
                    params![state, pool.to_string()],
                )?;
                Ok(())
            })?;
            assert!(
                prepare(&signed).is_err(),
                "an expired {state} accelerator must not allow rotation"
            );
        }
        // This fixture simulates a separately confirmed release; it does not
        // exercise the production accelerator cleanup transition.
        store.tx(|tx| {
            tx.execute(
                "UPDATE accelerator_leases SET state='released' WHERE pool_id=?1",
                [pool.to_string()],
            )?;
            Ok(())
        })?;
        let current = prepare(&signed)?;
        assert_eq!(
            store
                .local_selection(&current, &next.audience)?
                .context("missing rotated local release")?
                .generation,
            next.generation
        );
        Ok(())
    }

    #[test]
    fn local_release_revocation_blocks_selection_but_preserves_verified_shutdown() -> Result<()> {
        let (_home, store, pool) = local_store()?;
        let id = Uuid::new_v4();
        let (release, manifest, sig, lock, operator) =
            fixture(pool, id, "backend", "model", &"01".repeat(32), false)?;
        let signed = release.clone().sign(&operator)?;
        let service = store.prepare_local(
            &signed,
            &operator.verifying_key(),
            &manifest,
            &sig,
            lock.as_deref(),
        )?;
        store.tx(|tx| {
            tx.execute(
                "UPDATE temp.fixture_authority SET pins=json_set(pins,'$.release.state','revoked') WHERE service=?1",
                [id.to_string()],
            )?;
            Ok(())
        })?;
        assert!(store.local_selection(&service, &release.audience).is_err());
        assert!(
            store
                .tx(|tx| Store::checked_local_selection(tx, &service, &release.audience, true))?
                .is_some()
        );
        let mut corrupt = signed;
        corrupt.signature = "00".repeat(64);
        store.tx(|tx| {
            tx.execute(
                "UPDATE local_releases SET approval=?1 WHERE service_id=?2",
                params![serde_json::to_vec(&corrupt)?, id.to_string()],
            )?;
            Ok(())
        })?;
        assert!(
            store
                .tx(|tx| Store::checked_local_selection(tx, &service, &release.audience, true))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn rotating_local_release_works_before_any_accelerator_lease() -> Result<()> {
        let (_home, store, pool) = local_store()?;
        let service_id = Uuid::new_v4();
        let (release, manifest, sig, lock, operator) = fixture(
            pool,
            service_id,
            "backend",
            "model",
            &"01".repeat(32),
            false,
        )?;
        store.prepare_local(
            &release.clone().sign(&operator)?,
            &operator.verifying_key(),
            &manifest,
            &sig,
            lock.as_deref(),
        )?;
        // Mark the Service stopped and drop accelerator_leases to simulate a
        // database initialized before accelerator_leases existed.
        store.tx(|tx| {
            let mut service = load_service(tx, service_id)?;
            service.state = "stopped".into();
            super::super::save_service(tx, &service)?;
            tx.execute_batch("DROP TABLE IF EXISTS accelerator_leases;")?;
            Ok(())
        })?;
        let mut next = release;
        next.generation += 1;
        next.issued_ms += 1;
        let rotated = store.prepare_local(
            &next.clone().sign(&operator)?,
            &operator.verifying_key(),
            &manifest,
            &sig,
            lock.as_deref(),
        )?;
        assert_eq!(rotated.id, service_id);
        let stored = store
            .local_selection(&rotated, &next.audience)?
            .context("missing rotated local release")?;
        assert_eq!(stored.generation, next.generation);
        Ok(())
    }

    #[test]
    fn fixed_start_parks_without_pool_authorization_and_rejects_wrong_audience() -> Result<()> {
        let (_home, store, pool) = local_store()?;
        let service_id = Uuid::new_v4();
        let (release, manifest, sig, lock, operator) = fixture(
            pool,
            service_id,
            "backend",
            "model",
            &"01".repeat(32),
            false,
        )?;
        let signed = release.clone().sign(&operator)?;
        store.prepare_local(
            &signed,
            &operator.verifying_key(),
            &manifest,
            &sig,
            lock.as_deref(),
        )?;
        // Bind as a stopped deployed Service with a queued Start task and no pool_authorizations row.
        let op_id = store.tx(|tx| {
            let mut service = load_service(tx, service_id)?;
            service.deployment = Some(serde_json::from_value(json!({
                "package": release.package,
                "package_ref": release.package_ref,
                "realm": "demo@example.org",
                "issuer": "https://issuer.example",
                "ice_urls": [],
                "signaling": "wss://sig.example",
                "service_href": "https://pool.example/packages/model.actr",
                "open_join": false,
                "profile_sequence": 1,
                "cpu_millis": release.resources.cpu_millis,
                "memory_bytes": release.resources.memory_bytes,
                "storage_bytes": release.resources.storage_bytes,
            }))?);
            let op = begin_operation(tx, &mut service, Action::Start)?;
            service.state = "stopped".into();
            tx.execute(
                "INSERT INTO service_credentials (service_id) VALUES (?1)",
                [service_id.to_string()],
            )?;
            super::super::save_service(tx, &service)?;
            super::super::queue(tx, &service, &op)?;
            Ok(op.id)
        })?;
        // No pool_authorizations row yet: poll must park in WaitingForAgent, not fail.
        let claimed = store.poll_next_task(pool, "fixture", false, |_| {
            Ok(super::super::ServiceAdmission::AwaitingInvite)
        })?;
        assert!(claimed.is_none());
        let parked = store.tx(|tx| load_operation(tx, op_id))?;
        assert_eq!(parked.phase, Phase::WaitingForAgent);
        assert_eq!(
            parked.detail,
            "Waiting for a matching workload authorization"
        );
        // Mismatched or missing audience on action_with_audience must be rejected.
        assert!(
            store
                .action_with_audience(service_id, Action::Start, "bad-aud", Some("wrong.example"))
                .is_err()
        );
        assert!(
            store
                .action_with_audience(service_id, Action::Start, "no-aud", None)
                .is_err()
        );
        // Deleting a prepared fixed Service clears fixed_pool_services.
        store.tx(|tx| {
            let mut service = load_service(tx, service_id)?;
            service.state = "available".into();
            service.deployment = None;
            service.realm = None;
            super::super::save_service(tx, &service)?;
            Store::bind_fixed_pool(tx, pool, service_id)?;
            Ok(())
        })?;
        store.delete_prepared(service_id)?;
        let bound: bool = store.tx(|tx| {
            Ok(tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM fixed_pool_services WHERE service_id=?1)",
                [service_id.to_string()],
                |row| row.get(0),
            )?)
        })?;
        assert!(!bound);
        Ok(())
    }
}
