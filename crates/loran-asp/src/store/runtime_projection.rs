//! Read-only ASP snapshots for the runtime-assurance projection.
//!
//! These records are evidence for the caller to authenticate, not an
//! authorization decision. In particular, the caller must verify the signed
//! release and the placement's owner, Service, generation, and deadlines.

use actr_protocol::verifier::compute::context::Context as AdmissionContext;
use anyhow::{Context, Result, ensure};
use sqlx::{
    SqliteConnection, SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteSynchronous},
};
use std::{path::PathBuf, time::Duration};
use uuid::Uuid;

use super::{Operation, Service, Store, accelerator};
use crate::protocol::{
    Capacity,
    accelerator::{Lease, MAX_LEASE_MS, NO_EXPIRY_MS, Owner},
};

/// Open the authority database already owned by this ASP Store. Sharing the
/// database lets admission and the accelerator fence use one SQLite writer.
pub async fn admission_pool(store: &Store) -> Result<SqlitePool> {
    let path = store
        .0
        .lock()
        .map_err(|_| anyhow::anyhow!("ASP store lock poisoned"))?
        .path()
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .context("admission needs a durable ASP database")?;
    ensure!(
        path.canonicalize()? == path && path.symlink_metadata()?.is_file(),
        "unexpected ASP database path"
    );
    Ok(SqlitePoolOptions::new()
        .max_connections(4)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(false)
                .foreign_keys(true)
                .synchronous(SqliteSynchronous::Full)
                .busy_timeout(Duration::from_secs(5)),
        )
        .await?)
}

/// Recheck the actual slot and its assignment inside the same write
/// transaction that publishes or checks the admission.
pub async fn admission_slot(
    db: &mut SqliteConnection,
    pool: Uuid,
    context: &AdmissionContext,
    now: i64,
) -> Result<Lease> {
    type Row = (String, i64, i64, String, String, bool, String);
    let (raw_owner, issued, expires, service, operation, enabled, capacity): Row = sqlx::query_as(
        "SELECT l.owner,l.issued_ms,l.expires_ms,s.document,o.document,p.enabled,p.capacity
         FROM accelerator_leases l
         JOIN pools p ON p.id=l.pool_id
         JOIN operations o ON o.id=l.operation_id
         JOIN services s ON s.id=o.service_id
         WHERE l.pool_id=? AND l.slot=0 AND l.instance_id=? AND l.generation=?
           AND s.id=? AND l.state='active' AND l.issued_ms<=?
           AND l.observed_ms<=? AND (l.expires_ms=0 OR l.expires_ms>?)
           AND NOT EXISTS(SELECT 1 FROM accelerator_leases newer
               WHERE newer.pool_id=l.pool_id AND newer.slot=l.slot
                 AND newer.generation>l.generation)",
    )
    .bind(pool.to_string())
    .bind(context.instance_id.to_string())
    .bind(i64::try_from(context.lease_generation)?)
    .bind(context.service_id.to_string())
    .bind(now)
    .bind(now)
    .bind(now)
    .fetch_optional(&mut *db)
    .await?
    .context("current accelerator generation unavailable")?;
    let owner: Owner = serde_json::from_str(&raw_owner)?;
    owner.validate()?;
    let service: Service = serde_json::from_str(&service)?;
    let operation: Operation = serde_json::from_str(&operation)?;
    let capacity: Capacity = serde_json::from_str(&capacity)?;
    ensure!(
        owner.pool_id == pool
            && owner.instance_id == context.instance_id
            && owner.service_id == context.service_id
            && owner.revision == context.deployment_revision
            && owner.release_digest == context.archive_digest
            && accelerator::assigned_documents(&service, &operation, enabled, &capacity, &owner),
        "current accelerator assignment changed"
    );
    let lease = Lease {
        owner,
        generation: context.lease_generation,
        issued_at_ms: issued.try_into()?,
        expires_at_ms: expires.try_into()?,
    };
    lease.validate()?;
    Ok(lease)
}

