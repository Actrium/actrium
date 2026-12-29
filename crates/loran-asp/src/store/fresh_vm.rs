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
        "CREATE TABLE IF NOT EXISTS fresh_vm_reports(
        pool_id TEXT PRIMARY KEY REFERENCES pools(id),
        certificate_hash TEXT NOT NULL,
        ready_binding TEXT
    );
    CREATE TABLE IF NOT EXISTS fresh_vm_cache(
        pool_id TEXT PRIMARY KEY REFERENCES pools(id), archive TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS released_fresh_services(
        service_id TEXT PRIMARY KEY, pool_id TEXT NOT NULL REFERENCES pools(id),
        binding TEXT NOT NULL, generation INTEGER NOT NULL
    );",
    )?;
    Ok(())
}

pub(super) fn managed(db: &Connection, pool: Uuid) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM fresh_vm_reports WHERE pool_id=?1)
          OR EXISTS(SELECT 1 FROM fresh_test_boots WHERE pool_id=?1)
          OR EXISTS(SELECT 1 FROM released_fresh_services WHERE pool_id=?1)",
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

pub(super) fn require_slot(tx: &Transaction<'_>, pool: Uuid, service: Uuid) -> Result<()> {
    if managed(tx, pool)? && occupant(tx, pool, Some(service))?.is_some() {
        return Err(PlacementUnavailable(
            "Confidential VM already assigned to another Service".into(),
        )
        .into());
    }
    Ok(())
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
        "INSERT INTO released_fresh_services(service_id,pool_id,binding,generation)
          VALUES(?1,?2,?3,coalesce((SELECT generation FROM direct_deployment_approvals WHERE service_id=?1),0))",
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

impl super::Store {
    pub(crate) fn service_released(
        &self,
        pool: Uuid,
        service: Uuid,
        certificate: &str,
        spki: [u8; 32],
    ) -> Result<bool> {
        self.read_tx(|tx| {
            direct_deployment::check_agent(tx, pool, certificate, spki)?;
            let raw: Option<String> = tx
                .query_row(
                    "SELECT binding FROM released_fresh_services WHERE pool_id=?1 AND service_id=?2",
                    params![pool.to_string(), service.to_string()],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(raw) = raw else { return Ok(false) };
            let binding: FreshBootBinding = serde_json::from_str(&raw)?;
            Ok(binding.pool_id == pool
                && binding.service_id == service
                && binding.agent_spki_sha256 == spki)
        })
    }
}

pub(super) fn withdraw(db: &Connection, pool: Uuid) -> Result<()> {
    db.execute(
        "DELETE FROM fresh_vm_cache WHERE pool_id=?1",
        [pool.to_string()],
    )?;
    db.execute(
        "UPDATE fresh_vm_reports SET ready_binding=NULL WHERE pool_id=?1",
        [pool.to_string()],
    )?;
    Ok(())
}

pub(super) fn observe(
    tx: &Transaction<'_>,
    pool: Uuid,
    certificate: &str,
    spki: Option<[u8; 32]>,
    request: &Poll,
) -> Result<()> {
    if !request.fresh_asp_deployment_v1 {
        return withdraw(tx, pool);
    }
    ensure!(
        request.capacity.backend == Backend::Vm,
        "direct enrollment requires a VM"
    );
    match &request.cached_archive {
        Some(cache) => {
            tx.execute(
                "INSERT INTO fresh_vm_cache(pool_id,archive) VALUES(?1,?2)
                ON CONFLICT(pool_id) DO UPDATE SET archive=excluded.archive",
                params![pool.to_string(), serde_json::to_string(cache)?],
            )?;
        }
        None => {
            tx.execute(
                "DELETE FROM fresh_vm_cache WHERE pool_id=?1",
                [pool.to_string()],
            )?;
        }
    }
    let binding = if let Some(observed) = request.ready_boot {
        direct_deployment::fresh_test_pool(tx, pool)?.filter(|b| {
            b.service_id == observed.service_id
                && b.host_identity_sha256 == observed.host_identity_sha256
                && Some(b.agent_spki_sha256) == spki
        })
    } else {
        None
    };
    tx.execute("INSERT INTO fresh_vm_reports(pool_id,certificate_hash,ready_binding) VALUES(?1,?2,?3)
        ON CONFLICT(pool_id) DO UPDATE SET certificate_hash=excluded.certificate_hash,ready_binding=excluded.ready_binding",
        params![pool.to_string(), certificate, binding.as_ref().map(serde_json::to_string).transpose()?])?;
    Ok(())
}

pub(super) fn ready(db: &Connection, pool: Uuid, service: Option<Uuid>) -> Result<bool> {
    let (matched,last_seen):(bool,u64)=db.query_row(
        "SELECT EXISTS(SELECT 1 FROM fresh_vm_reports r JOIN fresh_test_boots b ON b.pool_id=r.pool_id
            WHERE r.pool_id=p.id AND r.certificate_hash=p.certificate_hash AND r.ready_binding=b.binding
            AND (?2 IS NULL OR json_extract(b.binding,'$.service_id')=?2)), p.last_seen
         FROM pools p WHERE p.id=?1",
        params![pool.to_string(),service.map(|id|id.to_string())],|r|Ok((r.get(0)?,r.get(1)?)))?;
    Ok(matched && recent(last_seen))
}

/// Only the approved archive for this exact Service can already occupy
/// space on the VM. Its bytes are never offered to unrelated placements.
pub(super) fn require_resources(
    tx: &Transaction<'_>,
    pool: Uuid,
    service: &Service,
    signed_size: Option<u64>,
) -> Result<()> {
    let (raw, last_seen): (String, u64) = tx.query_row(
        "SELECT capacity,last_seen FROM pools WHERE id=?1",
        [pool.to_string()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let capacity: asp_protocol::Capacity = serde_json::from_str(&raw)?;
    let needs = service.resources();
    if !recent(last_seen) || !capacity.profiles.contains(&service.package.profile) {
        return Err(
            PlacementUnavailable("Missing current VM capacity or workload profile".into()).into(),
        );
    }
    let cached: Option<String> = tx
        .query_row(
            "SELECT c.archive FROM fresh_vm_cache c JOIN fresh_vm_reports r ON r.pool_id=c.pool_id
         JOIN pools p ON p.id=c.pool_id WHERE p.id=?1 AND p.certificate_hash=r.certificate_hash",
            [pool.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    let free = capacity.storage_bytes;
    let storage = match cached {
        Some(raw) => {
            let hint: asp_protocol::CachedArchive = serde_json::from_str(&raw)?;
            if Some(hint.bytes) == signed_size {
                hint.usable_storage(service.id, &service.package.service.sha256, free)
            } else {
                free
            }
        }
        None => free,
    };
    for (resource, requested, available) in [
        ("CPU", needs.cpu_millis, capacity.cpu_millis),
        ("memory", needs.memory_bytes, capacity.memory_bytes),
        ("storage", needs.storage_bytes, storage),
    ] {
        if requested == 0 || requested > available {
            return Err(PlacementUnavailable(format!(
                "insufficient reported {resource} for deployment (requested {requested}, available {available})"
            ))
            .into());
        }
    }
    Ok(())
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
    require_resources(tx, pool, svc, direct_deployment::approved_size(tx, svc)?)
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
            cached_archive: None,
            ready_boot: Some(asp_protocol::ReadyBoot {
                service_id: binding.service_id,
                host_identity_sha256: binding.host_identity_sha256,
            }),
        },
    )
}
