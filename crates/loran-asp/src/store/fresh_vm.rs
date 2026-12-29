//! Bind scheduling readiness to a verified boot. A heartbeat is not an approval.
use super::{
    Action, Connection, Phase, PlacementUnavailable, Poll, Service, Uuid, cancel_operation,
    direct_deployment, latest_service_operation, load_service, recent, save_service,
};
use anyhow::{Result, ensure};
use asp_protocol::{Backend, authorization::FreshBootBinding};
use rusqlite::{Transaction, params};

pub(super) fn ensure_schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS fresh_vm_reports(
        pool_id TEXT PRIMARY KEY REFERENCES pools(id),
        certificate_hash TEXT NOT NULL,
        ready_binding TEXT
    );",
    )?;
    Ok(())
}

pub(super) fn managed(db: &Connection, pool: Uuid) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM fresh_vm_reports WHERE pool_id=?1)
          OR EXISTS(SELECT 1 FROM fresh_test_boots WHERE pool_id=?1)",
        [pool.to_string()],
        |r| r.get(0),
    )?)
}

pub(super) fn withdraw(db: &Connection, pool: Uuid) -> Result<()> {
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
