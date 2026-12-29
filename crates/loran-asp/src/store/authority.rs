//! The administrator maintains these pins outside the deployment, ASP database
//! and guest rollback domains. Missing or inconsistent reads deny new work.
use super::Store;
use actr_protocol::verifier::{compute::execution::Deployment, hash_bytes};
use anyhow::{Context, Result, ensure};
use asp_protocol::{
    authorization::PoolAuthorization,
    local::{Release, SignedRelease},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{fs, io::Read, path::Path};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    generation: u64,
    sha256: String,
    state: String,
}
impl Pin {
    fn check(&self, generation: u64, digest: [u8; 32]) -> Result<()> {
        ensure!(
            (1..1 << 53).contains(&generation)
                && self.state == "active"
                && self.generation == generation
                && self.sha256 == hex::encode(digest)
                && digest != [0; 32],
            "missing, revoked or stale authority"
        );
        Ok(())
    }
    fn grant(&self, encoded: &str, kind: &str) -> Result<serde_json::Value> {
        let raw = STANDARD.decode(encoded)?;
        let envelope = actr_protocol::signed_json::parse(&raw)?;
        let body = STANDARD.decode(envelope["payload"].as_str().context("missing grant body")?)?;
        let claims = actr_protocol::signed_json::parse(&body)?;
        ensure!(
            envelope["format"] == kind && claims["format"] == kind,
            "wrong authorization type"
        );
        self.check(
            claims["generation"]
                .as_u64()
                .context("missing grant generation")?,
            hash_bytes(&raw),
        )?;
        Ok(claims)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Authority {
    service: Uuid,
    pool: Uuid,
    storage: Pin,
    workload: Option<Pin>,
    release: Option<Pin>,
    deployment: Option<Pin>,
}

#[cfg(unix)]
fn trusted_read(path: &Path) -> Result<Vec<u8>> {
    use std::os::unix::fs::MetadataExt;
    for dir in path.ancestors().skip(1) {
        let m = dir.symlink_metadata()?;
        ensure!(
            m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0,
            "unsafe authority directory"
        );
    }
    let stamp = |m: fs::Metadata| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec(), m.len());
    let md = path.symlink_metadata()?;
    ensure!(
        md.is_file()
            && md.uid() == 0
            && md.nlink() == 1
            && md.mode() & 0o022 == 0
            && md.len() <= 4096,
        "unsafe authority file"
    );
    let before = stamp(md);
    let mut f = fs::File::open(path)?;
    ensure!(stamp(f.metadata()?) == before, "authority replaced");
    let mut b = Vec::new();
    f.by_ref().take(4097).read_to_end(&mut b)?;
    ensure!(
        b.len() as u64 == before.4 && stamp(path.symlink_metadata()?) == before,
        "authority changed"
    );
    Ok(b)
}

#[cfg(not(unix))]
fn trusted_read(_: &Path) -> Result<Vec<u8>> {
    anyhow::bail!("no trusted authority store")
}

fn read(db: &Connection, service: Uuid, pool: Uuid) -> Result<Authority> {
    #[cfg(any(test, feature = "test-fixtures"))]
    if let Some(state) = fixture(db, service)? {
        ensure!(state.pool == pool, "wrong pool");
        return Ok(state);
    }
    let _ = db;
    let path = Path::new("/var/lib/nahwa-verifier/authority")
        .join(service.to_string())
        .join("authority.json");
    let floor = Path::new("/var/lib/nahwa-verifier/floors")
        .join(service.to_string())
        .join("authority.json");
    let raw = trusted_read(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            path.metadata()?.dev() != floor.metadata()?.dev(),
            "authority requires independent storage"
        );
    }
    ensure!(
        trusted_read(&floor)? == raw && trusted_read(&path)? == raw,
        "authority rollback or incomplete update"
    );
    let a: Authority = serde_json::from_slice(&raw)?;
    ensure!(
        a.service == service && a.pool == pool && !service.is_nil() && !pool.is_nil(),
        "wrong authority scope"
    );
    Ok(a)
}