/// Use the appraised admission's deadline for the device after publication.
/// The first admission can shorten a provisional reservation. A failed or
/// competing publication leaves both heads unchanged.
pub async fn renew_with_admission(
    db: &mut SqliteConnection,
    prior: Lease,
    issued_ms: u64,
    expires_ms: u64,
    now: i64,
) -> Result<i64> {
    prior.validate()?;
    let issued = i64::try_from(issued_ms)?;
    let expires = i64::try_from(expires_ms)?;
    if expires_ms == NO_EXPIRY_MS {
        ensure!(
            prior.expires_at_ms == NO_EXPIRY_MS && issued_ms >= prior.issued_at_ms && issued <= now,
            "invalid admission authorization window"
        );
        let rows = sqlx::query(
            "UPDATE accelerator_leases SET observed_ms=max(observed_ms,?)
             WHERE generation=? AND owner=? AND issued_ms=? AND expires_ms=0
               AND state='active'",
        )
        .bind(issued)
        .bind(i64::try_from(prior.generation)?)
        .bind(serde_json::to_string(&prior.owner)?)
        .bind(i64::try_from(prior.issued_at_ms)?)
        .execute(db)
        .await?
        .rows_affected();
        ensure!(rows == 1, "admission lost the accelerator renewal race");
        return Ok(0);
    }
    ensure!(
        issued_ms > prior.issued_at_ms
            && issued <= now
            && now < expires
            && expires_ms - issued_ms <= MAX_LEASE_MS,
        "invalid admission authorization window"
    );
    let rows = sqlx::query(
        "UPDATE accelerator_leases SET issued_ms=?, expires_ms=?, observed_ms=max(observed_ms,?)
         WHERE generation=? AND owner=? AND issued_ms=? AND expires_ms=?
           AND state='active' AND (expires_ms=0 OR expires_ms>?)",
    )
    .bind(issued)
    .bind(expires)
    .bind(issued)
    .bind(i64::try_from(prior.generation)?)
    .bind(serde_json::to_string(&prior.owner)?)
    .bind(i64::try_from(prior.issued_at_ms)?)
    .bind(i64::try_from(prior.expires_at_ms)?)
    .bind(now)
    .execute(db)
    .await?
    .rows_affected();
    ensure!(rows == 1, "admission lost the accelerator renewal race");
    Ok(expires)
}

/// A retired admission cannot leave its own GPU assignment active. Fencing
/// preserves exclusive ownership until the Launcher confirms cleanup.
pub async fn fence_admission_slot(
    db: &mut SqliteConnection,
    pool: Uuid,
    context: &AdmissionContext,
    now: i64,
) -> Result<()> {
    sqlx::query(
        "UPDATE accelerator_leases SET state='fenced', observed_ms=max(observed_ms,?)
         WHERE pool_id=? AND slot=0 AND instance_id=? AND generation=? AND state='active'
           AND json_extract(owner,'$.service_id')=?
           AND json_extract(owner,'$.revision')=?",
    )
    .bind(now)
    .bind(pool.to_string())
    .bind(context.instance_id.to_string())
    .bind(i64::try_from(context.lease_generation)?)
    .bind(context.service_id.to_string())
    .bind(i64::try_from(context.deployment_revision)?)
    .execute(db)
    .await?;
    Ok(())
}

pub struct Placement {
    pub owner: String,
    pub issued_ms: i64,
    pub expires_ms: i64,
    pub document: String,
}

pub struct LocalMetadata {
    pub operator: Vec<u8>,
    pub approval: Vec<u8>,
    pub manifest: String,
    pub signature: Vec<u8>,
    pub manifest_lock: Option<String>,
}

/// Read the configured Service document without modifying the ASP store.
pub async fn service_document(pool: &SqlitePool, service: Uuid) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT document FROM services WHERE id=?")
        .bind(service.to_string())
        .fetch_optional(pool)
        .await
}

