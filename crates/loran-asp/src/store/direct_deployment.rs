//! Durable administrator approval for explicitly provisioned fresh Test pools.
//! Legacy Operator-managed releases never use this approval path.

use super::{
    Connection, OptionalExtension, Phase, Service, Store, Task, authenticated_pool_key,
    load_operation, load_service,
};
use crate::protocol::Action;
use anyhow::{Context, Result, ensure};
use asp_protocol::authorization::{
    DirectDeploymentApproval, DirectDeploymentQuery, DirectDeploymentResponse, FreshVolumeBinding,
    FreshVolumeQuery, FreshVolumeResponse,
};
use rusqlite::params;
use uuid::Uuid;

pub(super) fn ensure_schema(db: &Connection) -> Result<()> {
    Ok(db.execute_batch(
        "CREATE TABLE IF NOT EXISTS fresh_test_pools (
            pool_id TEXT PRIMARY KEY REFERENCES pools(id),
            partition_uuid TEXT NOT NULL UNIQUE,
            filesystem_uuid TEXT NOT NULL UNIQUE,
            boot_identity BLOB NOT NULL UNIQUE CHECK(length(boot_identity)=32),
            binding TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS retired_fresh_boots (
            boot_identity BLOB PRIMARY KEY CHECK(length(boot_identity)=32),
            pool_id TEXT NOT NULL REFERENCES pools(id),
            successor BLOB NOT NULL CHECK(length(successor)=32)
        );
        CREATE TABLE IF NOT EXISTS direct_deployment_approvals (
            service_id TEXT PRIMARY KEY REFERENCES services(id),
            pool_id TEXT NOT NULL UNIQUE REFERENCES pools(id),
            generation INTEGER NOT NULL CHECK(generation>0),
            previous_revision INTEGER NOT NULL CHECK(previous_revision>=0),
            digest BLOB NOT NULL CHECK(length(digest)=32),
            document TEXT NOT NULL,
            state TEXT NOT NULL CHECK(state IN ('active','revoked'))
        );
        CREATE TABLE IF NOT EXISTS direct_deployment_metadata (
            service_id TEXT PRIMARY KEY REFERENCES direct_deployment_approvals(service_id),
            manifest TEXT NOT NULL,
            signature BLOB NOT NULL CHECK(length(signature)=64),
            manifest_lock TEXT
        );",
    )?)
}

pub(super) fn fresh_test_pool(db: &Connection, pool: Uuid) -> Result<Option<FreshVolumeBinding>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT binding FROM fresh_test_pools WHERE pool_id=?1",
            [pool.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    raw.map(|raw| {
        let binding: FreshVolumeBinding = serde_json::from_str(&raw)?;
        binding.check().map_err(anyhow::Error::msg)?;
        ensure!(binding.pool_id == pool, "wrong fresh pool binding");
        Ok(binding)
    })
    .transpose()
}

pub(super) fn check_agent(
    db: &Connection,
    pool: Uuid,
    certificate: &str,
    spki: [u8; 32],
) -> Result<()> {
    let registered: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pools WHERE id=?1 AND certificate_hash=?2 AND enabled=1)",
        params![pool.to_string(), certificate],
        |row| row.get(0),
    )?;
    ensure!(
        registered && authenticated_pool_key(db, pool)? == spki,
        "unrelated Agent certificate"
    );
    Ok(())
}

struct ApprovalRecord {
    approval: DirectDeploymentApproval,
    active: bool,
    previous_revision: u64,
}

pub struct DirectDeploymentMetadata {
    pub approval: DirectDeploymentApproval,
    pub manifest: String,
    pub signature: Vec<u8>,
    pub manifest_lock: Option<String>,
}

fn current_row(db: &Connection, service: Uuid) -> Result<Option<ApprovalRecord>> {
    let row = db.query_row(
        "SELECT generation,digest,document,state,previous_revision FROM direct_deployment_approvals WHERE service_id=?1",
        [service.to_string()],
        |row| Ok((row.get::<_, u64>(0)?, row.get::<_, Vec<u8>>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, u64>(4)?)),
    ).optional()?;
    let Some((generation, digest, raw, state, previous_revision)) = row else {
        return Ok(None);
    };
    let approval: DirectDeploymentApproval = serde_json::from_str(&raw)?;
    ensure!(
        approval.volume.service_id == service
            && generation == approval.deployment.generation
            && digest == approval.digest().map_err(anyhow::Error::msg)?
            && matches!(state.as_str(), "active" | "revoked"),
        "inconsistent direct deployment approval"
    );
    Ok(Some(ApprovalRecord {
        approval,
        active: state == "active",
        previous_revision,
    }))
}

fn check_assignment(
    db: &Connection,
    service: &Service,
    approval: &DirectDeploymentApproval,
) -> Result<()> {
    let approved = &approval.deployment;
    ensure!(
        fresh_test_pool(db, approved.pool)?.as_ref() == Some(&approval.volume)
            && authenticated_pool_key(db, approved.pool)? == approval.volume.agent_spki_sha256
            && service.id == approved.service
            && service.pool_id == Some(approved.pool)
            && service.package.profile == "actr.container/1"
            && service.package.service.sha256 == hex::encode(approved.archive)
            && service.realm.as_deref() == Some(approved.realm.as_str())
            && actr_protocol::uri::parse_realm_name(&approved.realm).is_ok(),
        "direct deployment approval does not match current placement"
    );
    let assignment = service
        .deployment
        .as_ref()
        .context("missing prepared deployment")?;
    ensure!(
        approval.matches_assignment(assignment),
        "direct deployment approval does not match current application"
    );
    Ok(())
}