impl Authority {
    fn release(&self, r: &Release) -> Result<()> {
        ensure!(
            self.service == r.service_id && self.pool == r.pool_id,
            "wrong approval scope"
        );
        self.release
            .as_ref()
            .context("missing approved release")?
            .check(r.generation, r.digest()?)
    }
    fn deployment(&self, d: &Deployment) -> Result<()> {
        ensure!(
            self.service == d.service && self.pool == d.pool,
            "wrong deployment scope"
        );
        self.deployment
            .as_ref()
            .context("missing approved deployment")?
            .check(d.generation, d.digest().map_err(anyhow::Error::msg)?)?;
        ensure!(
            self.release
                .as_ref()
                .is_some_and(|p| p.state == "active" && p.sha256 == hex::encode(d.release)),
            "release changed"
        );
        Ok(())
    }
    fn storage(&self, delivery: &PoolAuthorization) -> Result<()> {
        let storage = self
            .storage
            .grant(&delivery.storage, "actrium.storage-grant/2")?;
        ensure!(
            storage["pool"] == self.pool.to_string()
                && storage["service"] == self.service.to_string(),
            "unrelated storage"
        );
        Ok(())
    }
    fn complete(&self, delivery: &PoolAuthorization) -> Result<Deployment> {
        self.storage(delivery)?;
        let grant = self
            .workload
            .as_ref()
            .context("missing workload pin")?
            .grant(
                delivery.workload.as_deref().context("missing workload")?,
                "actrium.workload-grant/2",
            )?;
        let raw = STANDARD.decode(
            delivery
                .deployment
                .as_deref()
                .context("missing deployment")?,
        )?;
        let d: Deployment = serde_json::from_value(actr_protocol::signed_json::parse(&raw)?)?;
        ensure!(
            grant["storage_grant_sha256"] == self.storage.sha256
                && grant["service"] == self.service.to_string()
                && grant["archive_sha256"] == hex::encode(d.archive)
                && grant["deployment_sha256"] == hex::encode(hash_bytes(&raw)),
            "unrelated workload grant"
        );
        self.deployment(&d)?;
        Ok(d)
    }
}

pub(super) fn check_release(db: &Connection, r: &Release) -> Result<()> {
    read(db, r.service_id, r.pool_id)?.release(r)
}
fn delivery(db: &Connection, pool: Uuid) -> Result<PoolAuthorization> {
    let raw: String = db.query_row(
        "SELECT document FROM pool_authorizations JOIN pools
         ON pools.id=pool_authorizations.pool_id WHERE pools.id=?1 AND pools.enabled=1",
        [pool.to_string()],
        |row| row.get(0),
    )?;
    let d: PoolAuthorization = serde_json::from_str(&raw)?;
    ensure!(d.valid_transport(), "bad grant transport");
    Ok(d)
}

pub(super) fn allow_start(db: &Connection, r: &Release) -> Result<()> {
    let a = read(db, r.service_id, r.pool_id)?;
    a.release(r)?;
    #[cfg(test)]
    if fixture(db, r.service_id)?.is_some() && a.deployment.is_none() {
        return Ok(());
    }
    let d = a.complete(&delivery(db, a.pool)?)?;
    ensure!(d.release == r.digest()?, "wrong local release");
    Ok(())
}

