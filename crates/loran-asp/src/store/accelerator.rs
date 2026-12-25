//! Authoritative GPU assignments, independent of the Service placement reservation.
//! The caller authenticates the agent and supplies server time in Unix milliseconds.
//! All mutations and admission reads take the same immediate ASP transaction.

use super::{
    Action, Capacity, Phase, PlacementUnavailable, Store, load_operation, load_service_at,
};
use crate::protocol::{
    Backend,
    accelerator::{
        AgentSlotRequest, AgentSlotResponse, Lease, MAX_LEASE_MS, NO_EXPIRY_MS, Observation, Owner,
        is_expired,
    },
};
use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, Transaction, params};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Active,
    Fenced,
    Quarantined,
    Released,
}

struct Record {
    lease: Lease,
    state: State,
    observed_ms: u64,
    initial_ttl_ms: u64,
}

enum Lookup {
    Status,
    Acquire(Owner),
    Token(Lease),
    Generation(Lease),
}

fn deadline(at_ms: u64, ttl_ms: u64) -> Result<u64> {
    ensure!(at_ms > 0, "invalid accelerator lease period");
    if ttl_ms == NO_EXPIRY_MS {
        ensure!(
            i64::try_from(at_ms).is_ok(),
            "accelerator lease deadline overflow"
        );
        return Ok(NO_EXPIRY_MS);
    }
    ensure!(
        (1..=MAX_LEASE_MS).contains(&ttl_ms),
        "invalid accelerator lease period"
    );
    at_ms
        .checked_add(ttl_ms)
        .filter(|end| i64::try_from(*end).is_ok())
        .context("accelerator lease deadline overflow")
}

/// A claimed Start can acquire during cold start. A successful Start keeps its
/// assignment while the Service is running, after ASP clears the task payload.
fn assigned(tx: &Transaction<'_>, owner: &Owner, at_ms: u64) -> Result<bool> {
    let service = load_service_at(tx, owner.service_id, at_ms / 1000)?;
    let operation = load_operation(tx, owner.operation_id)?;
    if service.deployment.is_none() {
        return Ok(false);
    }
    let (enabled, capacity): (bool, String) = tx.query_row(
        "SELECT enabled, capacity FROM pools WHERE id=?1",
        [owner.pool_id.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let capacity: Capacity = serde_json::from_str(&capacity)?;
    Ok(assigned_documents(
        &service, &operation, enabled, &capacity, owner,
    ))
}

pub(super) fn assigned_documents(
    service: &super::Service,
    operation: &super::Operation,
    enabled: bool,
    capacity: &Capacity,
    owner: &Owner,
) -> bool {
    let Some(deployment) = &service.deployment else {
        return false;
    };
    enabled
        && capacity.backend == Backend::Vm
        && capacity.profiles.contains(&service.package.profile)
        && service.id == owner.service_id
        && service.pool_id == Some(owner.pool_id)
        && service.revision == owner.revision
        && service.package.profile == "actr.container/1"
        && deployment.package.profile == service.package.profile
        && service.package.service.sha256 == hex::encode(owner.release_digest)
        && deployment.package.service.sha256 == service.package.service.sha256
        && operation.id == owner.operation_id
        && operation.service_id == service.id
        && operation.revision == service.revision
        && operation.claimed
        && !operation.needs_realm
        && !operation.cancel_deployment
        && matches!(operation.action, Action::Start | Action::Restart)
        && matches!(
            (operation.phase, service.state.as_str()),
            (Phase::Running, "pending") | (Phase::Succeeded, "running")
        )
}

pub(super) fn ensure_schema(db: &rusqlite::Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS accelerator_leases (
            generation INTEGER PRIMARY KEY AUTOINCREMENT,
            pool_id TEXT NOT NULL REFERENCES pools(id),
            slot INTEGER NOT NULL CHECK(slot=0),
            operation_id TEXT NOT NULL UNIQUE REFERENCES operations(id),
            instance_id TEXT NOT NULL UNIQUE,
            owner TEXT NOT NULL,
            initial_ttl_ms INTEGER NOT NULL,
            issued_ms INTEGER NOT NULL,
            expires_ms INTEGER NOT NULL,
            observed_ms INTEGER NOT NULL,
            state TEXT NOT NULL CHECK(state IN ('active','fenced','quarantined','released'))
        );
        CREATE INDEX IF NOT EXISTS accelerator_history
          ON accelerator_leases(pool_id,slot,generation DESC);
        CREATE UNIQUE INDEX IF NOT EXISTS accelerator_exclusive
          ON accelerator_leases(pool_id,slot) WHERE state != 'released';
        CREATE UNIQUE INDEX IF NOT EXISTS accelerator_service
          ON accelerator_leases(json_extract(owner,'$.service_id')) WHERE state != 'released';
        CREATE TABLE IF NOT EXISTS accelerator_cleanup_fences (
            generation INTEGER PRIMARY KEY REFERENCES accelerator_leases(generation),
            scope BLOB NOT NULL CHECK(length(scope)=32),
            challenge BLOB NOT NULL CHECK(length(challenge)=32)
        );",
    )?;
    Ok(())
}

/// Keep retired rows so an old operation or instance can never allocate again.
/// The database-wide sequence is monotonic across pools, releases and restarts.
fn latest(
    tx: &Transaction<'_>,
    pool: Uuid,
    slot: u32,
    at_ms: u64,
    lookup: Lookup,
) -> Result<Option<Record>> {
    ensure!(
        !pool.is_nil() && slot == 0 && at_ms != 0,
        "invalid accelerator lookup"
    );
    ensure_schema(tx)?;
    let row = tx
        .query_row(
            "SELECT owner,generation,issued_ms,expires_ms,state,observed_ms,initial_ttl_ms
             FROM accelerator_leases WHERE pool_id=?1 AND slot=?2 ORDER BY generation DESC LIMIT 1",
            params![pool.to_string(), slot],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get::<_, String>(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            },
        )
        .optional()?;
    let Some((raw, generation, issued_at_ms, expires_at_ms, state, observed_ms, initial_ttl_ms)) =
        row
    else {
        return Ok(None);
    };
    let lease = Lease {
        owner: serde_json::from_str(&raw)?,
        generation,
        issued_at_ms,
        expires_at_ms,
    };
    lease.validate()?;
    ensure!(
        lease.owner.pool_id == pool && lease.owner.slot == slot && observed_ms >= issued_at_ms,
        "inconsistent accelerator record"
    );
    // Delayed calls about a retired token must never advance or roll back the
    // clock of a newer token. Compare the full lease before changing any state.
    if matches!(lookup, Lookup::Token(token) if token != lease)
        || matches!(lookup, Lookup::Generation(token) if token.owner != lease.owner || token.generation != lease.generation)
    {
        return Ok(None);
    }
    let mut state = match state.as_str() {
        "active" => State::Active,
        "fenced" => State::Fenced,
        "quarantined" => State::Quarantined,
        "released" => State::Released,
        _ => anyhow::bail!("unknown accelerator state"),
    };
    // A denial caused by expiry or clock regression must survive the caller's
    // failed renewal. Commit the fence before converting a denial into an error.
    let competing = matches!(lookup, Lookup::Acquire(owner) if owner != lease.owner);
    if state == State::Active && !(competing && at_ms < observed_ms) {
        if at_ms < observed_ms
            || is_expired(expires_at_ms, at_ms)
            || !assigned(tx, &lease.owner, at_ms)?
        {
            state = State::Fenced;
            transition(tx, generation, State::Fenced, at_ms)?;
        } else if at_ms > observed_ms {
            tx.execute(
                "UPDATE accelerator_leases SET observed_ms=?2 WHERE generation=?1",
                params![generation, at_ms],
            )?;
        }
    }
    Ok(Some(Record {
        lease,
        state,
        observed_ms,
        initial_ttl_ms,
    }))
}

fn matching(tx: &Transaction<'_>, lease: Lease, at_ms: u64) -> Result<Option<Record>> {
    latest(
        tx,
        lease.owner.pool_id,
        lease.owner.slot,
        at_ms,
        Lookup::Token(lease),
    )
}

fn transition(tx: &Transaction<'_>, generation: u64, state: State, at_ms: u64) -> Result<()> {
    let target = match state {
        State::Active => anyhow::bail!("fenced slots cannot be reactivated"),
        State::Fenced => "fenced",
        State::Quarantined => "quarantined",
        State::Released => "released",
    };
    ensure!(
        tx.execute(
            "UPDATE accelerator_leases SET state=?2,observed_ms=max(observed_ms,?3)
             WHERE generation=?1",
            params![generation, target, at_ms]
        )? == 1,
        "missing accelerator generation"
    );
    Ok(())
}

/// Retry only the exact original request. Reacquisition after cleanup needs a
/// new ASP operation and a fresh runtime instance, even for the same release.
pub fn acquire(store: &Store, owner: Owner, at_ms: u64, ttl_ms: u64) -> Result<Lease> {
    store
        .placement_tx(|tx| acquire_tx(tx, owner, at_ms, ttl_ms))?
        .ok_or_else(|| {
            PlacementUnavailable("accelerator slot unavailable or stale assignment".into()).into()
        })
}

fn acquire_tx(
    tx: &Transaction<'_>,
    owner: Owner,
    at_ms: u64,
    ttl_ms: u64,
) -> Result<Option<Lease>> {
    owner.validate()?;
    let expires_at_ms = deadline(at_ms, ttl_ms)?;
    if let Some(prior) = latest(tx, owner.pool_id, owner.slot, at_ms, Lookup::Acquire(owner))? {
        if prior.state != State::Released {
            let retry = prior.state == State::Active
                && prior.lease.owner == owner
                && ttl_ms == prior.initial_ttl_ms;
            return Ok(retry.then_some(prior.lease));
        }
        if at_ms < prior.observed_ms {
            return Ok(None);
        }
    }
    ensure!(
        assigned(tx, &owner, at_ms)?,
        "no active ASP assignment for this accelerator"
    );
    let inserted = tx.execute(
        "INSERT INTO accelerator_leases
         (pool_id,slot,operation_id,instance_id,owner,initial_ttl_ms,
          issued_ms,expires_ms,observed_ms,state)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?7,'active') ON CONFLICT DO NOTHING",
        params![
            owner.pool_id.to_string(),
            owner.slot,
            owner.operation_id.to_string(),
            owner.instance_id.to_string(),
            serde_json::to_string(&owner)?,
            ttl_ms,
            at_ms,
            expires_at_ms,
        ],
    )?;
    if inserted == 0 {
        return Ok(None);
    }
    Ok(Some(Lease {
        owner,
        generation: tx.last_insert_rowid().try_into()?,
        issued_at_ms: at_ms,
        expires_at_ms,
    }))
}

