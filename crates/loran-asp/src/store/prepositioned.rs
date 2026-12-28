//! Ordinary pool packages and confidential fixed releases have separate authority.
use super::*;
use crate::protocol::{
    Backend,
    prepositioned::{Inspection, Metadata, PREFIX, PoolPackage, Report},
};
use anyhow::bail;

pub(super) fn schema(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS package_probes (
        pool TEXT PRIMARY KEY REFERENCES pools(id), id TEXT UNIQUE NOT NULL,
        expires INTEGER NOT NULL, request TEXT NOT NULL, result TEXT
    );
    CREATE TABLE IF NOT EXISTS pool_packages (
        pool TEXT NOT NULL REFERENCES pools(id), digest TEXT NOT NULL,
        item TEXT NOT NULL, filename TEXT NOT NULL, metadata TEXT NOT NULL,
        PRIMARY KEY(pool,digest)
    );",
    )?;
    Ok(())
}

#[derive(Clone)]
pub(crate) struct Registered {
    pub item: PoolPackage,
    pub filename: String,
    pub metadata: Metadata,
}
impl Registered {
    pub fn package(&self) -> Package {
        Package {
            name: self.item.artifact.actor_type.clone(),
            profile: actr_pack::oci::CONTAINER_PROFILE.into(),
            service: self.item.artifact.clone(),
            publisher_id: None,
            front: None,
        }
    }
    pub fn grants(
        &self,
        values: &crate::protocol::WorkloadConfig,
    ) -> Result<crate::protocol::artifact::NetworkGrants> {
        let (manifest, privacy) = self.metadata.parse()?;
        crate::protocol::artifact::grants_from_manifest(
            &manifest,
            privacy.as_ref(),
            values,
            &self.item.artifact.sha256,
        )
    }
}