fn ensure_service_active(
    tx: &rusqlite::Transaction<'_>,
    service_id: Uuid,
    pool: Uuid,
) -> Result<()> {
    let service = super::load_service(tx, service_id)?;
    let latest = super::latest_service_operation(tx, service_id)?;
    ensure!(
        service.pool_id == Some(pool)
            && latest.revision == service.revision
            && matches!(service.state.as_str(), "pending" | "running")
            && !latest.cancel_deployment
            && matches!(
                latest.action,
                crate::protocol::Action::Start | crate::protocol::Action::Restart
            )
            && matches!(
                (latest.phase, service.state.as_str()),
                (crate::protocol::Phase::Running, "pending")
                    | (crate::protocol::Phase::Succeeded, "running")
            ),
        "Service is not actively authorized"
    );
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GrantCheck {
    pub nonce: String,
    service: Uuid,
    pool: Uuid,
    storage: String,
    workload: Option<String>,
}

impl Store {
    /// Confirm the approved delivery without returning its contents.
    pub(crate) fn check_grants(&self, check: &GrantCheck) -> Result<()> {
        self.read_tx(|tx| {
            let authority = read(tx, check.service, check.pool)?;
            let delivered = delivery(tx, check.pool)?;
            ensure!(check.storage == authority.storage.sha256, "wrong storage");
            if let Some(workload) = &check.workload {
                ensure!(
                    authority
                        .workload
                        .as_ref()
                        .is_some_and(|pin| pin.sha256 == *workload),
                    "wrong workload"
                );
                ensure_service_active(tx, check.service, check.pool)?;
                authority.complete(&delivered)?;
            } else {
                authority.storage(&delivered)?;
            }
            Ok(())
        })
    }

    /// Check live, independently pinned versions after authenticating the signed inputs.
    pub fn require_current_authority(&self, d: &Deployment, signed: &SignedRelease) -> Result<()> {
        self.current_authority_digest(d, signed).map(|_| ())
    }

    /// Bind the grant to the same independently witnessed decision used for admission.
    pub fn current_authority_digest(
        &self,
        d: &Deployment,
        signed: &SignedRelease,
    ) -> Result<[u8; 32]> {
        self.tx(|tx| {
            let a = read(tx, d.service, d.pool)?;
            a.release(&signed.release)?;
            let digest = actr_protocol::verifier::hash_json(
                "actrium/rpc-authority/1",
                serde_json::to_value(&a)?,
            );
            a.deployment(d)?;
            #[cfg(any(test, feature = "test-fixtures"))]
            if fixture(tx, d.service)?.is_some() {
                return Ok(digest);
            }
            ensure!(
                a.complete(&delivery(tx, d.pool)?)? == *d,
                "staged deployment changed"
            );
            let actual: Vec<u8> = tx.query_row(
                "SELECT approval FROM local_releases WHERE service_id=?1",
                params![d.service.to_string()],
                |row| row.get(0),
            )?;
            let stored: SignedRelease = serde_json::from_slice(&actual)?;
            ensure!(
                stored.release.digest()? == d.release && stored.signature == signed.signature,
                "local release changed"
            );
            ensure_service_active(tx, d.service, d.pool)?;
            Ok(digest)
        })
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
fn fixture(db: &Connection, service: Uuid) -> Result<Option<Authority>> {
    use rusqlite::OptionalExtension;
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_temp_master WHERE name='fixture_authority')",
        [],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(None);
    }
    let raw: Option<String> = db
        .query_row(
            "SELECT pins FROM temp.fixture_authority WHERE service=?1",
            [service.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(|s| serde_json::from_str(&s))
        .transpose()
        .map_err(Into::into)
}
#[cfg(any(test, feature = "test-fixtures"))]
pub(super) fn install_fixture(db: &Connection, r: &Release, d: Option<&Deployment>) -> Result<()> {
    let pin = |generation, hash: [u8; 32]| Pin {
        generation,
        sha256: hex::encode(hash),
        state: "active".into(),
    };
    let a = Authority {
        service: r.service_id,
        pool: r.pool_id,
        storage: pin(1, [1; 32]),
        workload: None,
        release: Some(pin(r.generation, r.digest()?)),
        deployment: d
            .map(|d| d.digest().map(|v| pin(d.generation, v)))
            .transpose()
            .map_err(anyhow::Error::msg)?,
    };
    db.execute_batch("CREATE TEMP TABLE IF NOT EXISTS fixture_authority(service TEXT PRIMARY KEY,pins TEXT NOT NULL)")?;
    db.execute(
        "INSERT OR REPLACE INTO temp.fixture_authority VALUES (?1,?2)",
        params![a.service.to_string(), serde_json::to_string(&a)?],
    )?;
    Ok(())
}
#[cfg(any(test, feature = "test-fixtures"))]
impl Store {
    pub fn install_test_authority(&self, d: &Deployment, r: &SignedRelease) -> Result<()> {
        self.tx(|tx| install_fixture(tx, &r.release, Some(d)))
    }
    pub fn revoke_test_authority(&self, service: Uuid) -> Result<()> {
        self.tx(|tx| {
            tx.execute("UPDATE temp.fixture_authority SET pins=json_set(pins,'$.deployment.state','revoked') WHERE service=?1", [service.to_string()])?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn grant(value: serde_json::Value) -> (String, Pin) {
        let raw=serde_json::to_vec(&json!({
            "format":value["format"], "payload":STANDARD.encode(serde_json::to_vec(&value).unwrap()),
            "signature":"fixture"
        })).unwrap();
        (
            STANDARD.encode(&raw),
            Pin {
                generation: value["generation"].as_u64().unwrap(),
                sha256: hex::encode(hash_bytes(&raw)),
                state: "active".into(),
            },
        )
    }

    #[test]
    fn old_disk_and_same_generation_substitution_cannot_refresh_storage() {
        let service = Uuid::new_v4();
        let pool = Uuid::new_v4();
        let issue = |generation, root| {
            grant(json!({
                "format":"actrium.storage-grant/2","service":service,"pool":pool,
                "generation":generation,"rootfs":root
            }))
        };
        let (current, storage) = issue(2, "approved");
        let mut a = Authority {
            service,
            pool,
            storage,
            release: None,
            deployment: None,
            workload: None,
        };
        let mut d = PoolAuthorization {
            sequence: 1,
            storage: current.clone(),
            workload: None,
            deployment: None,
        };
        assert!(a.storage(&d).is_ok());
        assert!(a.complete(&d).is_err());
        for bad in [
            issue(1, "approved"),
            issue(2, "other"),
            issue(3, "unapproved"),
        ] {
            d.sequence += 1;
            d.storage = bad.0;
            assert!(a.storage(&d).is_err());
        }
        d.storage = current;
        a.storage.state = "revoked".into();
        assert!(a.storage(&d).is_err());
    }

    #[test]
    fn pins_fail_closed_on_unknown_state_or_out_of_range_generation() {
        let mut pin = Pin {
            generation: 1,
            sha256: hex::encode([9; 32]),
            state: "active".into(),
        };
        assert!(pin.check(1, [9; 32]).is_ok());
        assert!(pin.check(1, [8; 32]).is_err());
        for v in [0, 1 << 53, u64::MAX] {
            pin.generation = v;
            assert!(pin.check(v, [9; 32]).is_err());
        }
        pin.generation = 1;
        pin.state = "unknown".into();
        assert!(pin.check(1, [9; 32]).is_err());
    }

    #[test]
    fn service_authority_requires_active_start_or_restart_state() -> Result<()> {
        use crate::protocol::{Action, Backend, Capacity, Phase, Resources};
        use crate::store::{NewService, begin_operation, save_operation, save_service};

        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("asp.db"))?;
        let pool = Uuid::new_v4();
        let cap = Capacity {
            backend: Backend::Vm,
            architecture: "x86_64".into(),
            cpu_millis: 4000,
            memory_bytes: 8 << 30,
            storage_bytes: 8 << 30,
            profiles: vec!["actr.container/1".into()],
            storage_class: None,
            kubernetes: None,
        };
        store.tx(|tx| {
            tx.execute(
                "INSERT INTO pools (id,name,certificate_hash,enabled,capacity,last_seen) VALUES (?1,'P','cert',1,?2,?3)",
                params![
                    pool.to_string(),
                    serde_json::to_string(&cap)?,
                    super::super::now()
                ],
            )?;
            Ok(())
        })?;
        let service_id = store
            .tx(|tx| {
                let svc = store.configured_service_with_id(
                    tx,
                    "svc".into(),
                    NewService {
                        package: serde_json::from_value(json!({
                            "name":"svc", "profile":"actr.container/1",
                            "service":{"sha256":"a".repeat(64),"actor_type":"example.org/s@1.0.0","public_key":"","key_id":""}
                        }))?,
                        pool,
                        resources: Resources {
                            cpu_millis: 1000,
                            memory_bytes: 1 << 30,
                            storage_bytes: 1 << 30,
                        },
                        configuration: Default::default(),
                    },
                    Uuid::new_v4(),
                )?;
                Ok(svc.id)
            })?;
        let (storage, storage_pin) = grant(json!({
            "format": "actrium.storage-grant/2", "service": service_id, "pool": pool,
            "generation": 1,
        }));
        let deployment = Deployment {
            service: service_id,
            pool,
            package_ref: "svc".into(),
            realm: "test@pool.example".into(),
            release: [1; 32],
            profile: [2; 32],
            profile_sequence: 1,
            archive: [3; 32],
            manifest: [4; 32],
            model: [5; 32],
            guest: [6; 32],
            reference: [7; 32],
            hardware_profile: [8; 32],
            inventory: [9; 32],
            device: [10; 32],
            launcher: ed25519_dalek::SigningKey::from_bytes(&[11; 32])
                .verifying_key()
                .to_bytes(),
            verifier: ed25519_dalek::SigningKey::from_bytes(&[12; 32])
                .verifying_key()
                .to_bytes(),
            generation: 1,
        };
        let raw = serde_json::to_vec(&deployment)?;
        let (workload, workload_pin) = grant(json!({
            "format": "actrium.workload-grant/2", "service": service_id, "generation": 1,
            "storage_grant_sha256": storage_pin.sha256,
            "deployment_sha256": hex::encode(hash_bytes(&raw)),
            "archive_sha256": hex::encode(deployment.archive),
        }));
        let mut check = GrantCheck {
            nonce: "ab".repeat(32),
            service: service_id,
            pool,
            storage: storage_pin.sha256.clone(),
            workload: None,
        };
        let approved = Authority {
            service: service_id,
            pool,
            storage: storage_pin,
            workload: Some(workload_pin),
            release: Some(Pin {
                generation: 1,
                sha256: hex::encode(deployment.release),
                state: "active".into(),
            }),
            deployment: Some(Pin {
                generation: 1,
                sha256: hex::encode(deployment.digest().map_err(anyhow::Error::msg)?),
                state: "active".into(),
            }),
        };
        store.tx(|tx| {
            tx.execute_batch(
                "CREATE TEMP TABLE fixture_authority(service TEXT PRIMARY KEY,pins TEXT NOT NULL)",
            )?;
            tx.execute(
                "INSERT INTO temp.fixture_authority VALUES (?1,?2)",
                params![service_id.to_string(), serde_json::to_string(&approved)?],
            )?;
            Ok(())
        })?;
        assert!(store.publish_pool_authorization(
            pool,
            &PoolAuthorization {
                sequence: 1,
                storage,
                workload: Some(workload),
                deployment: Some(STANDARD.encode(raw)),
            }
        )?);
        assert!(store.check_grants(&check).is_ok());
        check.pool = Uuid::new_v4();
        assert!(store.check_grants(&check).is_err());
        check.pool = pool;
        check.storage = "00".repeat(32);
        assert!(store.check_grants(&check).is_err());
        check.storage = approved.storage.sha256.clone();
        check.workload = Some(approved.workload.as_ref().unwrap().sha256.clone());
        assert!(store.check_grants(&check).is_err());
        let cases = [
            ("pending", Action::Start, Phase::Running, false, true),
            ("running", Action::Start, Phase::Succeeded, false, true),
            ("running", Action::Restart, Phase::Succeeded, false, true),
            ("running", Action::Start, Phase::Succeeded, true, false),
            ("running", Action::Stop, Phase::Running, false, false),
            ("stopped", Action::Stop, Phase::Succeeded, false, false),
            ("failed", Action::Start, Phase::Failed, false, false),
            ("deleted", Action::Delete, Phase::Succeeded, false, false),
        ];
        for (state, action, phase, cancel, expected_ok) in cases {
            store.tx(|tx| {
                let mut svc = super::super::load_service(tx, service_id)?;
                svc.pool_id = Some(pool);
                let mut op = begin_operation(tx, &mut svc, action)?;
                op.phase = phase;
                op.cancel_deployment = cancel;
                svc.state = state.into();
                save_service(tx, &svc)?;
                save_operation(tx, &op)?;
                assert_eq!(
                    ensure_service_active(tx, service_id, pool).is_ok(),
                    expected_ok,
                    "{state} {action:?} {phase:?} cancel={cancel}"
                );
                Ok(())
            })?;
            assert_eq!(store.check_grants(&check).is_ok(), expected_ok);
        }
        Ok(())
    }
}