/// The supplied lease is a compare-and-swap token including the old deadline.
#[cfg(test)]
pub fn renew(store: &Store, lease: Lease, at_ms: u64, ttl_ms: u64) -> Result<Lease> {
    lease.validate()?;
    let expires_at_ms = deadline(at_ms, ttl_ms)?;
    store
        .placement_tx(|tx| {
            let Some(prior) = matching(tx, lease, at_ms)? else {
                return Ok(None);
            };
            if prior.state != State::Active
                || at_ms <= lease.issued_at_ms
                || expires_at_ms <= lease.expires_at_ms
            {
                return Ok(None);
            }
            tx.execute(
                "UPDATE accelerator_leases SET issued_ms=?2,expires_ms=?3 WHERE generation=?1",
                params![lease.generation, at_ms, expires_at_ms],
            )?;
            Ok(Some(Lease {
                issued_at_ms: at_ms,
                expires_at_ms,
                ..lease
            }))
        })?
        .context("accelerator lease no longer renewable")
}

/// Only an exact match to an active token is eligible for authorization.
#[cfg(test)]
pub fn current(store: &Store, lease: Lease, at_ms: u64) -> Result<bool> {
    lease.validate()?;
    store.placement_tx(|tx| {
        Ok(matching(tx, lease, at_ms)?.is_some_and(|r| r.state == State::Active))
    })
}

/// Observe the current token after an admission may have advanced its
/// deadline. This cannot change the slot lifetime or move a caller to a
/// different generation.
pub fn current_generation(store: &Store, prior: Lease, at_ms: u64) -> Result<Lease> {
    store
        .placement_tx(|tx| current_generation_tx(tx, prior, at_ms))?
        .context("inactive accelerator generation")
}

fn current_generation_tx(tx: &Transaction<'_>, prior: Lease, at_ms: u64) -> Result<Option<Lease>> {
    prior.validate()?;
    Ok(latest(
        tx,
        prior.owner.pool_id,
        prior.owner.slot,
        at_ms,
        Lookup::Generation(prior),
    )?
    .filter(|row| {
        row.state == State::Active
            && (row.lease == prior || row.lease.issued_at_ms > prior.issued_at_ms)
    })
    .map(|row| row.lease))
}