pub(super) fn approved_dispatch(
    db: &Connection,
    service: &Service,
    task: &Task,
) -> Result<Option<DirectDeploymentApproval>> {
    let Some(record) = current_row(db, service.id)? else {
        return Ok(None);
    };
    if !record.active
        || task.revision <= record.previous_revision
        || !record.approval.matches_task(task)
    {
        return Ok(None);
    }
    check_assignment(db, service, &record.approval)?;
    Ok(Some(record.approval))
}

pub(super) fn current_approval(
    tx: &rusqlite::Transaction<'_>,
    service_id: Uuid,
    operation_id: Uuid,
    revision: u64,
) -> Result<(DirectDeploymentApproval, Action)> {
    let record = current_row(tx, service_id)?.context("deployment not approved")?;
    let service = load_service(tx, service_id)?;
    let operation = load_operation(tx, operation_id)?;
    ensure!(
        record.active
            && revision > record.previous_revision
            && operation.id == operation_id
            && operation.service_id == service_id
            && operation.revision == revision
            && service.revision == revision
            && matches!(operation.action, Action::Start | Action::Restart)
            && operation.claimed
            && !operation.needs_realm
            && !operation.cancel_deployment
            && matches!(
                (operation.phase, service.state.as_str()),
                (Phase::Running, "pending") | (Phase::Succeeded, "running")
            ),
        "no current direct deployment approval for this operation"
    );
    check_assignment(tx, &service, &record.approval)?;
    Ok((record.approval, operation.action))
}

pub(super) fn approval_for_cleanup(
    tx: &rusqlite::Transaction<'_>,
    service_id: Uuid,
    revision: u64,
) -> Result<DirectDeploymentApproval> {
    let record = current_row(tx, service_id)?.context("deployment not approved")?;
    ensure!(
        revision > record.previous_revision,
        "no direct deployment approval for this revision"
    );
    Ok(record.approval)
}

// A new boot may report less free space. All persistent placement facts
// including the measured OS, pool key and disk identity must stay fixed.
fn same_placement(prior: &FreshVolumeBinding, next: &FreshVolumeBinding) -> bool {
    let mut expected = prior.clone();
    expected.host_identity_sha256 = next.host_identity_sha256;
    expected.free_bytes = next.free_bytes;
    expected == *next
}

impl Store {
    /// Read the exact current approval for an independently pinned deployment.
    /// This does not authorize a runtime instance, operation or accelerator.
    pub fn require_current_direct_test_approval(
        &self,
        expected: &DirectDeploymentApproval,
    ) -> Result<[u8; 32]> {
        self.read_tx(|tx| {
            let service = load_service(tx, expected.volume.service_id)?;
            let record = current_row(tx, service.id)?.context("deployment not approved")?;
            ensure!(
                record.active && &record.approval == expected,
                "direct approval expired or changed"
            );
            check_assignment(tx, &service, expected)?;
            expected.digest().map_err(anyhow::Error::msg)
        })
    }

