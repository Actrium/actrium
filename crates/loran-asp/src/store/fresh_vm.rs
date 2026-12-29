//! Bind scheduling readiness to a verified boot. A heartbeat is not an approval.
use super::{
    Action, Connection, Phase, PlacementUnavailable, Poll, Service, Uuid, cancel_operation,
    direct_deployment, latest_service_operation, load_service, recent, save_service,
};
use anyhow::{Result, ensure};
use asp_protocol::{Backend, authorization::FreshBootBinding};
use rusqlite::{OptionalExtension, Transaction, params};

pub(super) fn ensure_schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS released_fresh_services(
        service_id TEXT PRIMARY KEY, pool_id TEXT NOT NULL REFERENCES pools(id),
        binding TEXT NOT NULL
    );",
    )?;
    // Upgrade existing pools without inheriting a stale ready observation.
    let tx = db.unchecked_transaction()?;
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('pools') WHERE name='fresh_asp')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        tx.execute_batch(
            "ALTER TABLE pools ADD COLUMN fresh_asp INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE pools ADD COLUMN ready_boot BLOB;
             UPDATE pools SET fresh_asp=1 WHERE id IN
                (SELECT pool_id FROM fresh_test_boots UNION SELECT pool_id FROM released_fresh_services);",
        )?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='fresh_vm_reports')",
            [], |r| r.get::<_, bool>(0),
        )? {
            tx.execute_batch(
                "UPDATE pools SET fresh_asp=1 WHERE id IN (SELECT pool_id FROM fresh_vm_reports);
                 DROP TABLE fresh_vm_reports;",
            )?;
        }
    }
    if tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('released_fresh_services') WHERE name='generation')",
        [], |r| r.get::<_, bool>(0),
    )? {
        tx.execute_batch("ALTER TABLE released_fresh_services DROP COLUMN generation;")?;
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn managed(db: &Connection, pool: Uuid) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pools WHERE id=?1 AND fresh_asp=1)",
        [pool.to_string()],
        |r| r.get(0),
    )?)
}

// The caller holds the placement transaction. Count reservations even
// before boot approval, but ignore expired inline reservations.
pub(super) fn occupant(
    db: &Connection,
    pool: Uuid,
    excluding: Option<Uuid>,
) -> Result<Option<Uuid>> {
    if let Some(binding) = direct_deployment::fresh_test_pool(db, pool)?
        && Some(binding.service_id) != excluding
    {
        return Ok(Some(binding.service_id));
    }
    let mut query =
        db.prepare("SELECT document FROM services WHERE json_extract(document, '$.pool_id')=?1")?;
    let rows = query.query_map([pool.to_string()], |row| row.get::<_, String>(0))?;
    for row in rows {
        let mut service: Service = serde_json::from_str(&row?)?;
        super::expire(&mut service);
        if Some(service.id) != excluding
            && service.pool_id == Some(pool)
            && service.state != "deleted"
        {
            return Ok(Some(service.id));
        }
    }
    Ok(None)
}