pub fn status(store: &Store, pool: Uuid, slot: u32, at_ms: u64) -> Result<Option<(Lease, State)>> {
    store.placement_tx(|tx| {
        Ok(latest(tx, pool, slot, at_ms, Lookup::Status)?.map(|r| (r.lease, r.state)))
    })
}

#[derive(Clone, Copy)]
pub struct CleanupProof {
    pub scope: [u8; 32],
    pub challenge: [u8; 32],
}

impl CleanupProof {
    fn valid(self) -> bool {
        self.scope != [0; 32] && self.challenge != [0; 32]
    }
}

/// Fencing alone never returns the device to the pool.
pub fn revoke(store: &Store, lease: Lease, at_ms: u64, proof: CleanupProof) -> Result<()> {
    fence(store, lease, at_ms, proof, Lookup::Token(lease)).map(|_| ())
}

/// Recover the current token only for fencing the same owner and generation.
pub fn fence_generation(
    store: &Store,
    prior: Lease,
    at_ms: u64,
    proof: CleanupProof,
) -> Result<Lease> {
    fence(store, prior, at_ms, proof, Lookup::Generation(prior))
}

fn fence(
    store: &Store,
    lease: Lease,
    at_ms: u64,
    proof: CleanupProof,
    lookup: Lookup,
) -> Result<Lease> {
    store
        .placement_tx(|tx| fence_tx(tx, lease, at_ms, proof, lookup))?
        .context("stale accelerator fence")
}

fn fence_tx(
    tx: &Transaction<'_>,
    lease: Lease,
    at_ms: u64,
    proof: CleanupProof,
    lookup: Lookup,
) -> Result<Option<Lease>> {
    lease.validate()?;
    ensure!(proof.valid(), "invalid accelerator fence challenge");
    let row = latest(tx, lease.owner.pool_id, lease.owner.slot, at_ms, lookup)?;
    let Some(row) = row else { return Ok(None) };
    if row.state == State::Active {
        transition(tx, row.lease.generation, State::Fenced, at_ms)?;
    }
    // Preserve the signed deployment and device binding across a
    // restart, and require a separate challenge to finish cleanup.
    ensure!(
        tx.execute(
            "INSERT INTO accelerator_cleanup_fences(generation,scope,challenge) VALUES(?1,?2,?3)
             ON CONFLICT(generation) DO UPDATE SET challenge=excluded.challenge
             WHERE accelerator_cleanup_fences.scope=excluded.scope",
            params![
                row.lease.generation,
                proof.scope.as_slice(),
                proof.challenge.as_slice()
            ],
        )? == 1,
        "accelerator cleanup scope changed"
    );
    Ok(Some(row.lease))
}

pub enum Cleanup {
    Quarantine,
    Release(CleanupProof),
}

/// An authenticated release requires a separate persisted fence and complete
/// local cleanup. Ambiguous cleanup holds the assignment in quarantine.
pub fn cleanup(store: &Store, lease: Lease, at_ms: u64, cleanup: Cleanup) -> Result<()> {
    let matched = store.placement_tx(|tx| cleanup_tx(tx, lease, at_ms, cleanup))?;
    ensure!(
        matched,
        "accelerator cleanup requires the current fenced assignment"
    );
    Ok(())
}

fn cleanup_tx(tx: &Transaction<'_>, lease: Lease, at_ms: u64, cleanup: Cleanup) -> Result<bool> {
    lease.validate()?;
    let Some(row) = matching(tx, lease, at_ms)? else {
        return Ok(false);
    };
    let state = match cleanup {
        Cleanup::Quarantine if row.state == State::Released => return Ok(false),
        Cleanup::Quarantine => State::Quarantined,
        Cleanup::Release(proof) => {
            let fenced: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM accelerator_cleanup_fences
                 WHERE generation=?1 AND scope=?2 AND challenge!=?3)",
                params![
                    lease.generation,
                    proof.scope.as_slice(),
                    proof.challenge.as_slice()
                ],
                |row| row.get(0),
            )?;
            if !fenced || !proof.valid() || row.state == State::Active {
                return Ok(false);
            }
            // A lost reply can be fetched again only while this owner
            // and generation are still current.
            if row.state == State::Released {
                return Ok(true);
            }
            if at_ms < row.observed_ms
                || (row.state == State::Quarantined && at_ms == row.observed_ms)
            {
                return Ok(false);
            }
            State::Released
        }
    };
    transition(tx, lease.generation, state, at_ms)?;
    Ok(true)
}