/// Read an active, latest-generation placement and its Service in one query.
pub async fn placement(
    pool: &SqlitePool,
    service: Uuid,
    generation: i64,
    instance: &str,
    now_ms: i64,
) -> sqlx::Result<Option<Placement>> {
    let row: Option<(String, i64, i64, String)> = sqlx::query_as(
        "SELECT l.owner,l.issued_ms,l.expires_ms,s.document
         FROM accelerator_leases l JOIN services s ON s.id=?
         WHERE l.generation=? AND l.instance_id=? AND l.state='active'
           AND l.issued_ms<=? AND (l.expires_ms=0 OR l.expires_ms>?)
           AND NOT EXISTS(SELECT 1 FROM accelerator_leases newer
               WHERE newer.pool_id=l.pool_id AND newer.slot=l.slot
                 AND newer.generation>l.generation)",
    )
    .bind(service.to_string())
    .bind(generation)
    .bind(instance)
    .bind(now_ms)
    .bind(now_ms)
    .fetch_optional(pool)
    .await?;
    Ok(
        row.map(|(owner, issued_ms, expires_ms, document)| Placement {
            owner,
            issued_ms,
            expires_ms,
            document,
        }),
    )
}

/// Read bounded local-release metadata, leaving signature checks to the caller.
pub async fn local_metadata(
    pool: &SqlitePool,
    service: Uuid,
) -> sqlx::Result<Option<LocalMetadata>> {
    type MetadataRow = (Vec<u8>, Vec<u8>, String, Vec<u8>, Option<String>);
    let row: Option<MetadataRow> = sqlx::query_as(
        "SELECT r.operator, r.approval, m.manifest, m.signature, m.manifest_lock
         FROM local_releases r
         JOIN local_release_metadata m ON m.service_id=r.service_id
         WHERE r.service_id=? AND length(r.operator)=32
           AND length(r.approval) BETWEEN 1 AND 65536
           AND length(CAST(m.manifest AS BLOB)) BETWEEN 1 AND 1048576
           AND length(m.signature)=64
           AND (m.manifest_lock IS NULL OR length(CAST(m.manifest_lock AS BLOB))<=1048576)",
    )
    .bind(service.to_string())
    .fetch_optional(pool)
    .await?;
    Ok(row.map(
        |(operator, approval, manifest, signature, manifest_lock)| LocalMetadata {
            operator,
            approval,
            manifest,
            signature,
            manifest_lock,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    async fn fixture() -> anyhow::Result<(tempfile::TempDir, SqlitePool, SqlitePool, Uuid)> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("asp.db");
        let writer = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&path)
                    .create_if_missing(true),
            )
            .await?;
        sqlx::raw_sql(
            "CREATE TABLE services (id TEXT PRIMARY KEY, document TEXT NOT NULL);
             CREATE TABLE accelerator_leases (generation INTEGER PRIMARY KEY, pool_id TEXT,
                 slot INTEGER, instance_id TEXT, owner TEXT, issued_ms INTEGER,
                 expires_ms INTEGER, state TEXT);
             CREATE TABLE local_releases (service_id TEXT PRIMARY KEY, operator BLOB, approval BLOB);
             CREATE TABLE local_release_metadata (service_id TEXT PRIMARY KEY, manifest TEXT,
                 signature BLOB, manifest_lock TEXT);",
        )
        .execute(&writer)
        .await?;
        let service = Uuid::from_u128(1);
        sqlx::query("INSERT INTO services VALUES (?,?)")
            .bind(service.to_string())
            .bind("service-document")
            .execute(&writer)
            .await?;
        sqlx::query(
            "INSERT INTO accelerator_leases VALUES (7,'pool',0,'instance','owner',50,200,'active')",
        )
        .execute(&writer)
        .await?;
        let reader = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().filename(path).read_only(true))
            .await?;
        Ok((dir, writer, reader, service))
    }

    #[tokio::test]
    async fn placement_is_read_only_fresh_and_bound_to_the_latest_generation() -> anyhow::Result<()>
    {
        let (_dir, writer, reader, service) = fixture().await?;
        assert_eq!(
            service_document(&reader, service).await?.as_deref(),
            Some("service-document")
        );
        assert!(
            service_document(&reader, Uuid::from_u128(2))
                .await?
                .is_none()
        );

        let initial = placement(&reader, service, 7, "instance", 50)
            .await?
            .unwrap();
        assert_eq!(
            (&*initial.owner, initial.issued_ms, initial.expires_ms),
            ("owner", 50, 200)
        );
        assert_eq!(initial.document, "service-document");
        for (service_id, generation, instance, now) in [
            (Uuid::from_u128(2), 7, "instance", 100),
            (service, 6, "instance", 100),
            (service, 7, "other", 100),
            (service, 7, "instance", 49),
            (service, 7, "instance", 200),
        ] {
            assert!(
                placement(&reader, service_id, generation, instance, now)
                    .await?
                    .is_none()
            );
        }
        assert!(
            sqlx::query("UPDATE accelerator_leases SET state='fenced'")
                .execute(&reader)
                .await
                .is_err()
        );
        sqlx::query("UPDATE accelerator_leases SET state='fenced' WHERE generation=7")
            .execute(&writer)
            .await?;
        assert!(
            placement(&reader, service, 7, "instance", 100)
                .await?
                .is_none()
        );
        sqlx::query("UPDATE accelerator_leases SET state='active' WHERE generation=7")
            .execute(&writer)
            .await?;
        sqlx::query(
            "INSERT INTO accelerator_leases VALUES (8,'pool',0,'replacement','owner',80,200,'released')",
        )
        .execute(&writer)
        .await?;
        assert!(
            placement(&reader, service, 7, "instance", 100)
                .await?
                .is_none()
        );
        sqlx::query(
            "INSERT INTO accelerator_leases VALUES (9,'pool',0,'startup-once','owner',100,0,'active')",
        )
        .execute(&writer)
        .await?;
        let endless = placement(&reader, service, 9, "startup-once", 9_999_999_999)
            .await?
            .unwrap();
        assert_eq!(endless.expires_ms, 0);
        assert!(
            placement(&reader, service, 9, "startup-once", 99)
                .await?
                .is_none()
        );
        Ok(())
    }

    #[tokio::test]
    async fn release_metadata_preserves_bounds_and_observes_replacement() -> anyhow::Result<()> {
        let (_dir, writer, reader, service) = fixture().await?;
        assert!(local_metadata(&reader, service).await?.is_none());
        sqlx::query("INSERT INTO local_releases VALUES (?,zeroblob(32),X'01')")
            .bind(service.to_string())
            .execute(&writer)
            .await?;
        sqlx::query("INSERT INTO local_release_metadata VALUES (?,'manifest',zeroblob(64),NULL)")
            .bind(service.to_string())
            .execute(&writer)
            .await?;
        let initial = local_metadata(&reader, service).await?.unwrap();
        assert_eq!(initial.operator.len(), 32);
        assert_eq!(initial.approval, [1]);
        assert_eq!(initial.manifest, "manifest");
        assert_eq!(initial.signature.len(), 64);
        assert!(initial.manifest_lock.is_none());
        assert!(local_metadata(&reader, Uuid::from_u128(2)).await?.is_none());

        for (invalid, restore) in [
            (
                "UPDATE local_releases SET operator=zeroblob(31)",
                "UPDATE local_releases SET operator=zeroblob(32)",
            ),
            (
                "UPDATE local_releases SET approval=zeroblob(65537)",
                "UPDATE local_releases SET approval=X'01'",
            ),
            (
                "UPDATE local_release_metadata SET manifest=''",
                "UPDATE local_release_metadata SET manifest='manifest'",
            ),
            (
                "UPDATE local_release_metadata SET signature=zeroblob(63)",
                "UPDATE local_release_metadata SET signature=zeroblob(64)",
            ),
            (
                "UPDATE local_release_metadata SET manifest_lock=CAST(zeroblob(1048577) AS TEXT)",
                "UPDATE local_release_metadata SET manifest_lock=NULL",
            ),
        ] {
            sqlx::query(invalid).execute(&writer).await?;
            assert!(local_metadata(&reader, service).await?.is_none());
            sqlx::query(restore).execute(&writer).await?;
        }
        sqlx::query("UPDATE local_release_metadata SET manifest='replacement'")
            .execute(&writer)
            .await?;
        assert_eq!(
            local_metadata(&reader, service).await?.unwrap().manifest,
            "replacement"
        );
        Ok(())
    }

    #[tokio::test]
    async fn renew_with_admission_preserves_no_expiry_and_forbids_widening_finite_lease()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("renew.db");
        let writer = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&db_path)
                    .create_if_missing(true),
            )
            .await?;
        sqlx::query(
            "CREATE TABLE accelerator_leases (
                generation INTEGER PRIMARY KEY, pool_id TEXT NOT NULL, slot INTEGER NOT NULL,
                instance_id TEXT NOT NULL, owner TEXT NOT NULL, issued_ms INTEGER NOT NULL,
                expires_ms INTEGER NOT NULL, observed_ms INTEGER NOT NULL, state TEXT NOT NULL
            );",
        )
        .execute(&writer)
        .await?;

        let owner = Owner {
            pool_id: Uuid::from_u128(1),
            slot: 0,
            service_id: Uuid::from_u128(2),
            operation_id: Uuid::from_u128(3),
            instance_id: Uuid::from_u128(4),
            revision: 1,
            release_digest: [0x11; 32],
        };
        let owner_json = serde_json::to_string(&owner)?;
        sqlx::query("INSERT INTO accelerator_leases VALUES (1, ?, 0, ?, ?, 100, 0, 100, 'active')")
            .bind(owner.pool_id.to_string())
            .bind(owner.instance_id.to_string())
            .bind(&owner_json)
            .execute(&writer)
            .await?;
        let endless = Lease {
            owner,
            generation: 1,
            issued_at_ms: 100,
            expires_at_ms: NO_EXPIRY_MS,
        };
        let mut conn = writer.acquire().await?;
        // Rejects issued_ms < prior.issued_at_ms and issued_ms > now.
        assert!(
            renew_with_admission(&mut conn, endless, 99, NO_EXPIRY_MS, 200)
                .await
                .is_err()
        );
        assert!(
            renew_with_admission(&mut conn, endless, 201, NO_EXPIRY_MS, 200)
                .await
                .is_err()
        );
        assert_eq!(
            renew_with_admission(&mut conn, endless, 150, NO_EXPIRY_MS, 200).await?,
            0
        );
        let (issued, expires, observed): (i64, i64, i64) = sqlx::query_as(
            "SELECT issued_ms, expires_ms, observed_ms FROM accelerator_leases WHERE generation=1",
        )
        .fetch_one(&mut *conn)
        .await?;
        assert_eq!((issued, expires, observed), (100, 0, 150));

        // Finite lease cannot be widened to NO_EXPIRY_MS.
        sqlx::query(
            "INSERT INTO accelerator_leases VALUES (2, ?, 0, ?, ?, 100, 500, 100, 'active')",
        )
        .bind(owner.pool_id.to_string())
        .bind(owner.instance_id.to_string())
        .bind(&owner_json)
        .execute(&mut *conn)
        .await?;
        let finite = Lease {
            owner,
            generation: 2,
            issued_at_ms: 100,
            expires_at_ms: 500,
        };
        assert!(
            renew_with_admission(&mut conn, finite, 150, NO_EXPIRY_MS, 200)
                .await
                .is_err()
        );
        Ok(())
    }
}