// Registration can precede the first Service placement. Check both
// directions while the database is still locked.
pub(super) fn admit_binding(tx: &Transaction<'_>, binding: &FreshBootBinding) -> Result<()> {
    let pool = binding.pool_id;
    ensure!(
        occupant(tx, pool, Some(binding.service_id))?.is_none(),
        "confidential VM already assigned to another Service"
    );
    let unavailable: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM released_fresh_services WHERE service_id=?1)
         OR EXISTS(SELECT 1 FROM fresh_test_boots WHERE json_extract(binding,'$.service_id')=?1 AND pool_id<>?2)
         OR EXISTS(SELECT 1 FROM services WHERE id=?1 AND (json_extract(document,'$.state') IN ('deleted','canceled')
          OR json_extract(document,'$.pool_id')<>?2))",
        params![binding.service_id.to_string(), pool.to_string()],
        |r| r.get(0),
    )?;
    ensure!(!unavailable, "released or unrelated Service");
    let last: Option<String> = tx
        .query_row(
            "SELECT binding FROM released_fresh_services WHERE pool_id=?1 ORDER BY rowid DESC LIMIT 1",
            [pool.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(raw) = last {
        let prior: FreshBootBinding = serde_json::from_str(&raw)?;
        ensure!(
            prior.agent_spki_sha256 == binding.agent_spki_sha256
                && prior.rootfs_sha256 == binding.rootfs_sha256,
            "different VM identity after Service release"
        );
        if prior.host_identity_sha256 != binding.host_identity_sha256 {
            tx.execute(
                "INSERT INTO retired_fresh_boots(boot_identity,pool_id,successor) VALUES(?1,?2,?3)",
                params![
                    prior.host_identity_sha256.as_slice(),
                    pool.to_string(),
                    binding.host_identity_sha256.as_slice()
                ],
            )?;
        }
    }
    Ok(())
}

/// Retire the Service assignment only on completed deletion, never on Stop.
/// Keep released lease history and the old Service identity to prevent replay.
pub(super) fn release(tx: &Transaction<'_>, service: Uuid) -> Result<()> {
    let raw: Option<String> = tx
        .query_row(
            "SELECT binding FROM fresh_test_boots WHERE json_extract(binding,'$.service_id')=?1",
            [service.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    let Some(raw) = raw else { return Ok(()) };
    let binding: FreshBootBinding = serde_json::from_str(&raw)?;
    let pool = binding.pool_id;
    let leased: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM accelerator_leases WHERE pool_id=?1 AND state!='released')",
        [pool.to_string()],
        |r| r.get(0),
    )?;
    ensure!(!leased, "GPU cleanup has not completed");
    let id = service.to_string();
    tx.execute(
        "INSERT INTO released_fresh_services(service_id,pool_id,binding) VALUES(?1,?2,?3)",
        params![id, pool.to_string(), raw],
    )?;
    tx.execute(
        "DELETE FROM direct_deployment_metadata WHERE service_id=?1",
        [&id],
    )?;
    tx.execute(
        "DELETE FROM direct_deployment_approvals WHERE service_id=?1 AND pool_id=?2",
        params![id, pool.to_string()],
    )?;
    tx.execute(
        "DELETE FROM fresh_test_boots WHERE pool_id=?1 AND binding=?2",
        params![pool.to_string(), raw],
    )?;
    withdraw(tx, pool)
}

// A release is specific to the old assignment, even if a replacement
// has already been approved while the Agent was offline.
pub(super) fn released(
    db: &Connection,
    query: &asp_protocol::authorization::FreshBootQuery,
    service: Uuid,
) -> Result<bool> {
    let raw: Option<String> = db
        .query_row(
            "SELECT binding FROM released_fresh_services WHERE pool_id=?1 AND service_id=?2",
            params![query.pool_id.to_string(), service.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(raw) = raw else { return Ok(false) };
    let binding: FreshBootBinding = serde_json::from_str(&raw)?;
    ensure!(
        binding.pool_id == query.pool_id
            && binding.service_id == service
            && binding.agent_spki_sha256 == query.agent_spki_sha256
            && binding.rootfs_sha256 == query.rootfs_sha256,
        "unrelated released placement"
    );
    Ok(true)
}

pub(super) fn withdraw(db: &Connection, pool: Uuid) -> Result<()> {
    db.execute(
        "UPDATE pools SET ready_boot=NULL WHERE id=?1",
        [pool.to_string()],
    )?;
    Ok(())
}

/// A busy heartbeat can still describe a live Broker. Only the mTLS peer
/// for the appraised Service and boot can publish that observation.
pub(super) fn observed_boot(
    tx: &Transaction<'_>,
    pool: Uuid,
    spki: Option<[u8; 32]>,
    request: &Poll,
) -> Result<Option<[u8; 32]>> {
    if !request.fresh_asp_deployment_v1 {
        return Ok(None);
    }
    ensure!(
        request.capacity.backend == Backend::Vm,
        "direct enrollment requires a VM"
    );
    let Some(observed) = request.ready_boot else {
        return Ok(None);
    };
    Ok(direct_deployment::fresh_test_pool(tx, pool)?
        .filter(|b| {
            b.service_id == observed.service_id
                && b.host_identity_sha256 == observed.host_identity_sha256
                && Some(b.agent_spki_sha256) == spki
        })
        .map(|b| b.host_identity_sha256))
}

pub(super) fn ready(db: &Connection, pool: Uuid, service: Option<Uuid>) -> Result<bool> {
    let seen: Option<u64> = db
        .query_row(
            "SELECT p.last_seen FROM pools p JOIN fresh_test_boots b ON b.pool_id=p.id
         JOIN pool_agent_keys k ON k.pool_id=p.id AND k.certificate_hash=p.certificate_hash
         WHERE p.id=?1 AND p.ready_boot=b.boot_identity
           AND (?2 IS NULL OR json_extract(b.binding,'$.service_id')=?2)",
            params![pool.to_string(), service.map(|id| id.to_string())],
            |r| r.get(0),
        )
        .optional()?;
    Ok(seen.is_some_and(recent))
}

pub(super) fn require_start(tx: &Transaction<'_>, pool: Uuid, svc: &Service) -> Result<()> {
    let enabled: bool = tx.query_row(
        "SELECT enabled FROM pools WHERE id=?1",
        [pool.to_string()],
        |r| r.get(0),
    )?;
    if !enabled || !ready(tx, pool, Some(svc.id))? {
        return Err(PlacementUnavailable(
            "Waiting for the approved VM boot and Service Broker".into(),
        )
        .into());
    }
    Ok(())
}

pub(super) fn cancel_stale_start(tx: &Transaction<'_>, prior: &FreshBootBinding) -> Result<()> {
    let pending: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM services WHERE id=?1 AND json_extract(document,'$.state')='pending')",
        [prior.service_id.to_string()], |r| r.get(0))?;
    if !pending {
        return Ok(());
    }
    let mut svc = load_service(tx, prior.service_id)?;
    if svc.pool_id != Some(prior.pool_id) || svc.state != "pending" {
        return Ok(());
    }
    let op = latest_service_operation(tx, svc.id)?;
    if op.from_stopped
        && matches!(op.action, Action::Start | Action::Restart)
        && !op.claimed
        && !op.needs_realm
        && !op.cancel_deployment
        && op.revision == svc.revision
        && matches!(
            op.phase,
            Phase::Queued | Phase::WaitingForAgent | Phase::WaitingForInvite
        )
    {
        cancel_operation(tx, op, "Unclaimed start superseded by a new boot")?;
        svc.state = "stopped".into();
        save_service(tx, &svc)?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn report_ready(store: &super::Store, binding: &FreshBootBinding) -> Result<()> {
    let capacity = store
        .pools()?
        .into_iter()
        .find(|p| p.id == binding.pool_id)
        .unwrap()
        .capacity;
    store.record_poll(
        binding.pool_id,
        "certificate",
        Some(binding.agent_spki_sha256),
        &Poll {
            capacity,
            reports: vec![],
            observations: vec![],
            busy: false,
            managed_service_invite_v1: true,
            fresh_asp_deployment_v1: true,
            ready_boot: Some(asp_protocol::ReadyBoot {
                service_id: binding.service_id,
                host_identity_sha256: binding.host_identity_sha256,
            }),
        },
    )
}

#[test]
fn migrating_pool_observations_keeps_ownership_but_never_restores_readiness() -> Result<()> {
    let db = Connection::open_in_memory()?;
    let id = Uuid::new_v4();
    db.execute_batch(
        "CREATE TABLE pools(id TEXT PRIMARY KEY);
         CREATE TABLE fresh_vm_reports(pool_id TEXT, ready_binding TEXT);
         CREATE TABLE fresh_test_boots(pool_id TEXT);
         CREATE TABLE released_fresh_services(service_id TEXT, pool_id TEXT, binding TEXT, generation INTEGER);
         INSERT INTO released_fresh_services VALUES('old','prior','history',7);",
    )?;
    db.execute("INSERT INTO pools VALUES(?1)", [id.to_string()])?;
    db.execute(
        "INSERT INTO fresh_vm_reports VALUES(?1,'stale')",
        [id.to_string()],
    )?;
    ensure_schema(&db)?;
    ensure_schema(&db)?;
    assert!(managed(&db, id)?);
    assert!(
        db.query_row("SELECT ready_boot IS NULL FROM pools", [], |r| r
            .get::<_, bool>(0))?
    );
    assert_eq!(
        db.query_row("SELECT binding FROM released_fresh_services", [], |r| {
            r.get::<_, String>(0)
        })?,
        "history"
    );
    Ok(())
}