impl Store {
    /// Allocate, observe, fence, quarantine, or release a pool's accelerator
    /// directly over the registered Agent's mTLS channel (no Verifier mutation).
    pub(crate) fn accelerator_for_agent(
        &self,
        pool: Uuid,
        certificate: &str,
        spki: [u8; 32],
        op: &str,
        request: AgentSlotRequest,
    ) -> Result<AgentSlotResponse> {
        request.owner.validate()?;
        ensure!(
            request.owner.pool_id == pool
                && request.device_digest != [0; 32]
                && request.deployment_digest != [0; 32]
                && request.challenge != [0; 32]
                && (op == "release") == request.cleanup.is_some()
                && request
                    .lease
                    .is_none_or(|lease| lease.owner == request.owner),
            "inconsistent accelerator request"
        );
        let revoked = matches!(op, "revoke" | "fence-generation" | "quarantine" | "release");
        let proof = CleanupProof {
            scope: actr_protocol::verifier::hash_bytes(
                &[
                    b"actrium/device-cleanup-scope/1".as_slice(),
                    &request.device_digest,
                    &request.deployment_digest,
                ]
                .concat(),
            ),
            challenge: request.challenge,
        };
        let (now, result) = self.placement_tx(|tx| -> Result<(u64, Option<Lease>)> {
            super::direct_deployment::check_agent(tx, pool, certificate, spki)?;
            let binding = super::direct_deployment::fresh_test_pool(tx, pool)?
                .context("accelerator endpoint requires a registered fresh test pool")?;
            ensure!(
                binding.agent_spki_sha256 == spki,
                "agent key does not match fresh test pool"
            );
            let approval = if !revoked {
                super::direct_deployment::current_approval(
                    tx,
                    request.owner.service_id,
                    request.owner.operation_id,
                    request.owner.revision,
                )?
                .0
            } else {
                super::direct_deployment::approval_for_cleanup(
                    tx,
                    request.owner.service_id,
                    request.owner.revision,
                )?
            };
            ensure!(
                approval.volume.pool_id == pool
                    && approval.volume.agent_spki_sha256 == spki
                    && approval.deployment.archive == request.owner.release_digest
                    && approval.deployment.digest().map_err(anyhow::Error::msg)?
                        == request.deployment_digest
                    && approval.deployment.device == request.device_digest,
                "accelerator request does not match direct deployment approval"
            );
            let now = actr_protocol::verifier::now_ms();
            let lease = match (op, request.lease) {
                ("acquire", None) => acquire_tx(tx, request.owner, now, NO_EXPIRY_MS)?,
                ("status", Some(lease)) => current_generation_tx(tx, lease, now)?,
                ("revoke", Some(lease)) => {
                    fence_tx(tx, lease, now, proof, Lookup::Token(lease))?.map(|_| lease)
                }
                ("fence-generation", Some(lease)) => {
                    fence_tx(tx, lease, now, proof, Lookup::Generation(lease))?
                }
                ("quarantine", Some(lease)) => {
                    cleanup_tx(tx, lease, now, Cleanup::Quarantine)?.then_some(lease)
                }
                ("release", Some(lease)) => {
                    let confirmed = request.cleanup.context("missing cleanup")?;
                    ensure!(
                        confirmed.cgroup_drained
                            && confirmed.nodes_removed
                            && confirmed.engine_idle,
                        "release requires complete cleanup"
                    );
                    cleanup_tx(tx, lease, now, Cleanup::Release(proof))?.then_some(lease)
                }
                _ => anyhow::bail!("invalid accelerator operation or token"),
            };
            Ok((now, lease))
        })?;
        let lease = result.ok_or_else(|| match op {
            "acquire" => anyhow::Error::from(PlacementUnavailable(
                "accelerator slot unavailable or stale assignment".into(),
            )),
            "status" => anyhow::anyhow!("inactive accelerator generation"),
            "revoke" | "fence-generation" => anyhow::anyhow!("stale accelerator fence"),
            "quarantine" | "release" => {
                anyhow::anyhow!("accelerator cleanup requires the current fenced assignment")
            }
            _ => anyhow::anyhow!("invalid accelerator operation or token"),
        })?;
        let observation = Observation {
            lease,
            observed_at_ms: now,
            device_digest: request.device_digest,
            deployment_digest: request.deployment_digest,
            challenge: request.challenge,
            revoked,
        };
        observation.verify_authenticated(
            &request.owner,
            request.device_digest,
            request.deployment_digest,
            request.challenge,
            actr_protocol::verifier::now_ms(),
        )?;
        Ok(AgentSlotResponse { observation })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Artifact, Deployment, Package, Report, Resources};
    use std::sync::{Arc, Barrier};

    const AT: u64 = 1_000;
    const TTL: u64 = 500;

    fn proof(challenge: u8) -> CleanupProof {
        CleanupProof {
            scope: [90; 32],
            challenge: [challenge; 32],
        }
    }