fn eligible(tx: &Transaction<'_>, pool: Uuid, peer: Option<&str>) -> Result<()> {
    let (capacity, seen): (String, u64) = tx
        .query_row(
            "SELECT capacity,last_seen FROM pools
         WHERE id=?1 AND enabled AND (?2 IS NULL OR certificate_hash=?2)",
            params![pool.to_string(), peer],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .context("Agent certificate is not registered for this resource pool")?;
    let c: Capacity = serde_json::from_str(&capacity)?;
    ensure!(
        recent(seen)
            && c.backend == Backend::Vm
            && c.profiles
                .iter()
                .any(|p| p == actr_pack::oci::CONTAINER_PROFILE),
        "expected an online OCI VM pool"
    );
    ensure!(
        direct_deployment::fresh_test_pool(tx, pool)?.is_none(),
        "fresh Test pool cannot use ordinary prepositioned packages"
    );
    Ok(())
}

/// Bound to the exact pool/digest pair previously inspected by the VM.
pub(super) fn standard_gpu(tx: &Transaction<'_>, pool: Uuid, digest: &str) -> Result<bool> {
    Ok(tx.query_row("SELECT EXISTS(SELECT 1 FROM pool_packages WHERE pool=?1 AND digest=?2 AND json_extract(item,'$.standard_gpu') IS NOT NULL)",
        params![pool.to_string(),digest], |r|r.get(0))?)
}

pub(crate) fn lookup(
    tx: &Transaction<'_>,
    pool: Uuid,
    href: &str,
    digest: &str,
) -> Result<Option<Registered>> {
    if !href.contains(PREFIX) {
        return Ok(None);
    }
    let (item, filename, metadata): (String, String, String) = tx
        .query_row(
            "SELECT item,filename,metadata FROM pool_packages WHERE pool=?1 AND digest=?2",
            params![pool.to_string(), digest],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .context("local package not registered for this pool")?;
    let item: PoolPackage = serde_json::from_str(&item)?;
    ensure!(
        item.pool_id == pool && item.artifact.sha256 == digest && item.href == href,
        "invalid registered package reference"
    );
    Ok(Some(Registered {
        item,
        filename,
        metadata: serde_json::from_str(&metadata)?,
    }))
}

pub(crate) fn for_task(
    tx: &Transaction<'_>,
    pool: Uuid,
    d: &Deployment,
) -> Result<Option<Registered>> {
    let release = lookup(tx, pool, &d.service_href, &d.package.service.sha256)?;
    ensure!(
        release.as_ref().map(|r| &r.filename) == d.pool_package_file.as_ref(),
        "local package binding changed"
    );
    if let Some(r) = &release {
        ensure!(
            serde_json::to_value(r.package())? == serde_json::to_value(&d.package)?,
            "local package identity mismatch"
        );
    }
    Ok(release)
}

pub(crate) type Candidate = (Uuid, Inspection, Option<Report>);
impl Store {
    pub(crate) fn registered(
        &self,
        pool: Uuid,
        href: &str,
        digest: &str,
    ) -> Result<Option<Registered>> {
        self.tx(|tx| lookup(tx, pool, href, digest))
    }
    pub(crate) fn pool_packages(&self) -> Result<Vec<PoolPackage>> {
        self.tx(|tx| {
            let mut stmt = tx.prepare("SELECT item FROM pool_packages ORDER BY pool,digest")?;
            stmt.query_map([], |r| r.get::<_, String>(0))?
                .map(|s| Ok(serde_json::from_str(&s?)?))
                .collect()
        })
    }
    pub(crate) fn begin_probe(&self, pool: Uuid, request: &Inspection) -> Result<()> {
        crate::protocol::prepositioned::check_filename(&request.filename)?;
        self.tx(|tx| {
            eligible(tx, pool, None)?;
            tx.execute(
                "INSERT OR REPLACE INTO package_probes(pool,id,expires,request)
                VALUES(?1,?2,?3,?4)",
                params![
                    pool.to_string(),
                    request.id.to_string(),
                    now() + 3600,
                    serde_json::to_string(request)?
                ],
            )?;
            Ok(())
        })
    }
    pub(crate) fn pending_probe(&self, pool: Uuid, peer: &str) -> Result<Option<Inspection>> {
        self.tx(|tx| {
            eligible(tx, pool, Some(peer))?;
            tx.query_row(
                "SELECT request FROM package_probes
                 WHERE pool=?1 AND result IS NULL AND expires>?2",
                params![pool.to_string(), now()],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(|json| Ok(serde_json::from_str(&json)?))
            .transpose()
        })
    }
    pub(crate) fn report_probe(&self, pool: Uuid, peer: &str, result: Report) -> Result<()> {
        self.tx(|tx| {
            eligible(tx, pool, Some(peer))?;
            let updated = tx.execute(
                "UPDATE package_probes SET result=?1
                 WHERE pool=?2 AND id=?3 AND result IS NULL AND expires>?4",
                params![
                    serde_json::to_string(&result)?,
                    pool.to_string(),
                    result.id.to_string(),
                    now()
                ],
            )?;
            ensure!(updated == 1, "stale inspection");
            Ok(())
        })
    }
    pub(crate) fn candidate(&self, id: Uuid) -> Result<Candidate> {
        self.tx(|tx| {
            let (pool, request, result): (String, String, Option<String>) = tx
                .query_row(
                    "SELECT pool,request,result FROM package_probes WHERE id=?1 AND expires>?2",
                    params![id.to_string(), now()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?
                .context("inspection expired or replaced")?;
            Ok((
                pool.parse()?,
                serde_json::from_str(&request)?,
                result.as_deref().map(serde_json::from_str).transpose()?,
            ))
        })
    }
    pub(crate) fn register_checked(&self, id: Uuid, r: Registered) -> Result<()> {
        self.tx(|tx| {
            eligible(tx, r.item.pool_id, None)?;
            let pool = r.item.pool_id.to_string();
            let removed = tx.execute(
                "DELETE FROM package_probes
                 WHERE id=?1 AND pool=?2 AND result IS NOT NULL AND expires>?3",
                params![id.to_string(), pool, now()],
            )?;
            ensure!(removed == 1, "inspection expired or replaced");
            let inserted = tx.execute(
                "INSERT OR IGNORE INTO pool_packages(pool,digest,item,filename,metadata)
                 VALUES(?1,?2,?3,?4,?5)",
                params![
                    pool,
                    r.item.artifact.sha256,
                    serde_json::to_string(&r.item)?,
                    r.filename,
                    serde_json::to_string(&r.metadata)?
                ],
            )?;
            if inserted != 1 {
                bail!("already registered on this pool")
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authenticated_probe_and_pool_binding_survive_restart() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("asp.db");
        let store = Store::open(&db)?;
        let capacity = Capacity {
            backend: Backend::Vm,
            architecture: "x86_64".into(),
            cpu_millis: 8000,
            memory_bytes: 1 << 30,
            storage_bytes: 1 << 30,
            profiles: vec!["actr.container/1".into()],
            storage_class: None,
            kubernetes: None,
        };
        store.invite("GPU", "invite")?;
        let pool = store
            .enroll("invite", "csr", &capacity, None, |id| {
                Ok(crate::store::test_issuance(id, "cert", "fingerprint"))
            })?
            .pool_id;
        let request = Inspection {
            id: Uuid::new_v4(),
            filename: "model.actr".into(),
            publisher: "afp.example".into(),
            key: [7; 32],
        };
        assert!(store.begin_probe(pool, &request).is_err());
        store.enable_pool(pool, true)?;
        store.poll(pool, "fingerprint", &capacity, &[], &[], true)?;
        store.begin_probe(pool, &request)?;
        assert!(store.pending_probe(pool, "other").is_err());
        assert_eq!(
            store.pending_probe(pool, "fingerprint")?.unwrap().id,
            request.id
        );
        let report = |id| Report {
            id,
            metadata: None,
            missing: true,
        };
        assert!(
            store
                .report_probe(pool, "other", report(request.id))
                .is_err()
        );
        assert!(
            store
                .report_probe(pool, "fingerprint", report(Uuid::new_v4()))
                .is_err()
        );
        store.report_probe(pool, "fingerprint", report(request.id))?;
        assert!(
            store
                .report_probe(pool, "fingerprint", report(request.id))
                .is_err()
        );
        assert!(store.candidate(request.id)?.2.unwrap().missing);
        assert!(store.pending_probe(pool, "fingerprint")?.is_none());
        let next = Inspection {
            id: Uuid::new_v4(),
            ..request.clone()
        };
        store.begin_probe(pool, &next)?;
        assert!(store.candidate(request.id).is_err());
        let digest = "b".repeat(64);
        let href = crate::protocol::prepositioned::package_url("https://afp.example", &digest)?;
        let metadata = Metadata {
            standard_gpu: None,
            sha256: digest.clone(),
            size: 123,
            manifest: "fixture".into(),
            signature: String::new(),
            contracts: Default::default(),
        };
        let item = PoolPackage {
            standard_gpu: None,
            size: metadata.size,
            pool_id: pool,
            href: href.clone(),
            artifact: Artifact {
                actor_type: "afp.example/model@1".into(),
                sha256: digest.clone(),
                public_key: "key".into(),
                key_id: "key-id".into(),
            },
            profile: serde_json::json!({}),
        };
        let registered = Registered {
            item,
            filename: next.filename,
            metadata: metadata.clone(),
        };
        assert!(store.register_checked(next.id, registered.clone()).is_err());
        store.report_probe(
            pool,
            "fingerprint",
            Report {
                id: next.id,
                metadata: Some(metadata),
                missing: false,
            },
        )?;
        let mut task: Deployment = serde_json::from_value(serde_json::json!({
            "package": registered.package(),"realm":"demo@afp.example","issuer":"","signaling":"","ice_urls":[],
            "service_href":href,"pool_package_file":"model.actr","open_join":false,"profile_sequence":1,
            "cpu_millis":1000,"memory_bytes":1024,"storage_bytes":1024
        }))?;
        store.register_checked(next.id, registered.clone())?;
        store.tx(|tx| {
            assert!(!standard_gpu(tx, pool, &digest)?);
            let gpu = crate::protocol::prepositioned::StandardGpu {
                model: "NVIDIA H20".into(),
                memory_mib: 97871,
            };
            let mut item = registered.item.clone();
            item.standard_gpu = Some(gpu);
            tx.execute(
                "UPDATE pool_packages SET item=?1 WHERE pool=?2 AND digest=?3",
                params![serde_json::to_string(&item)?, pool.to_string(), digest],
            )?;
            assert!(standard_gpu(tx, pool, &digest)?);
            assert!(!standard_gpu(tx, Uuid::new_v4(), &digest)?);
            let mut first = insert_service(tx, registered.package(), "first".into())?;
            first.prepared_resources = Some(Resources {
                cpu_millis: 1,
                memory_bytes: 1,
                storage_bytes: 1,
            });
            check_pool(tx, pool, &first)?;
            first.pool_id = Some(pool);
            save_service(tx, &first)?;
            let mut second = insert_service(tx, registered.package(), "second".into())?;
            second.prepared_resources = first.prepared_resources;
            assert!(
                check_pool(tx, pool, &second)
                    .unwrap_err()
                    .to_string()
                    .contains("GPU slot")
            );
            first.mark_deleted();
            save_service(tx, &first)?;
            check_pool(tx, pool, &second)
        })?;
        assert!(store.tx(|tx| for_task(tx, pool, &task))?.is_some());
        task.pool_package_file = Some("substitute.actr".into());
        assert!(store.tx(|tx| for_task(tx, pool, &task)).is_err());
        task.pool_package_file = None;
        assert!(store.tx(|tx| for_task(tx, pool, &task)).is_err());
        drop(store);
        let store = Store::open(&db)?;
        assert!(store.registered(Uuid::new_v4(), &href, &digest).is_err());
        assert!(
            store
                .registered(pool, &href.replace("afp.example", "other.example"), &digest)
                .is_err()
        );
        assert!(store.registered(pool, &href, &"a".repeat(64)).is_err());
        assert!(
            store
                .registered(pool, "https://afp.example/public", &digest)?
                .is_none()
        );
        assert_eq!(
            store.registered(pool, &href, &digest)?.unwrap().filename,
            "model.actr"
        );
        assert!(!serde_json::to_string(&store.pool_packages()?)?.contains("model.actr"));
        Ok(())
    }
}