    /// Associate the new pool with independently authenticated bootstrap facts,
    /// before queuing any task. Use `rebind_fresh_test_pool` for later boots.
    pub fn register_fresh_test_pool(&self, binding: &FreshVolumeBinding) -> Result<()> {
        binding.check().map_err(anyhow::Error::msg)?;
        self.placement_tx(|tx| {
            ensure!(authenticated_pool_key(tx, binding.pool_id)? == binding.agent_spki_sha256,
                "fresh pool identity is not authenticated");
            if let Some(prior) = fresh_test_pool(tx, binding.pool_id)? {
                ensure!(&prior == binding, "existing pool requires explicit boot reauthorization");
                return Ok(());
            }
            ensure!(!tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM retired_fresh_boots WHERE boot_identity=?1)",
                [binding.host_identity_sha256.as_slice()], |row| row.get::<_, bool>(0),
            )?, "retired boot identity");
            ensure!(!tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pool_authorizations WHERE pool_id=?1)
                     OR EXISTS(SELECT 1 FROM fixed_pool_services WHERE pool_id=?1)
                     OR EXISTS(SELECT 1 FROM accelerator_leases WHERE pool_id=?1)
                     OR EXISTS(SELECT 1 FROM local_releases lr JOIN services s ON s.id=lr.service_id WHERE json_extract(s.document,'$.pool_id')=?1)
                     OR EXISTS(SELECT 1 FROM pool_packages WHERE pool=?1)
                     OR EXISTS(SELECT 1 FROM package_probes WHERE pool=?1)
                     OR EXISTS(SELECT 1 FROM services WHERE json_extract(document,'$.pool_id')=?1 AND json_extract(document,'$.state')='running')
                     OR EXISTS(SELECT 1 FROM operations o JOIN services s ON s.id=o.service_id WHERE json_extract(s.document,'$.pool_id')=?1 AND json_extract(o.document,'$.claimed')=1)",
                [binding.pool_id.to_string()], |row| row.get::<_, bool>(0),
            )?, "only a newly enrolled pool may use direct Test approval");
            tx.execute(
                "INSERT INTO fresh_test_pools(pool_id,partition_uuid,filesystem_uuid,boot_identity,binding)
                 VALUES(?1,?2,?3,?4,?5)",
                params![binding.pool_id.to_string(), binding.partition_uuid.to_string(), binding.filesystem_uuid.to_string(),
                        binding.host_identity_sha256.as_slice(), serde_json::to_string(binding)?],
            )?;
            Ok(())
        })
    }
    /// Administrator-only transition following independent appraisal of a
    /// replacement boot. Agent polling and volume queries cannot rebind a pool.
    /// Require the prior boot as a compare-and-swap guard against stale requests.
    pub fn rebind_fresh_test_pool(
        &self,
        previous_boot: [u8; 32],
        binding: &FreshVolumeBinding,
    ) -> Result<()> {
        binding.check().map_err(anyhow::Error::msg)?;
        let next = binding.host_identity_sha256;
        ensure!(previous_boot != next, "expected a new boot");
        self.placement_tx(|tx| {
            let pool = binding.pool_id;
            let prior = fresh_test_pool(tx, pool)?.context("unregistered fresh pool")?;
            ensure!(same_placement(&prior, binding)
                && authenticated_pool_key(tx, pool)? == binding.agent_spki_sha256,
                "different pool key, Service, OS or volume");
            if prior == *binding {
                ensure!(tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM retired_fresh_boots
                       WHERE pool_id=?1 AND boot_identity=?2 AND successor=?3)",
                    params![pool.to_string(), previous_boot.as_slice(), next.as_slice()],
                    |row| row.get::<_, bool>(0))?, "unexpected prior boot");
                return Ok(());
            }
            ensure!(prior.host_identity_sha256 == previous_boot, "stale boot transition");
            ensure!(!tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM retired_fresh_boots WHERE boot_identity=?1)
                     OR EXISTS(SELECT 1 FROM accelerator_leases WHERE pool_id=?2 AND state!='released')
                     OR EXISTS(SELECT 1 FROM services WHERE json_extract(document,'$.pool_id')=?2
                               AND coalesce(json_extract(document,'$.state'),'') NOT IN ('stopped','available'))",
                params![next.as_slice(), pool.to_string()], |row| row.get::<_,bool>(0))?,
                "retired boot or undrained pool");
            tx.execute("INSERT INTO retired_fresh_boots(boot_identity,pool_id,successor) VALUES(?1,?2,?3)",
                params![previous_boot.as_slice(),pool.to_string(),next.as_slice()])?;
            // Keep the generation floor even when revoking a previous approval.
            tx.execute("UPDATE direct_deployment_approvals SET state='revoked' WHERE pool_id=?1",
                [pool.to_string()])?;
            ensure!(tx.execute(
                "UPDATE fresh_test_pools SET boot_identity=?1,binding=?2
                 WHERE pool_id=?3 AND boot_identity=?4",
                params![next.as_slice(),serde_json::to_string(binding)?,pool.to_string(),previous_boot.as_slice()]
            )? == 1, "boot changed during reauthorization");
            Ok(())
        })
    }

    /// Record the intended deployment after the Test administrator and the
    /// approved host/volume facts have been authenticated by the caller.
    pub fn approve_direct_test_deployment(
        &self,
        approval: &DirectDeploymentApproval,
        manifest: &str,
        signature: &[u8],
        lock: Option<&str>,
    ) -> Result<()> {
        let verified = approval
            .release
            .verify_metadata(manifest.as_bytes(), signature)?;
        asp_protocol::local::checked_lock(&verified, lock)?;
        self.record_approval(approval, Some((manifest, signature, lock)))
    }

    fn record_approval(
        &self,
        approval: &DirectDeploymentApproval,
        metadata: Option<(&str, &[u8], Option<&str>)>,
    ) -> Result<()> {
        let digest = approval.digest().map_err(anyhow::Error::msg)?;
        self.placement_tx(|tx| {
            let service = load_service(tx, approval.volume.service_id)?;
            check_assignment(tx, &service, approval)?;
            ensure!(!tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM local_releases WHERE service_id=?1)
                     OR EXISTS(SELECT 1 FROM pool_authorizations WHERE pool_id=?2)",
                params![service.id.to_string(), approval.volume.pool_id.to_string()],
                |row| row.get::<_, bool>(0),
            )?, "legacy authorization cannot be replaced by direct Test approval");
            if let Some(prior) = current_row(tx, service.id)? {
                if approval == &prior.approval && prior.active {
                    if let Some((_, _, lock)) = metadata {
                        let existing_lock: Option<String> = tx.query_row(
                            "SELECT manifest_lock FROM direct_deployment_metadata WHERE service_id=?1",
                            [service.id.to_string()],
                            |row| row.get(0),
                        ).optional()?.flatten();
                        ensure!(
                            existing_lock.as_deref() == lock,
                            "direct deployment metadata differs from current approval"
                        );
                    }
                    return Ok(());
                }
                ensure!(
                    approval.deployment.generation > prior.approval.deployment.generation
                        && (prior.approval.volume == approval.volume
                            || (!prior.active && same_placement(&prior.approval.volume, &approval.volume))),
                    "stale approval or different fresh volume binding"
                );
            }
            let waiting_unclaimed_start = service.state == "pending"
                && tx
                    .query_row(
                        "SELECT document FROM operations WHERE service_id=?1 ORDER BY rowid DESC LIMIT 1",
                        [service.id.to_string()],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?
                    .map(|raw| serde_json::from_str::<super::Operation>(&raw))
                    .transpose()?
                    .is_some_and(|op| {
                        op.service_id == service.id
                            && op.revision == service.revision
                            && matches!(op.action, Action::Start | Action::Restart)
                            && !op.claimed
                            && !op.needs_realm
                            && !op.cancel_deployment
                            && op.phase == Phase::WaitingForAgent
                    });
            ensure!(
                matches!(service.state.as_str(), "stopped" | "available")
                    || waiting_unclaimed_start,
                "stop the Service before changing direct approval"
            );
            ensure!(!tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM accelerator_leases WHERE pool_id=?1 AND state!='released')",
                [approval.volume.pool_id.to_string()],
                |row| row.get::<_, bool>(0),
            )?, "drain the current accelerator before changing approval");
            let previous_revision = if waiting_unclaimed_start {
                service.revision.saturating_sub(1)
            } else {
                service.revision
            };
            tx.execute(
                "INSERT INTO direct_deployment_approvals(service_id,pool_id,generation,digest,document,state,previous_revision)
                 VALUES(?1,?2,?3,?4,?5,'active',?6)
                 ON CONFLICT(service_id) DO UPDATE SET generation=excluded.generation,digest=excluded.digest,
                     document=excluded.document,state='active',previous_revision=excluded.previous_revision",
                params![service.id.to_string(), approval.volume.pool_id.to_string(), approval.deployment.generation,
                    digest.as_slice(), serde_json::to_string(approval)?, previous_revision],
            )?;
            if let Some((manifest, signature, lock)) = metadata {
                tx.execute(
                    "INSERT INTO direct_deployment_metadata(service_id,manifest,signature,manifest_lock)
                     VALUES(?1,?2,?3,?4) ON CONFLICT(service_id) DO UPDATE SET manifest=excluded.manifest,
                     signature=excluded.signature,manifest_lock=excluded.manifest_lock",
                    params![service.id.to_string(), manifest, signature, lock],
                )?;
            }
            Ok(())
        })
    }

    #[cfg(test)]
    pub(super) fn approve_for_test(&self, approval: &DirectDeploymentApproval) -> Result<()> {
        self.record_approval(approval, None)
    }

    pub fn direct_test_runtime_metadata(
        &self,
        service: Uuid,
        operation: Uuid,
        revision: u64,
    ) -> Result<DirectDeploymentMetadata> {
        self.read_tx(|tx| {
            let (approval, _) = current_approval(tx, service, operation, revision)?;
            let (manifest, signature, manifest_lock) = tx.query_row(
                "SELECT manifest,signature,manifest_lock FROM direct_deployment_metadata WHERE service_id=?1",
                [service.to_string()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            Ok(DirectDeploymentMetadata { approval, manifest, signature, manifest_lock })
        })
    }

    /// Recheck approval, assignment and operation against one authority snapshot.
    pub fn current_direct_test_deployment(&self, task: &Task) -> Result<DirectDeploymentApproval> {
        self.read_tx(|tx| {
            let (approval, action) =
                current_approval(tx, task.service_id, task.operation_id, task.revision)?;
            ensure!(
                approval.matches_task(task) && action == task.action,
                "no current direct deployment approval for this operation"
            );
            Ok(approval)
        })
    }

    pub(crate) fn direct_test_deployment_for_agent(
        &self,
        pool: Uuid,
        fingerprint: &str,
        spki: [u8; 32],
        query: DirectDeploymentQuery,
    ) -> Result<DirectDeploymentResponse> {
        query.check().map_err(anyhow::Error::msg)?;
        self.read_tx(|tx| {
            check_agent(tx, pool, fingerprint, spki)?;
            let (approval, _) =
                current_approval(tx, query.service_id, query.operation_id, query.revision)?;
            ensure!(
                approval.volume.pool_id == pool && approval.volume.agent_spki_sha256 == spki,
                "unrelated direct deployment scope"
            );
            Ok(DirectDeploymentResponse { approval, query })
        })
    }

    pub(crate) fn fresh_test_volume_for_agent(
        &self,
        pool: Uuid,
        certificate: &str,
        spki: [u8; 32],
        query: FreshVolumeQuery,
    ) -> Result<FreshVolumeResponse> {
        self.read_tx(|tx| {
            check_agent(tx, pool, certificate, spki)?;
            let binding = fresh_test_pool(tx, pool)?.context("fresh volume not approved")?;
            let response = FreshVolumeResponse {
                query: query.clone(),
                binding,
            };
            ensure!(
                response.matches_query(&query, pool, spki),
                "unrelated fresh volume scope"
            );
            Ok(response)
        })
    }

    /// Fence the exact approved generation without reviving any older one.
    pub fn revoke_direct_test_deployment(&self, service: Uuid, digest: [u8; 32]) -> Result<()> {
        self.placement_tx(|tx| {
            ensure!(tx.execute(
                "UPDATE direct_deployment_approvals SET state='revoked' WHERE service_id=?1 AND digest=?2",
                params![service.to_string(), digest.as_slice()],
            )? == 1, "unknown direct deployment approval");
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{
        Action, Artifact, Backend, Capacity, Deployment, Package, Poll, Report, Resources,
    };
    use crate::store::{
        apply_report, begin_operation, insert_service, load_operation, now, save_operation,
        save_service,
    };
    use actr_protocol::verifier::{
        compute::execution::Deployment as ComputeDeployment, hash_bytes,
    };
    use asp_protocol::authorization::FreshVolumeBinding;
    use asp_protocol::local::Release;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use ed25519_dalek::SigningKey;

    fn fixture() -> Result<(tempfile::TempDir, Store, DirectDeploymentApproval)> {
        let directory = tempfile::tempdir()?;
        let store = Store::open(&directory.path().join("store.db"))?;
        let pool = Uuid::new_v4();
        let resources = Resources::for_profile("actr.container/1");
        let capacity = Capacity {
            backend: Backend::Vm,
            architecture: "x86_64".into(),
            cpu_millis: resources.cpu_millis,
            memory_bytes: resources.memory_bytes,
            storage_bytes: resources.storage_bytes,
            profiles: vec!["actr.container/1".into()],
            storage_class: None,
            kubernetes: None,
        };
        let archive = [7; 32];
        let publisher = SigningKey::from_bytes(&[15; 32]).verifying_key().to_bytes();
        let service = store.placement_tx(|tx| {
            tx.execute("INSERT INTO pools VALUES (?1,'Test pool','certificate',1,?2,?3)",
                params![pool.to_string(), serde_json::to_string(&capacity)?, now()])?;
            let package = Package {
                name: "Service".into(), profile: "actr.container/1".into(), front: None, publisher_id: None,
                service: Artifact { sha256: hex::encode(archive), actor_type: "test.example/service@1.0.0".into(),
                    public_key: STANDARD.encode(publisher), key_id: actr_pack::compute_key_id(&publisher) },
            };
            let mut service = insert_service(tx, package.clone(), "Service".into())?;
            let deployment: Deployment = serde_json::from_value(serde_json::json!({
                "package": package, "package_ref":"backend", "realm":"app-1@test.example",
                "issuer":"https://test.example/issuer", "signaling":"wss://test.example/signal",
                "ice_urls":[], "service_href":"https://test.example/service.actr", "open_join":false,
                "generate_peer_acl":true,
                "profile_sequence":1, "realm_profile":"approved fixture profile",
                "cpu_millis":resources.cpu_millis, "memory_bytes":resources.memory_bytes,
                "storage_bytes":resources.storage_bytes,
            }))?;
            service.deployment = Some(deployment.clone());
            service.pool_id = Some(pool);
            service.realm = Some(deployment.realm.clone());
            service.state = "stopped".into();
            save_service(tx, &service)?;
            Ok(service.id)
        })?;
        let poll = Poll {
            capacity,
            reports: vec![],
            observations: vec![],
            busy: true,
            managed_service_invite_v1: false,
            fresh_asp_deployment_v1: false,
        };
        store.record_poll(pool, "certificate", Some([3; 32]), &poll)?;
        let mut deployment = ComputeDeployment {
            package_ref: "backend".into(),
            realm: "app-1@test.example".into(),
            service,
            pool,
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
            pool_id: pool,
            service_id: service,
            package_ref: deployment.package_ref.clone(),
            issued_ms: 1,
            generation: deployment.generation,
            policy: actr_protocol::verifier::compute::POLICY_VERSION.into(),
            public_only: true,
            guest_log: false,
            package: store.service(service)?.package,
            size: 1 << 20,
            resources,
            manifest_sha256: hex::encode(deployment.manifest),
            oci_sha256: hex::encode([18; 32]),
            rpc_sha256: hex::encode([19; 32]),
            model_sha256: hex::encode(deployment.model),
            hardware_profile_sha256: hex::encode(deployment.hardware_profile),
        };
        deployment.release = release.digest()?;
        let volume = FreshVolumeBinding {
            pool_id: pool,
            service_id: service,
            agent_spki_sha256: [3; 32],
            host_identity_sha256: [2; 32],
            rootfs_sha256: [1; 32],
            filesystem_uuid: Uuid::new_v4(),
            partition_uuid: Uuid::new_v4(),
            bytes: resources.storage_bytes,
            free_bytes: resources.storage_bytes,
        };
        store.register_fresh_test_pool(&volume)?;
        Ok((
            directory,
            store,
            DirectDeploymentApproval {
                volume,
                deployment,
                release,
            },
        ))
    }

    fn claim(store: &Store, service: Uuid) -> Result<Task> {
        store.placement_tx(|tx| {
            let mut service = load_service(tx, service)?;
            let mut operation = begin_operation(tx, &mut service, Action::Start)?;
            operation.claimed = true;
            operation.phase = Phase::Running;
            save_operation(tx, &operation)?;
            Ok(Task {
                operation_id: operation.id,
                pool_id: service.pool_id.unwrap(),
                service_id: service.id,
                revision: operation.revision,
                action: Action::Start,
                deployment: service.deployment.unwrap(),
                realm_client: None,
                agent_redeems_invite: false,
            })
        })
    }

    fn stop(store: &Store, service: Uuid) -> Result<()> {
        store.placement_tx(|tx| {
            let mut service = load_service(tx, service)?;
            let mut operation = begin_operation(tx, &mut service, Action::Stop)?;
            operation.phase = Phase::Succeeded;
            save_operation(tx, &operation)?;
            service.state = "stopped".into();
            save_service(tx, &service)
        })
    }

    #[test]
    fn rebind_requires_a_drained_pool_and_fresh_approval() -> Result<()> {
        let (dir, store, mut approval) = fixture()?;
        store.record_approval(&approval, None)?;
        let old = approval.volume.clone();
        let mut new = old.clone();
        new.host_identity_sha256 = [42; 32];
        assert!(store.register_fresh_test_pool(&new).is_err());
        for changed in [
            FreshVolumeBinding {
                partition_uuid: Uuid::new_v4(),
                ..new.clone()
            },
            FreshVolumeBinding {
                filesystem_uuid: Uuid::new_v4(),
                ..new.clone()
            },
            FreshVolumeBinding {
                service_id: Uuid::new_v4(),
                ..new.clone()
            },
            FreshVolumeBinding {
                rootfs_sha256: [12; 32],
                ..new.clone()
            },
            FreshVolumeBinding {
                agent_spki_sha256: [11; 32],
                ..new.clone()
            },
        ] {
            assert!(
                store
                    .rebind_fresh_test_pool(old.host_identity_sha256, &changed)
                    .is_err()
            );
        }
        let task = claim(&store, old.service_id)?;
        assert!(
            store
                .rebind_fresh_test_pool(old.host_identity_sha256, &new)
                .is_err()
        );
        stop(&store, old.service_id)?;
        store.tx(|tx| {
            tx.execute("INSERT INTO accelerator_leases(pool_id,slot,operation_id,instance_id,owner,issued_ms,observed_ms,state)
                VALUES(?1,0,?2,?3,'{}',1,1,'quarantined')",
                params![old.pool_id.to_string(),task.operation_id.to_string(),Uuid::new_v4().to_string()])?;
            Ok(())
        })?;
        assert!(
            store
                .rebind_fresh_test_pool(old.host_identity_sha256, &new)
                .is_err()
        );
        store.tx(|tx| {
            tx.execute("UPDATE accelerator_leases SET state='released'", [])?;
            Ok(())
        })?;
        assert!(store.rebind_fresh_test_pool([0; 32], &new).is_err());
        store.rebind_fresh_test_pool(old.host_identity_sha256, &new)?;
        let store = Store::open(&dir.path().join("store.db"))?;
        store.rebind_fresh_test_pool(old.host_identity_sha256, &new)?;
        assert!(
            store
                .rebind_fresh_test_pool(new.host_identity_sha256, &old)
                .is_err()
        );
        assert!(
            store
                .require_current_direct_test_approval(&approval)
                .is_err()
        );
        assert!(store.record_approval(&approval, None).is_err());
        approval.volume = new;
        assert!(store.record_approval(&approval, None).is_err());
        approval.deployment.generation += 1;
        approval.release.generation = approval.deployment.generation;
        approval.deployment.release = approval.release.digest()?;
        store.record_approval(&approval, None)?;
        assert!(store.current_direct_test_deployment(&task).is_err());
        let fresh = claim(&store, old.service_id)?;
        assert_eq!(store.current_direct_test_deployment(&fresh)?, approval);
        Ok(())
    }

    #[test]
    fn direct_approval_is_current_only_for_the_bound_placement_and_operation() -> Result<()> {
        let (directory, store, approval) = fixture()?;
        let service = approval.volume.service_id;
        let unapproved = claim(&store, service)?;
        assert!(store.current_direct_test_deployment(&unapproved).is_err());
        stop(&store, service)?;
        let mut wrong = approval.clone();
        wrong.volume.agent_spki_sha256 = [2; 32];
        assert!(store.record_approval(&wrong, None).is_err());
        let legacy = asp_protocol::authorization::PoolAuthorization {
            sequence: 1,
            storage: "e30=".into(),
            workload: None,
            deployment: None,
        };
        assert!(
            store
                .publish_pool_authorization(approval.volume.pool_id, &legacy)
                .is_err()
        );
        store.record_approval(&approval, None)?;
        let task = claim(&store, service)?;
        let reader = Store::open_read_only(&directory.path().join("store.db"))?;
        assert_eq!(reader.current_direct_test_deployment(&task)?, approval);
        for stale in [
            Task {
                revision: task.revision + 1,
                ..task.clone()
            },
            Task {
                operation_id: Uuid::new_v4(),
                ..task.clone()
            },
            Task {
                action: Action::Restart,
                ..task.clone()
            },
        ] {
            assert!(reader.current_direct_test_deployment(&stale).is_err());
        }
        assert!(
            store
                .revoke_direct_test_deployment(task.service_id, [8; 32])
                .is_err()
        );
        store.revoke_direct_test_deployment(
            task.service_id,
            approval.digest().map_err(anyhow::Error::msg)?,
        )?;
        assert!(reader.current_direct_test_deployment(&task).is_err());
        assert!(store.record_approval(&approval, None).is_err());
        stop(&store, service)?;
        let mut replacement = approval;
        replacement.deployment.generation += 1;
        replacement.release.generation = replacement.deployment.generation;
        replacement.deployment.release = replacement.release.digest()?;
        let mut other_volume = replacement.clone();
        other_volume.volume.partition_uuid = Uuid::new_v4();
        assert!(store.record_approval(&other_volume, None).is_err());
        store.record_approval(&replacement, None)?;
        assert!(reader.current_direct_test_deployment(&task).is_err());
        let next = claim(&store, service)?;
        assert_eq!(reader.current_direct_test_deployment(&next)?, replacement);
        Ok(())
    }

    fn provisioned_fixture() -> Result<(
        tempfile::TempDir,
        Store,
        crate::store::Operation,
        DirectDeploymentApproval,
    )> {
        let directory = tempfile::tempdir()?;
        let store = Store::open(&directory.path().join("store.db"))?;
        let pool = Uuid::new_v4();
        let resources = Resources::for_profile("actr.container/1");
        let capacity = Capacity {
            backend: Backend::Vm,
            architecture: "x86_64".into(),
            cpu_millis: resources.cpu_millis,
            memory_bytes: resources.memory_bytes,
            storage_bytes: resources.storage_bytes,
            profiles: vec!["actr.container/1".into()],
            storage_class: None,
            kubernetes: None,
        };
        let archive = [7; 32];
        let publisher = SigningKey::from_bytes(&[15; 32]).verifying_key().to_bytes();
        let service_artifact = Artifact {
            sha256: hex::encode(archive),
            actor_type: "test.example/service@1.0.0".into(),
            public_key: STANDARD.encode(publisher),
            key_id: actr_pack::compute_key_id(&publisher),
        };
        let package = Package {
            name: "Service".into(),
            profile: "actr.container/1".into(),
            front: None,
            service: service_artifact,
            publisher_id: None,
        };
        store.placement_tx(|tx| {
            tx.execute(
                "INSERT INTO pools VALUES (?1,'Test pool','certificate',1,?2,?3)",
                params![pool.to_string(), serde_json::to_string(&capacity)?, now()],
            )?;
            Ok(())
        })?;
        let service = store.prepare(
            package.clone(),
            "Service".into(),
            pool,
            resources,
            "prepare",
            "prepare-fp",
        )?;
        let _reservation = store.reserve(service.id, pool)?;
        let operation = store.placement_tx(|tx| {
            let mut service = load_service(tx, service.id)?;
            service.realm = Some(format!("init-{}@test.example", service.id.simple()));
            super::super::schedule_initialization(tx, &mut service, Uuid::new_v4(), false)
        })?;
        let realm = store.service(service.id)?.realm.unwrap();
        let assignment = Deployment {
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
        store.provisioned(operation.clone(), assignment, None)?;
        store.record_poll(
            pool,
            "certificate",
            Some([3; 32]),
            &Poll {
                capacity,
                reports: vec![],
                observations: vec![],
                busy: true,
                managed_service_invite_v1: false,
                fresh_asp_deployment_v1: true,
            },
        )?;
        let mut deployment = ComputeDeployment {
            package_ref: "backend".into(),
            realm,
            service: service.id,
            pool,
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
            pool_id: pool,
            service_id: service.id,
            package_ref: deployment.package_ref.clone(),
            issued_ms: 1,
            generation: deployment.generation,
            policy: actr_protocol::verifier::compute::POLICY_VERSION.into(),
            public_only: true,
            guest_log: false,
            package,
            size: 1 << 20,
            resources,
            manifest_sha256: hex::encode(deployment.manifest),
            oci_sha256: hex::encode([18; 32]),
            rpc_sha256: hex::encode([19; 32]),
            model_sha256: hex::encode(deployment.model),
            hardware_profile_sha256: hex::encode(deployment.hardware_profile),
        };
        deployment.release = release.digest()?;
        let volume = FreshVolumeBinding {
            pool_id: pool,
            service_id: service.id,
            agent_spki_sha256: [3; 32],
            host_identity_sha256: [2; 32],
            rootfs_sha256: [1; 32],
            filesystem_uuid: Uuid::new_v4(),
            partition_uuid: Uuid::new_v4(),
            bytes: resources.storage_bytes,
            free_bytes: resources.storage_bytes,
        };
        Ok((
            directory,
            store,
            operation,
            DirectDeploymentApproval {
                volume,
                deployment,
                release,
            },
        ))
    }

    #[test]
    fn initial_provisioned_start_accepts_direct_approval_and_dispatches() -> Result<()> {
        let (_dir, store, operation, approval) = provisioned_fixture()?;
        let service_id = approval.volume.service_id;
        let pool = approval.volume.pool_id;
        let service = store.service(service_id)?;
        assert_eq!(service.state, "pending");
        assert_eq!(service.revision, 1);

        store.register_fresh_test_pool(&approval.volume)?;
        store.record_approval(&approval, None)?;

        let delivered = store
            .poll_with_grants(
                pool,
                "certificate",
                false,
                true,
                None,
                |_| unreachable!(),
                |_| Ok(()),
            )?
            .context("expected approved initial Start task")?;
        assert_eq!(delivered.task.operation_id, operation.id);
        assert_eq!(delivered.direct_deployment, Some(approval.clone()));

        let mut replacement = approval;
        replacement.deployment.generation += 1;
        replacement.release.generation = replacement.deployment.generation;
        replacement.deployment.release = replacement.release.digest()?;
        assert!(
            store.record_approval(&replacement, None).is_err(),
            "claimed pending operation must reject approval changes"
        );

        let report = Report {
            operation_id: operation.id,
            service_id,
            revision: operation.revision,
            phase: Phase::Succeeded,
            actr_id: Some(format!("a1.{}", service.realm.unwrap())),
            detail: String::new(),
        };
        store.tx(|tx| apply_report(tx, pool, &report))?;
        assert_eq!(store.service(service_id)?.state, "running");
        assert!(
            store.record_approval(&replacement, None).is_err(),
            "running service must reject approval changes"
        );
        Ok(())
    }

    #[test]
    fn direct_capable_agent_waits_for_fresh_test_pool_registration() -> Result<()> {
        let (_dir, store, operation, approval) = provisioned_fixture()?;
        let pool = approval.volume.pool_id;

        let poll = || {
            store.poll_with_grants(
                pool,
                "certificate",
                false,
                true,
                None,
                |_| unreachable!(),
                |_| Ok(()),
            )
        };
        assert!(poll()?.is_none());
        let parked = store.operation(operation.id)?;
        assert_eq!(parked.phase, Phase::WaitingForAgent);
        assert_eq!(parked.detail, "Waiting for fresh test pool registration");
        assert!(!parked.claimed);

        // Repeated polling remains parked without claiming or rewriting detail.
        assert!(poll()?.is_none());
        let still_parked = store.operation(operation.id)?;
        assert_eq!(still_parked.phase, Phase::WaitingForAgent);
        assert_eq!(
            still_parked.detail,
            "Waiting for fresh test pool registration"
        );
        assert!(!still_parked.claimed);

        // Even once the pool is registered, an unapproved task waits for approval.
        store.register_fresh_test_pool(&approval.volume)?;
        assert!(poll()?.is_none());
        let awaiting_approval = store.operation(operation.id)?;
        assert_eq!(awaiting_approval.phase, Phase::WaitingForAgent);
        assert_eq!(
            awaiting_approval.detail,
            "Waiting for direct deployment approval"
        );
        assert!(!awaiting_approval.claimed);

        store.record_approval(&approval, None)?;
        let delivered = poll()?.context("expected approved Start task")?;
        assert_eq!(delivered.direct_deployment, Some(approval));
        Ok(())
    }

    #[test]
    fn direct_capable_agent_never_claims_claimed_task_on_unregistered_pool() -> Result<()> {
        let (_dir, store, operation, approval) = provisioned_fixture()?;
        let pool = approval.volume.pool_id;
        store.tx(|tx| {
            let mut op = load_operation(tx, operation.id)?;
            op.claimed = true;
            op.phase = Phase::Running;
            op.detail = "already claimed".into();
            save_operation(tx, &op)
        })?;
        let delivered = store.poll_with_grants(
            pool,
            "certificate",
            false,
            true,
            None,
            |_| unreachable!(),
            |_| Ok(()),
        )?;
        assert!(delivered.is_none());
        let op = store.operation(operation.id)?;
        assert_eq!(op.detail, "already claimed");
        assert_eq!(op.phase, Phase::Running);
        Ok(())
    }

    #[test]
    fn drifted_direct_approval_parks_start_and_still_delivers_stop() -> Result<()> {
        let (_dir, store, start_op, approval) = provisioned_fixture()?;
        let pool = approval.volume.pool_id;
        let service_id = approval.volume.service_id;
        store.register_fresh_test_pool(&approval.volume)?;
        store.record_approval(&approval, None)?;

        // Simulate recovery key rotation on the pool after approval was recorded so
        // `check_assignment` fails while `current_task_matches` remains true.
        store.tx(|tx| {
            tx.execute(
                "UPDATE pool_agent_keys SET spki_sha256=?1 WHERE pool_id=?2",
                params![[9u8; 32].as_slice(), pool.to_string()],
            )?;
            Ok(())
        })?;
        let delivered = store.poll_with_grants(
            pool,
            "certificate",
            false,
            true,
            None,
            |_| unreachable!(),
            |_| Ok(()),
        )?;
        assert!(delivered.is_none());
        let parked = store.operation(start_op.id)?;
        assert_eq!(parked.phase, Phase::WaitingForAgent);
        assert!(
            parked
                .detail
                .starts_with("Direct deployment approval check failed:"),
            "unexpected detail: {}",
            parked.detail
        );

        // Now queue Stop at revision 2 on the same pool and confirm poll succeeds and delivers Stop.
        let stop_id = Uuid::new_v4();
        let mut stop_op = start_op.clone();
        stop_op.id = stop_id;
        stop_op.action = Action::Stop;
        stop_op.revision = 2;
        stop_op.phase = Phase::Queued;
        stop_op.detail = "stop".into();
        stop_op.claimed = false;
        stop_op.needs_realm = false;
        stop_op.cancel_deployment = false;
        store.tx(|tx| {
            let raw_task: String = tx.query_row(
                "SELECT task FROM operations WHERE id=?1",
                [start_op.id.to_string()],
                |row| row.get(0),
            )?;
            let mut stop_task: Task = serde_json::from_str(&raw_task)?;
            stop_task.operation_id = stop_id;
            stop_task.action = Action::Stop;
            stop_task.revision = 2;
            let mut svc = load_service(tx, service_id)?;
            svc.revision = 2;
            save_service(tx, &svc)?;
            tx.execute(
                "INSERT INTO operations(id,service_id,document,task) VALUES(?1,?2,?3,?4)",
                params![
                    stop_id.to_string(),
                    service_id.to_string(),
                    serde_json::to_string(&stop_op)?,
                    serde_json::to_string(&stop_task)?,
                ],
            )?;
            Ok(())
        })?;
        let delivered_stop = store
            .poll_with_grants(
                pool,
                "certificate",
                false,
                true,
                None,
                |_| unreachable!(),
                |_| Ok(()),
            )?
            .context("expected Stop task despite drifted Start approval")?;
        assert_eq!(delivered_stop.task.action, Action::Stop);
        Ok(())
    }

    #[test]
    fn fresh_test_pool_rejects_legacy_and_prepositioned_state() -> Result<()> {
        let (_dir, store, _op, approval) = provisioned_fixture()?;
        let pool = approval.volume.pool_id;
        store.tx(|tx| {
            tx.execute(
                "INSERT INTO package_probes(pool,id,expires,request,result) VALUES(?1,?2,?3,'{}',NULL)",
                params![pool.to_string(), Uuid::new_v4().to_string(), super::super::now() + 3600],
            )?;
            Ok(())
        })?;
        assert!(store.register_fresh_test_pool(&approval.volume).is_err());

        store.tx(|tx| {
            tx.execute("DELETE FROM package_probes WHERE pool=?1", [pool.to_string()])?;
            tx.execute(
                "INSERT INTO pool_packages(pool,digest,item,filename,metadata) VALUES(?1,'ab','{}','f.actr','{}')",
                [pool.to_string()],
            )?;
            Ok(())
        })?;
        assert!(store.register_fresh_test_pool(&approval.volume).is_err());

        store.tx(|tx| {
            tx.execute(
                "DELETE FROM pool_packages WHERE pool=?1",
                [pool.to_string()],
            )?;
            Ok(())
        })?;
        store.register_fresh_test_pool(&approval.volume)?;
        assert!(
            store
                .begin_probe(
                    pool,
                    &crate::protocol::prepositioned::Inspection {
                        id: Uuid::new_v4(),
                        filename: "model.actr".into(),
                        publisher: "example.org".into(),
                        key: [0u8; 32],
                    },
                )
                .is_err()
        );
        Ok(())
    }
}