    fn fixture() -> Result<(tempfile::TempDir, Store, Owner)> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("asp.db"))?;
        let pool_id = Uuid::new_v4();
        let profile = "actr.container/1";
        let resources = Resources::for_profile(profile);
        let capacity = Capacity {
            backend: Backend::Vm,
            architecture: "x86_64".into(),
            cpu_millis: resources.cpu_millis,
            memory_bytes: resources.memory_bytes,
            storage_bytes: resources.storage_bytes,
            profiles: vec![profile.into()],
            storage_class: None,
            kubernetes: None,
        };
        store.tx(|tx| {
            tx.execute(
                "INSERT INTO pools VALUES (?1,'VM','certificate',1,?2,?3)",
                params![
                    pool_id.to_string(),
                    serde_json::to_string(&capacity)?,
                    super::super::now()
                ],
            )?;
            Ok(())
        })?;
        let artifact = Artifact {
            sha256: "ab".repeat(32),
            actor_type: "example.org/service@1.0.0".into(),
            public_key: "fixture".into(),
            key_id: "public".into(),
        };
        let package = Package {
            name: "public".into(),
            profile: profile.into(),
            front: Some(Artifact {
                actor_type: "example.org/front@1.0.0".into(),
                ..artifact.clone()
            }),
            service: artifact,
            publisher_id: None,
        };
        let service = store.prepare(
            package.clone(),
            "public".into(),
            pool_id,
            resources,
            "prepare",
            "public",
        )?;
        let _reservation = store.reserve(service.id, pool_id)?;
        let operation = store.placement_tx(|tx| {
            let mut service = super::super::load_service(tx, service.id)?;
            service.realm = Some(format!("init-{}@test.example", service.id.simple()));
            super::super::schedule_initialization(tx, &mut service, Uuid::new_v4(), false)
        })?;
        let deployment = Deployment {
            package,
            realm: store.service(service.id)?.realm.unwrap(),
            issuer: String::new(),
            signaling: String::new(),
            ice_urls: vec![],
            pool_package_file: None,
            service_href: String::new(),
            package_ref: None,
            dependencies: Default::default(),
            public_https: Default::default(),
            streaming_https: Default::default(),
            http_terminals: Default::default(),
            workload_config: Default::default(),
            generate_peer_acl: false,
            open_join: false,
            profile_sequence: 1,
            realm_profile: None,
            cpu_millis: resources.cpu_millis,
            memory_bytes: resources.memory_bytes,
            storage_bytes: resources.storage_bytes,
        };
        let owner = Owner {
            pool_id,
            slot: 0,
            service_id: service.id,
            operation_id: operation.id,
            instance_id: Uuid::new_v4(),
            revision: operation.revision,
            release_digest: [0xab; 32],
        };
        store.provisioned(operation, deployment, None)?;
        assert!(acquire(&store, owner, AT, TTL).is_err(), "unclaimed task");
        let task = store
            .poll(pool_id, "certificate", &capacity, &[], &[], false)?
            .unwrap();
        assert_eq!(task.operation_id, owner.operation_id);
        Ok((dir, store, owner))
    }

    fn finish(store: &Store, owner: Owner, phase: Phase) -> Result<()> {
        let report = Report {
            operation_id: owner.operation_id,
            service_id: owner.service_id,
            revision: owner.revision,
            phase,
            actr_id: (phase == Phase::Succeeded).then(|| {
                format!(
                    "a1.{}",
                    store.service(owner.service_id).unwrap().realm.unwrap()
                )
            }),
            detail: String::new(),
        };
        store.tx(|tx| super::super::apply_report(tx, owner.pool_id, &report))
    }

    fn restart(store: &Store, prior: Owner) -> Result<Owner> {
        let operation = store.action(prior.service_id, Action::Restart, "restart")?;
        let capacity = store.pools()?.remove(0).capacity;
        let task = store
            .poll(prior.pool_id, "certificate", &capacity, &[], &[], false)?
            .unwrap();
        assert_eq!(task.operation_id, operation.id);
        Ok(Owner {
            operation_id: operation.id,
            revision: operation.revision,
            instance_id: Uuid::new_v4(),
            ..prior
        })
    }

    #[test]
    fn enrollment_identity_and_release_are_checked_under_the_write_lock() -> Result<()> {
        let (_dir, store, a) = fixture()?;
        for wrong in [
            Owner {
                pool_id: Uuid::new_v4(),
                ..a
            },
            Owner { slot: 1, ..a },
            Owner {
                service_id: Uuid::new_v4(),
                ..a
            },
            Owner {
                operation_id: Uuid::new_v4(),
                ..a
            },
            Owner {
                instance_id: Uuid::nil(),
                ..a
            },
            Owner {
                revision: a.revision + 1,
                ..a
            },
            Owner {
                release_digest: [0x17; 32],
                ..a
            },
        ] {
            assert!(acquire(&store, wrong, AT, TTL).is_err());
        }
        for (at, ttl) in [
            (0, TTL),
            (AT, MAX_LEASE_MS + 1),
            (i64::MAX as u64, TTL),
            (u64::MAX, TTL),
            (u64::MAX, NO_EXPIRY_MS),
        ] {
            assert!(acquire(&store, a, at, ttl).is_err());
        }
        assert!(status(&store, a.pool_id, 0, AT)?.is_none());
        let lease = acquire(&store, a, AT, TTL)?;
        assert_eq!(acquire(&store, a, AT + 1, TTL)?, lease);
        assert!(acquire(&store, a, AT + 2, TTL + 1).is_err());
        let other = Owner {
            instance_id: Uuid::new_v4(),
            ..a
        };
        assert!(acquire(&store, other, AT + 3, TTL).is_err());
        for bad in [
            Lease {
                owner: other,
                ..lease
            },
            Lease {
                generation: lease.generation + 1,
                ..lease
            },
        ] {
            assert!(!current(&store, bad, AT + 4)?);
            assert!(renew(&store, bad, AT + 4, TTL).is_err());
            assert!(revoke(&store, bad, AT + 4, proof(1)).is_err());
            assert!(cleanup(&store, bad, AT + 4, Cleanup::Quarantine).is_err());
        }
        let renewed = renew(&store, lease, AT + 5, TTL)?;
        assert_eq!(renewed.generation, lease.generation);
        assert_eq!(renewed.expires_at_ms, AT + 5 + TTL);
        assert!(!current(&store, lease, AT + 6)?);
        assert!(renew(&store, lease, AT + 6, TTL).is_err());
        assert_eq!(acquire(&store, a, AT + 7, TTL)?, renewed);
        finish(&store, a, Phase::Succeeded)?;
        let live = renew(&store, renewed, AT + 8, TTL)?;
        assert!(current(&store, live, AT + 9)?);
        store.action(a.service_id, Action::Stop, "stop")?;
        assert!(renew(&store, live, AT + 10, TTL).is_err());
        assert_eq!(
            status(&store, a.pool_id, 0, AT + 11)?,
            Some((live, State::Fenced))
        );
        Ok(())
    }

    #[test]
    fn expiry_survives_a_denied_renewal_restart_and_clock_rollback() -> Result<()> {
        let (dir, store, a) = fixture()?;
        let lease = acquire(&store, a, AT, TTL)?;
        finish(&store, a, Phase::Succeeded)?;
        let end = lease.expires_at_ms;
        assert!(current(&store, lease, end - 1)?);
        assert!(renew(&store, lease, end, TTL).is_err());
        drop(store);
        let store = Store::open(&dir.path().join("asp.db"))?;
        assert_eq!(
            status(&store, a.pool_id, 0, AT + 1)?,
            Some((lease, State::Fenced))
        );
        assert!(!current(&store, lease, end - 1)?);
        assert!(cleanup(&store, lease, end - 1, Cleanup::Release(proof(2))).is_err());
        let b = restart(&store, a)?;
        assert!(acquire(&store, b, end + 1, TTL).is_err());
        assert!(cleanup(&store, lease, end + 2, Cleanup::Release(proof(2))).is_err());
        revoke(&store, lease, end + 2, proof(1))?;
        cleanup(&store, lease, end + 2, Cleanup::Release(proof(2)))?;
        assert!(
            acquire(
                &store,
                Owner {
                    instance_id: a.instance_id,
                    ..b
                },
                end + 3,
                TTL
            )
            .is_err()
        );
        let fresh = acquire(&store, b, end + 4, TTL)?;
        assert!(fresh.generation > lease.generation);
        assert!(acquire(&store, a, AT, TTL).is_err());
        assert!(!current(&store, lease, AT)?);
        assert!(revoke(&store, lease, AT, proof(1)).is_err());
        assert!(cleanup(&store, lease, AT, Cleanup::Quarantine).is_err());
        assert!(revoke(&store, lease, end + 5, proof(1)).is_err());
        assert!(cleanup(&store, lease, end + 5, Cleanup::Release(proof(2))).is_err());
        assert!(current(&store, fresh, end + 5)?);
        Ok(())
    }

    #[test]
    fn uncertain_cleanup_holds_the_slot_until_reconciliation() -> Result<()> {
        let (dir, store, a) = fixture()?;
        let lease = acquire(&store, a, AT, TTL)?;
        assert!(cleanup(&store, lease, AT + 1, Cleanup::Release(proof(2))).is_err());
        revoke(&store, lease, AT + 2, proof(1))?;
        revoke(&store, lease, AT + 2, proof(1))?;
        cleanup(&store, lease, AT + 3, Cleanup::Quarantine)?;
        assert!(cleanup(&store, lease, AT + 3, Cleanup::Release(proof(2))).is_err());
        assert!(renew(&store, lease, AT + 4, TTL).is_err());
        drop(store);
        let store = Store::open(&dir.path().join("asp.db"))?;
        assert_eq!(
            status(&store, a.pool_id, 0, AT + 5)?,
            Some((lease, State::Quarantined))
        );
        assert!(acquire(&store, a, AT + 6, TTL).is_err());
        assert!(cleanup(&store, lease, AT + 7, Cleanup::Release(proof(1))).is_err());
        cleanup(&store, lease, AT + 7, Cleanup::Release(proof(2)))?;
        drop(store);
        let store = Store::open(&dir.path().join("asp.db"))?;
        cleanup(&store, lease, AT + 7, Cleanup::Release(proof(3)))?;
        assert_eq!(
            status(&store, a.pool_id, 0, AT + 8)?,
            Some((lease, State::Released))
        );
        assert!(acquire(&store, a, AT + 9, TTL).is_err());
        assert!(
            acquire(
                &store,
                Owner {
                    instance_id: Uuid::new_v4(),
                    ..a
                },
                AT + 10,
                TTL
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn invalidated_assignment_never_becomes_current_again() -> Result<()> {
        for cause in ["failed", "release", "disabled", "clock"] {
            let (_dir, store, a) = fixture()?;
            let lease = acquire(&store, a, AT, TTL)?;
            assert!(current(&store, lease, AT + 20)?);
            match cause {
                "failed" => finish(&store, a, Phase::Failed)?,
                "release" => store.tx(|tx| {
                    let mut s = super::super::load_service(tx, a.service_id)?;
                    s.deployment.as_mut().unwrap().package.service.sha256 = "8c".repeat(32);
                    super::super::save_service(tx, &s)
                })?,
                "disabled" => store.enable_pool(a.pool_id, false)?,
                _ => assert!(!current(&store, lease, AT + 19)?),
            }
            assert!(!current(&store, lease, AT + 21)?, "{cause}");
            store.enable_pool(a.pool_id, true)?;
            assert!(renew(&store, lease, AT + 22, TTL).is_err());
        }
        Ok(())
    }

    #[test]
    fn two_connections_cannot_grant_the_same_slot_to_different_instances() -> Result<()> {
        let (dir, first, a) = fixture()?;
        let second = Store::open(&dir.path().join("asp.db"))?;
        let b = Owner {
            instance_id: Uuid::new_v4(),
            ..a
        };
        let start = Arc::new(Barrier::new(2));
        let results = [(first, a), (second, b)]
            .map(|(store, owner)| {
                let start = start.clone();
                std::thread::spawn(move || {
                    start.wait();
                    acquire(&store, owner, AT, TTL)
                })
            })
            .map(|t| t.join().unwrap());
        let mut granted = 0;
        for r in results {
            match r {
                Ok(_) => granted += 1,
                Err(e) => assert!(e.is::<PlacementUnavailable>(), "{e:?}"),
            }
        }
        assert_eq!(granted, 1);
        Ok(())
    }

    #[test]
    fn one_renewal_wins_and_a_delayed_retry_cannot_fence_it() -> Result<()> {
        let (dir, first, a) = fixture()?;
        let lease = acquire(&first, a, AT, TTL)?;
        let second = Store::open(&dir.path().join("asp.db"))?;
        let start = Arc::new(Barrier::new(2));
        let results = [(first, AT + 10), (second, AT + 20)]
            .map(|(store, at)| {
                let start = start.clone();
                std::thread::spawn(move || {
                    start.wait();
                    renew(&store, lease, at, TTL)
                })
            })
            .map(|t| t.join().unwrap());
        let winners: Vec<_> = results.into_iter().filter_map(Result::ok).collect();
        assert_eq!(winners.len(), 1);
        let store = Store::open(&dir.path().join("asp.db"))?;
        assert!(renew(&store, lease, AT + 1, TTL).is_err());
        assert!(current(&store, winners[0], AT + 21)?);
        Ok(())
    }

    #[test]
    fn lost_renewal_can_only_recover_the_same_fenced_generation() -> Result<()> {
        let (_dir, store, owner) = fixture()?;
        let old = acquire(&store, owner, AT, TTL)?;
        let renewed = renew(&store, old, AT + 10, TTL)?;
        let wrong = Lease {
            generation: old.generation + 1,
            ..old
        };
        assert!(fence_generation(&store, wrong, AT + 11, proof(1)).is_err());
        assert!(revoke(&store, old, AT + 12, proof(1)).is_err());
        assert!(current(&store, renewed, AT + 13)?);
        assert_eq!(fence_generation(&store, old, AT + 14, proof(1))?, renewed);
        assert!(!current(&store, renewed, AT + 15)?);
        assert!(cleanup(&store, old, AT + 16, Cleanup::Release(proof(2))).is_err());
        cleanup(&store, renewed, AT + 17, Cleanup::Quarantine)?;
        assert_eq!(
            status(&store, owner.pool_id, owner.slot, AT + 18)?,
            Some((renewed, State::Quarantined))
        );
        cleanup(&store, renewed, AT + 19, Cleanup::Release(proof(2)))?;
        assert_eq!(fence_generation(&store, old, AT + 20, proof(1))?, renewed);
        assert_eq!(
            status(&store, owner.pool_id, owner.slot, AT + 21)?,
            Some((renewed, State::Released))
        );
        Ok(())
    }

    fn direct_fixture() -> Result<(
        tempfile::TempDir,
        Store,
        Owner,
        asp_protocol::authorization::DirectDeploymentApproval,
        [u8; 32],
    )> {
        use actr_protocol::verifier::{
            compute::execution::Deployment as ComputeDeployment, hash_bytes,
        };
        use asp_protocol::authorization::{DirectDeploymentApproval, FreshVolumeBinding};
        use asp_protocol::local::Release;
        use base64::{Engine, engine::general_purpose::STANDARD};
        use ed25519_dalek::SigningKey;

        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("asp.db"))?;
        let pool_id = Uuid::new_v4();
        let spki = [7; 32];
        let profile = "actr.container/1";
        let resources = Resources::for_profile(profile);
        let capacity = Capacity {
            backend: Backend::Vm,
            architecture: "x86_64".into(),
            cpu_millis: resources.cpu_millis,
            memory_bytes: resources.memory_bytes,
            storage_bytes: resources.storage_bytes,
            profiles: vec![profile.into()],
            storage_class: None,
            kubernetes: None,
        };
        store.tx(|tx| {
            tx.execute(
                "INSERT INTO pools VALUES (?1,'VM','certificate',1,?2,?3)",
                params![
                    pool_id.to_string(),
                    serde_json::to_string(&capacity)?,
                    super::super::now()
                ],
            )?;
            Ok(())
        })?;
        let archive = [0xab; 32];
        let publisher = SigningKey::from_bytes(&[15; 32]).verifying_key().to_bytes();
        let artifact = Artifact {
            sha256: hex::encode(archive),
            actor_type: "example.org/service@1.0.0".into(),
            public_key: STANDARD.encode(publisher),
            key_id: actr_pack::compute_key_id(&publisher),
        };
        let package = Package {
            name: "public".into(),
            profile: profile.into(),
            front: None,
            service: artifact,
            publisher_id: None,
        };
        let service = store.prepare(
            package.clone(),
            "public".into(),
            pool_id,
            resources,
            "prepare",
            "public",
        )?;
        let _reservation = store.reserve(service.id, pool_id)?;
        let operation = store.placement_tx(|tx| {
            let mut service = super::super::load_service(tx, service.id)?;
            service.realm = Some(format!("init-{}@test.example", service.id.simple()));
            super::super::schedule_initialization(tx, &mut service, Uuid::new_v4(), false)
        })?;
        let realm = store.service(service.id)?.realm.unwrap();
        let deployment = Deployment {
            package: package.clone(),
            realm: realm.clone(),
            issuer: "https://test.example/issuer".into(),
            signaling: "wss://test.example/signal".into(),
            ice_urls: vec![],
            pool_package_file: None,
            service_href: "https://test.example/service.actr".into(),
            package_ref: Some("backend".into()),
            dependencies: Default::default(),
            public_https: Default::default(),
            streaming_https: Default::default(),
            http_terminals: Default::default(),
            workload_config: Default::default(),
            generate_peer_acl: true,
            open_join: false,
            profile_sequence: 1,
            realm_profile: Some("approved fixture profile".into()),
            cpu_millis: resources.cpu_millis,
            memory_bytes: resources.memory_bytes,
            storage_bytes: resources.storage_bytes,
        };
        store.provisioned(operation.clone(), deployment, None)?;
        store.record_poll(
            pool_id,
            "certificate",
            Some(spki),
            &crate::protocol::Poll {
                capacity,
                reports: vec![],
                observations: vec![],
                busy: true,
                managed_service_invite_v1: false,
                fresh_asp_deployment_v1: true,
            },
        )?;
        let mut compute = ComputeDeployment {
            package_ref: "backend".into(),
            realm,
            service: service.id,
            pool: pool_id,
            release: [4; 32],
            profile: hash_bytes(b"approved fixture profile"),
            profile_sequence: 1,
            archive,
            manifest: [5; 32],
            model: [6; 32],
            guest: [8; 32],
            reference: [9; 32],
            hardware_profile: [10; 32],
            inventory: [11; 32],
            device: [12; 32],
            launcher: SigningKey::from_bytes(&[13; 32]).verifying_key().to_bytes(),
            verifier: SigningKey::from_bytes(&[14; 32]).verifying_key().to_bytes(),
            generation: 1,
        };
        let release = Release {
            audience: "test.example".into(),
            pool_id,
            service_id: service.id,
            package_ref: compute.package_ref.clone(),
            issued_ms: 1,
            generation: compute.generation,
            policy: actr_protocol::verifier::compute::POLICY_VERSION.into(),
            public_only: true,
            guest_log: false,
            package,
            size: 1 << 20,
            resources,
            manifest_sha256: hex::encode(compute.manifest),
            oci_sha256: hex::encode([18; 32]),
            rpc_sha256: hex::encode([19; 32]),
            model_sha256: hex::encode(compute.model),
            hardware_profile_sha256: hex::encode(compute.hardware_profile),
        };
        compute.release = release.digest()?;
        let volume = FreshVolumeBinding {
            pool_id,
            service_id: service.id,
            agent_spki_sha256: spki,
            host_identity_sha256: [2; 32],
            rootfs_sha256: [1; 32],
            filesystem_uuid: Uuid::new_v4(),
            partition_uuid: Uuid::new_v4(),
            bytes: resources.storage_bytes,
            free_bytes: resources.storage_bytes,
        };
        let approval = DirectDeploymentApproval {
            volume,
            deployment: compute,
            release,
        };
        store.register_fresh_test_pool(&approval.volume)?;
        store.approve_for_test(&approval)?;
        let task = store
            .poll_with_grants(
                pool_id,
                "certificate",
                false,
                true,
                None,
                |_| unreachable!(),
                |_| Ok(()),
            )?
            .unwrap()
            .task;
        assert_eq!(task.operation_id, operation.id);
        let owner = Owner {
            pool_id,
            slot: 0,
            service_id: service.id,
            operation_id: operation.id,
            instance_id: Uuid::new_v4(),
            revision: operation.revision,
            release_digest: archive,
        };
        Ok((dir, store, owner, approval, spki))
    }

    #[test]
    fn agent_mtls_slot_lifecycle_without_verifier() -> Result<()> {
        let (_dir, store, owner, approval, spki) = direct_fixture()?;
        let deployment_digest = approval.deployment.digest().map_err(anyhow::Error::msg)?;
        let device_digest = approval.deployment.device;
        let req = |lease, challenge: u8, cleanup| AgentSlotRequest {
            owner,
            lease,
            device_digest,
            deployment_digest,
            challenge: [challenge; 32],
            cleanup,
        };
        assert!(
            store
                .accelerator_for_agent(
                    owner.pool_id,
                    "certificate",
                    [9; 32],
                    "acquire",
                    req(None, 1, None),
                )
                .is_err()
        );
        let acquired = store.accelerator_for_agent(
            owner.pool_id,
            "certificate",
            spki,
            "acquire",
            req(None, 1, None),
        )?;
        assert!(!acquired.observation.revoked);
        let lease = acquired.observation.lease;
        assert_eq!(lease.expires_at_ms, NO_EXPIRY_MS);
        let observed = store.accelerator_for_agent(
            owner.pool_id,
            "certificate",
            spki,
            "status",
            req(Some(lease), 2, None),
        )?;
        assert_eq!(observed.observation.lease.generation, lease.generation);
        let incomplete = Some(crate::protocol::accelerator::AgentSlotCleanup {
            cgroup_drained: true,
            nodes_removed: false,
            engine_idle: true,
        });
        assert!(
            store
                .accelerator_for_agent(
                    owner.pool_id,
                    "certificate",
                    spki,
                    "release",
                    req(Some(lease), 3, incomplete),
                )
                .is_err()
        );
        let revoked = store.accelerator_for_agent(
            owner.pool_id,
            "certificate",
            spki,
            "revoke",
            req(Some(lease), 4, None),
        )?;
        assert!(revoked.observation.revoked);
        let complete = Some(crate::protocol::accelerator::AgentSlotCleanup {
            cgroup_drained: true,
            nodes_removed: true,
            engine_idle: true,
        });
        let released = store.accelerator_for_agent(
            owner.pool_id,
            "certificate",
            spki,
            "release",
            req(Some(lease), 5, complete),
        )?;
        assert!(released.observation.revoked);
        assert!(
            status(
                &store,
                owner.pool_id,
                owner.slot,
                actr_protocol::verifier::now_ms(),
            )?
            .is_some_and(|(_, s)| s == State::Released)
        );
        Ok(())
    }

    #[test]
    fn operator_pool_is_rejected_by_accelerator_for_agent() -> Result<()> {
        let (_dir, store, owner) = fixture()?;
        let capacity = store.pools()?.remove(0).capacity;
        let spki = [7; 32];
        store.record_poll(
            owner.pool_id,
            "certificate",
            Some(spki),
            &crate::protocol::Poll {
                capacity,
                reports: vec![],
                observations: vec![],
                busy: true,
                managed_service_invite_v1: false,
                fresh_asp_deployment_v1: false,
            },
        )?;
        let complete = Some(crate::protocol::accelerator::AgentSlotCleanup {
            cgroup_drained: true,
            nodes_removed: true,
            engine_idle: true,
        });
        let req = |lease, challenge: u8, cleanup| AgentSlotRequest {
            owner,
            lease,
            device_digest: [3; 32],
            deployment_digest: [4; 32],
            challenge: [challenge; 32],
            cleanup,
        };
        assert!(
            store
                .accelerator_for_agent(
                    owner.pool_id,
                    "certificate",
                    spki,
                    "acquire",
                    req(None, 1, None),
                )
                .is_err()
        );
        let now = actr_protocol::verifier::now_ms();
        let lease = acquire(&store, owner, now, MAX_LEASE_MS)?;
        assert!(
            store
                .accelerator_for_agent(
                    owner.pool_id,
                    "certificate",
                    spki,
                    "fence-generation",
                    req(Some(lease), 2, None),
                )
                .is_err()
        );
        fence_generation(&store, lease, now + 1, proof(1))?;
        assert!(
            store
                .accelerator_for_agent(
                    owner.pool_id,
                    "certificate",
                    spki,
                    "release",
                    req(Some(lease), 3, complete),
                )
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn wrong_device_digest_and_revoked_cleanup_on_accelerator_for_agent() -> Result<()> {
        let (_dir, store, owner, approval, spki) = direct_fixture()?;
        let deployment_digest = approval.deployment.digest().map_err(anyhow::Error::msg)?;
        let device_digest = approval.deployment.device;
        let wrong_device = [0xee; 32];
        let complete = Some(crate::protocol::accelerator::AgentSlotCleanup {
            cgroup_drained: true,
            nodes_removed: true,
            engine_idle: true,
        });
        let req = |lease, device, challenge: u8, cleanup| AgentSlotRequest {
            owner,
            lease,
            device_digest: device,
            deployment_digest,
            challenge: [challenge; 32],
            cleanup,
        };

        // Wrong device digest rejected on active operations.
        assert!(
            store
                .accelerator_for_agent(
                    owner.pool_id,
                    "certificate",
                    spki,
                    "acquire",
                    req(None, wrong_device, 1, None),
                )
                .is_err()
        );
        let acquired = store.accelerator_for_agent(
            owner.pool_id,
            "certificate",
            spki,
            "acquire",
            req(None, device_digest, 2, None),
        )?;
        let lease = acquired.observation.lease;
        assert!(
            store
                .accelerator_for_agent(
                    owner.pool_id,
                    "certificate",
                    spki,
                    "status",
                    req(Some(lease), wrong_device, 3, None),
                )
                .is_err()
        );
        assert!(
            store
                .accelerator_for_agent(
                    owner.pool_id,
                    "certificate",
                    spki,
                    "fence-generation",
                    req(Some(lease), wrong_device, 4, None),
                )
                .is_err()
        );

        // Revoke the direct deployment approval.
        store.revoke_direct_test_deployment(
            owner.service_id,
            approval.digest().map_err(anyhow::Error::msg)?,
        )?;
        assert!(
            store
                .accelerator_for_agent(
                    owner.pool_id,
                    "certificate",
                    spki,
                    "status",
                    req(Some(lease), device_digest, 5, None),
                )
                .is_err()
        );

        // Wrong device digest still rejected on revoked cleanup operations.
        for (op, cleanup, ch) in [
            ("revoke", None, 6),
            ("fence-generation", None, 7),
            ("quarantine", None, 8),
            ("release", complete, 9),
        ] {
            assert!(
                store
                    .accelerator_for_agent(
                        owner.pool_id,
                        "certificate",
                        spki,
                        op,
                        req(Some(lease), wrong_device, ch, cleanup),
                    )
                    .is_err(),
                "{op} must reject wrong device_digest when revoked"
            );
        }

        // Revoked deployment can still fence-generation and release with matching digests.
        let fenced = store.accelerator_for_agent(
            owner.pool_id,
            "certificate",
            spki,
            "fence-generation",
            req(Some(lease), device_digest, 10, None),
        )?;
        assert!(fenced.observation.revoked);
        let released = store.accelerator_for_agent(
            owner.pool_id,
            "certificate",
            spki,
            "release",
            req(Some(lease), device_digest, 11, complete),
        )?;
        assert!(released.observation.revoked);
        assert!(
            status(
                &store,
                owner.pool_id,
                owner.slot,
                actr_protocol::verifier::now_ms(),
            )?
            .is_some_and(|(_, s)| s == State::Released)
        );
        Ok(())
    }

    #[test]
    fn startup_once_lease_stays_active_without_expiry_until_explicit_fence_and_release()
    -> Result<()> {
        let (_dir, store, a) = fixture()?;
        let lease = acquire(&store, a, AT, NO_EXPIRY_MS)?;
        assert_eq!(lease.expires_at_ms, NO_EXPIRY_MS);
        assert_eq!(acquire(&store, a, AT + 1, NO_EXPIRY_MS)?, lease);
        finish(&store, a, Phase::Succeeded)?;
        // Remains active well past MAX_LEASE_MS.
        let far_future = AT + MAX_LEASE_MS * 100;
        assert!(current(&store, lease, far_future)?);
        assert_eq!(
            status(&store, a.pool_id, 0, far_future + 1)?,
            Some((lease, State::Active))
        );
        // Explicit fence & release still required before next generation can acquire.
        revoke(&store, lease, far_future + 2, proof(1))?;
        assert!(!current(&store, lease, far_future + 3)?);
        cleanup(&store, lease, far_future + 4, Cleanup::Release(proof(2)))?;
        assert_eq!(
            status(&store, a.pool_id, 0, far_future + 5)?,
            Some((lease, State::Released))
        );
        Ok(())
    }
}
