use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    protocol::{Action, Artifact, Capacity, Deployment, Package, Phase, Report, Resources, Task},
    publishers::{Publisher, PublisherSummary},
};

const LEASE_SECONDS: u64 = 30 * 60;
const POOL_TIMEOUT_SECONDS: u64 = 90;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub struct Store(Mutex<Connection>);

#[derive(Serialize)]
pub struct Pool {
    pub id: Uuid,
    pub name: String,
    pub enabled: bool,
    pub online: bool,
    pub capacity: Capacity,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Service {
    pub id: Uuid,
    pub name: String,
    pub package: Package,
    pub state: String,
    pub pool_id: Option<Uuid>,
    pub lease_id: Option<Uuid>,
    pub lease_until: Option<u64>,
    pub actor_id: Option<String>,
    pub realm: Option<String>,
    pub revision: u64,
    pub deployment: Option<Deployment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application: Option<Application>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Application {
    #[serde(default)]
    pub signed_profile: Option<String>,
    #[serde(default)]
    pub generate_peer_acl: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, Uuid>,
}

pub struct ApplicationService {
    pub id: Uuid,
    pub artifact: Artifact,
    pub dependencies: BTreeMap<String, Uuid>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Operation {
    pub id: Uuid,
    pub service_id: Uuid,
    pub revision: u64,
    pub action: Action,
    pub phase: Phase,
    pub detail: String,
    pub needs_realm: bool,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        let connection = Connection::open(path)?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS invitations (
                 token_hash TEXT PRIMARY KEY, name TEXT NOT NULL, expires INTEGER NOT NULL,
                 csr TEXT, response TEXT
             );
             CREATE TABLE IF NOT EXISTS pools (
                 id TEXT PRIMARY KEY, name TEXT NOT NULL, certificate_hash TEXT NOT NULL UNIQUE,
                 enabled INTEGER NOT NULL DEFAULT 0, capacity TEXT NOT NULL, last_seen INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS services (id TEXT PRIMARY KEY, document TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS operations (
                 id TEXT PRIMARY KEY, service_id TEXT NOT NULL REFERENCES services(id),
                 document TEXT NOT NULL, task TEXT
             );
             CREATE INDEX IF NOT EXISTS operations_by_service ON operations(service_id);
             CREATE TABLE IF NOT EXISTS package_publishers (
                 id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, origin TEXT NOT NULL UNIQUE,
                 public_key TEXT NOT NULL, key_id TEXT NOT NULL, password TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS service_credentials (
                 service_id TEXT PRIMARY KEY REFERENCES services(id), key_seed BLOB,
                 realm_client TEXT, owner_invite TEXT
             );
             CREATE TABLE IF NOT EXISTS requests (
                 request_key TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, result TEXT NOT NULL
             );",
        )?;
        Ok(Self(Mutex::new(connection)))
    }

    fn tx<T>(&self, run: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut connection = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("database lock failed"))?;
        let tx = connection.transaction()?;
        let value = run(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    pub fn invite(&self, name: &str, hash: &str) -> Result<()> {
        self.tx(|tx| {
            tx.execute(
                "INSERT INTO invitations (token_hash,name,expires) VALUES (?1,?2,?3)",
                params![hash, name, now() + 600],
            )?;
            Ok(())
        })
    }

    pub fn enroll(
        &self,
        token_hash: &str,
        csr: &str,
        capacity: &Capacity,
        issue: impl FnOnce(Uuid) -> Result<(String, String)>,
    ) -> Result<crate::protocol::Enrollment> {
        self.tx(|tx| {
            let (name, expires, existing_csr, response): (String, u64, Option<String>, Option<String>) = tx.query_row(
                "SELECT name,expires,csr,response FROM invitations WHERE token_hash=?1",
                [token_hash], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            ).optional()?.context("invalid invitation")?;
            ensure!(expires > now(), "invitation has expired");
            if let Some(response) = response {
                ensure!(existing_csr.as_deref() == Some(csr), "invitation has already been used");
                return Ok(serde_json::from_str(&response)?);
            }
            let id = Uuid::new_v4();
            let (certificate, certificate_hash) = issue(id)?;
            let enrollment = crate::protocol::Enrollment { pool_id: id, certificate };
            tx.execute("INSERT INTO pools (id,name,certificate_hash,capacity,last_seen) VALUES (?1,?2,?3,?4,0)",
                params![id.to_string(), name, certificate_hash, serde_json::to_string(capacity)?])?;
            tx.execute("UPDATE invitations SET csr=?2,response=?3 WHERE token_hash=?1",
                params![token_hash, csr, serde_json::to_string(&enrollment)?])?;
            Ok(enrollment)
        })
    }

    pub fn pools(&self) -> Result<Vec<Pool>> {
        self.tx(|tx| {
            let mut query = tx
                .prepare("SELECT id,name,enabled,capacity,last_seen FROM pools ORDER BY name,id")?;
            let rows = query.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, u64>(4)?,
                ))
            })?;
            rows.map(|row| {
                let (id, name, enabled, capacity, last_seen) = row?;
                Ok(Pool {
                    id: id.parse()?,
                    name,
                    enabled,
                    online: recent(last_seen),
                    capacity: serde_json::from_str(&capacity)?,
                })
            })
            .collect()
        })
    }

    pub fn enable_pool(&self, id: Uuid, enabled: bool) -> Result<()> {
        self.tx(|tx| {
            ensure!(
                tx.execute(
                    "UPDATE pools SET enabled=?2 WHERE id=?1",
                    params![id.to_string(), enabled]
                )? == 1,
                "unknown resource pool"
            );
            Ok(())
        })
    }

    pub fn add_publisher(&self, publisher: &Publisher) -> Result<()> {
        self.tx(|tx| {
            let entry = &publisher.summary;
            tx.execute(
                "INSERT INTO package_publishers VALUES (?1,?2,?3,?4,?5,?6)",
                params![
                    entry.id.to_string(),
                    entry.name,
                    entry.url.as_str(),
                    publisher.public_key,
                    entry.key_id,
                    publisher.password
                ],
            )
            .context("could not add Publisher; its name or URL may already be registered")?;
            Ok(())
        })
    }

    pub fn publishers(&self) -> Result<Vec<PublisherSummary>> {
        self.tx(|tx| {
            let mut query =
                tx.prepare("SELECT id,name,origin,key_id FROM package_publishers ORDER BY name")?;
            let rows = query.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get(1)?,
                    row.get::<_, String>(2)?,
                    row.get(3)?,
                ))
            })?;
            rows.map(|row| {
                let (id, name, url, key_id) = row?;
                Ok(PublisherSummary {
                    id: id.parse()?,
                    name,
                    url: url.parse()?,
                    key_id,
                })
            })
            .collect()
        })
    }

    pub fn publisher(&self, id: Uuid) -> Result<Publisher> {
        self.tx(|tx| {
            let (name, url, key_id, public_key, password): (String, String, String, String, String) =
                tx.query_row("SELECT name,origin,key_id,public_key,password FROM package_publishers WHERE id=?1",
                    [id.to_string()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))
                    .optional()?.context("unknown actr publisher")?;
            Ok(Publisher {
                summary: PublisherSummary { id, name, url: url.parse()?, key_id },
                public_key, password,
            })
        })
    }

    pub fn prepared(&self, key: &str, fingerprint: &str) -> Result<Option<Service>> {
        self.tx(|tx| {
            request(tx, key, fingerprint)?
                .map(|id| load_service(tx, id.parse()?))
                .transpose()
        })
    }

    pub fn prepare(
        &self,
        package: Package,
        name: String,
        key: &str,
        fingerprint: &str,
    ) -> Result<Service> {
        self.tx(|tx| {
            if let Some(id) = request(tx, key, fingerprint)? {
                return load_service(tx, id.parse()?);
            }
            let service = insert_service(tx, package, name)?;
            remember(tx, key, fingerprint, service.id)?;
            Ok(service)
        })
    }

    pub fn attach_front(
        &self,
        id: Uuid,
        publisher: Uuid,
        service_digest: &str,
        front: Artifact,
    ) -> Result<Service> {
        self.tx(|tx| {
            let mut service = load_service(tx, id)?;
            ensure!(
                service.state == "available"
                    && service.package.publisher_id == Some(publisher)
                    && service.package.service.sha256 == service_digest,
                "Service is no longer available for Front selection"
            );
            service.package.front = Some(front);
            save_service(tx, &service)?;
            Ok(service)
        })
    }

    pub fn services(&self) -> Result<Vec<Service>> {
        self.tx(|tx| {
            let mut query = tx.prepare("SELECT document FROM services ORDER BY rowid DESC")?;
            let rows = query.query_map([], |row| row.get::<_, String>(0))?;
            rows.map(|row| {
                let mut service = serde_json::from_str(&row?)?;
                expire(&mut service);
                Ok(service)
            })
            .collect()
        })
    }

    pub fn reserve(&self, id: Uuid, pool: Uuid) -> Result<Service> {
        self.tx(|tx| {
            let mut service = load_service(tx, id)?;
            ensure!(
                service.deployment.is_none() && service.state == "available",
                "Service is not available"
            );
            check_pool(tx, pool, &service)?;
            service.state = "reserved".into();
            service.pool_id = Some(pool);
            service.lease_id = Some(Uuid::new_v4());
            service.lease_until = Some(now() + LEASE_SECONDS);
            save_service(tx, &service)?;
            Ok(service)
        })
    }

    pub fn alter_lease(&self, id: Uuid, lease: Uuid, renew: bool) -> Result<Service> {
        self.tx(|tx| {
            let mut service = load_service(tx, id)?;
            ensure!(
                service.state == "reserved" && service.lease_id == Some(lease),
                "lease has expired or does not match"
            );
            if renew {
                service.lease_until = Some(now() + LEASE_SECONDS);
            } else {
                service.state = "available".into();
                service.pool_id = None;
                service.lease_id = None;
                service.lease_until = None;
            }
            save_service(tx, &service)?;
            Ok(service)
        })
    }

    pub fn initialize(
        &self,
        id: Uuid,
        lease: Uuid,
        request_key: &str,
        domain: &str,
        open: bool,
    ) -> Result<Operation> {
        self.tx(|tx| {
            let fingerprint = format!("initialize:{id}:{lease}:{open}");
            if let Some(id) = request(tx, request_key, &fingerprint)? {
                return load_operation(tx, id.parse()?);
            }
            let mut service = load_service(tx, id)?;
            ensure!(
                service.state == "reserved" && service.lease_id == Some(lease),
                "lease has expired or does not match"
            );
            let prefix = if service.package.publisher_id.is_some() {
                "service"
            } else {
                "echo"
            };
            let operation = initialize_service(tx, &mut service, prefix, domain, open)?;
            remember(tx, request_key, &fingerprint, operation.id)?;
            Ok(operation)
        })
    }

    pub fn published_deployment(&self, key: &str, fingerprint: &str) -> Result<Option<Operation>> {
        self.tx(|tx| {
            request(tx, key, fingerprint)?
                .map(|id| load_operation(tx, id.parse()?))
                .transpose()
        })
    }

    pub fn deploy_published(
        &self,
        package: Package,
        input: &crate::protocol::StartPublished,
        key: &str,
        fingerprint: &str,
        domain: &str,
    ) -> Result<Operation> {
        self.tx(|tx| {
            if let Some(id) = request(tx, key, fingerprint)? {
                return load_operation(tx, id.parse()?);
            }
            let mut service = insert_service(tx, package, input.name.clone())?;
            service.pool_id = Some(input.pool_id);
            let operation = initialize_service(tx, &mut service, "service", domain, input.open)?;
            remember(tx, key, fingerprint, operation.id)?;
            Ok(operation)
        })
    }

    pub fn provisioning(&self) -> Result<Vec<(Service, Operation)>> {
        self.tx(|tx| {
            let mut query =
                tx.prepare("SELECT document FROM operations WHERE task IS NULL ORDER BY rowid")?;
            let rows = query.query_map([], |row| row.get::<_, String>(0))?;
            let mut pending = Vec::new();
            for row in rows {
                let operation: Operation = serde_json::from_str(&row?)?;
                if operation.needs_realm && operation.phase == Phase::Queued {
                    pending.push((load_service(tx, operation.service_id)?, operation));
                }
            }
            Ok(pending)
        })
    }

    pub fn launch_application(
        &self,
        input: &crate::protocol::DispatchApplication,
        services: Vec<ApplicationService>,
        fingerprint: &str,
        realm: &str,
        open: bool,
    ) -> Result<Operation> {
        let key = format!("application:{}", input.operation_id);
        self.tx(|tx| {
            if let Some(id) = request(tx, &key, fingerprint)? {
                return load_operation(tx, id.parse()?);
            }
            let mut primary = None;
            for placement in services {
                let mut service = load_service(tx, placement.id)?;
                ensure!(
                    service.state == "available" && service.deployment.is_none(),
                    "select an available prepared Service"
                );
                ensure!(
                    service.package.service.sha256 == placement.artifact.sha256
                        && service.package.service.actor_type == placement.artifact.actor_type,
                    "prepared Service does not match the current template"
                );
                service.package.front = None;
                service.pool_id = Some(input.pool_id);
                service.application = Some(Application {
                    signed_profile: Some(input.realm_profile.clone()),
                    generate_peer_acl: true,
                    dependencies: placement.dependencies,
                });
                check_pool(tx, input.pool_id, &service)?;
                service.realm = Some(realm.to_owned());
                let operation_id = if service.id == input.service_id {
                    input.operation_id
                } else {
                    Uuid::new_v4()
                };
                let operation = schedule_initialization(tx, &mut service, operation_id, open)?;
                if service.id == input.service_id {
                    primary = Some(operation);
                }
            }
            let primary = primary.context("application has no primary prepared Service")?;
            remember(tx, &key, fingerprint, primary.id)?;
            Ok(primary)
        })
    }

    pub fn dependency_bindings(
        &self,
        service: &Service,
    ) -> Result<Option<BTreeMap<String, actr_protocol::managed_egress::ManagedActrBinding>>> {
        self.tx(|tx| {
            let mut bindings = BTreeMap::new();
            if let Some(app) = &service.application {
                for (alias, id) in &app.dependencies {
                    let target = load_service(tx, *id)?;
                    ensure!(
                        target.realm == service.realm,
                        "dependency is in another Realm"
                    );
                    let Some(actor) = target.actor_id.filter(|_| target.state == "running") else {
                        return Ok(None);
                    };
                    bindings.insert(
                        alias.clone(),
                        actr_protocol::managed_egress::ManagedActrBinding {
                            target: actor,
                            package_sha256: target.package.service.sha256,
                            actr_type: target.package.service.actor_type,
                        },
                    );
                }
            }
            Ok(Some(bindings))
        })
    }

    pub fn provisioned(
        &self,
        mut operation: Operation,
        deployment: Deployment,
        realm_client: Option<actr_protocol::realm_membership::RealmClientKeyFile>,
    ) -> Result<()> {
        self.tx(|tx| {
            let mut service = load_service(tx, operation.service_id)?;
            ensure!(
                service.revision == operation.revision,
                "stale provisioning operation"
            );
            let credentials = realm_client
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            tx.execute(
                "UPDATE service_credentials SET realm_client=?2 WHERE service_id=?1",
                params![service.id.to_string(), credentials],
            )?;
            service.deployment = Some(deployment);
            operation.needs_realm = false;
            operation.phase = Phase::WaitingForAgent;
            operation.detail = "Realm Profile verified; waiting for the assigned Agent".into();
            save_service(tx, &service)?;
            queue(tx, &service, &operation)
        })
    }

    pub fn service_key(&self, id: Uuid) -> Result<ed25519_dalek::SigningKey> {
        self.tx(|tx| {
            let key: Vec<u8> = tx.query_row(
                "SELECT key_seed FROM service_credentials WHERE service_id=?1",
                [id.to_string()],
                |row| row.get(0),
            )?;
            let key: [u8; 32] = key
                .try_into()
                .map_err(|_| anyhow::anyhow!("invalid stored Service key"))?;
            Ok(ed25519_dalek::SigningKey::from_bytes(&key))
        })
    }

    pub fn record_owner_invite(&self, id: Uuid, invite: &str) -> Result<()> {
        self.tx(|tx| {
            tx.execute("UPDATE service_credentials SET owner_invite=COALESCE(owner_invite, ?2) WHERE service_id=?1",
                params![id.to_string(), invite])?;
            Ok(())
        })
    }

    pub fn owner_invite(&self, id: Uuid) -> Result<Option<String>> {
        self.tx(|tx| {
            Ok(tx
                .query_row(
                    "SELECT owner_invite FROM service_credentials WHERE service_id=?1",
                    [id.to_string()],
                    |row| row.get(0),
                )
                .optional()?
                .flatten())
        })
    }

    pub fn provisioning_failed(&self, mut operation: Operation, detail: String) -> Result<()> {
        self.tx(|tx| {
            let mut service = load_service(tx, operation.service_id)?;
            ensure!(
                service.revision == operation.revision,
                "stale provisioning failure"
            );
            service.state = "failed".into();
            operation.phase = Phase::Failed;
            // Keep the Realm policy for a retry; the error is rendered separately.
            operation.detail = format!("{}\n{detail}", operation.detail);
            save_service(tx, &service)?;
            save_operation(tx, &operation)
        })
    }

    pub fn action(&self, id: Uuid, action: Action, key: &str) -> Result<Operation> {
        self.tx(|tx| {
            let fingerprint = format!("{action:?}:{id}");
            if let Some(id) = request(tx, key, &fingerprint)? {
                return load_operation(tx, id.parse()?);
            }
            let mut service = load_service(tx, id)?;
            ensure!(matches!(service.state.as_str(), "running" | "stopped" | "failed"), "Service has no completed deployment action");
            if service.deployment.is_none() {
                ensure!(service.state == "failed" && action == Action::Start, "Service has not been provisioned");
                let prior: String = tx.query_row(
                    "SELECT document FROM operations WHERE service_id=?1 ORDER BY rowid DESC LIMIT 1",
                    [id.to_string()], |row| row.get(0),
                )?;
                let previous: Operation = serde_json::from_str(&prior)?;
                let mut operation = begin_operation(tx, &mut service, action)?;
                operation.needs_realm = true;
                operation.detail = previous.detail.lines().next().unwrap_or("open").into();
                save_operation(tx, &operation)?;
                remember(tx, key, &fingerprint, operation.id)?;
                return Ok(operation);
            }
            let operation = begin_operation(tx, &mut service, action)?;
            queue(tx, &service, &operation)?;
            remember(tx, key, &fingerprint, operation.id)?;
            Ok(operation)
        })
    }

    pub fn operations(&self) -> Result<Vec<Operation>> {
        self.tx(|tx| {
            let mut query = tx.prepare("SELECT document FROM operations ORDER BY rowid DESC")?;
            let rows = query.query_map([], |row| row.get::<_, String>(0))?;
            rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
        })
    }

    pub fn service(&self, id: Uuid) -> Result<Service> {
        self.tx(|tx| load_service(tx, id))
    }

    pub fn operation(&self, id: Uuid) -> Result<Operation> {
        self.tx(|tx| load_operation(tx, id))
    }

    pub fn poll(
        &self,
        pool: Uuid,
        certificate: &str,
        capacity: &Capacity,
        reports: &[Report],
        busy: bool,
    ) -> Result<Option<Task>> {
        self.tx(|tx| {
            let (enabled, prior): (bool, String) = tx
                .query_row(
                    "SELECT enabled,capacity FROM pools WHERE id=?1 AND certificate_hash=?2",
                    params![pool.to_string(), certificate],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?
                .context("Agent certificate is not registered for this resource pool")?;
            let prior: Capacity = serde_json::from_str(&prior)?;
            ensure!(
                prior.backend == capacity.backend,
                "resource pool backend changed"
            );
            tx.execute(
                "UPDATE pools SET capacity=?2,last_seen=?3 WHERE id=?1",
                params![pool.to_string(), serde_json::to_string(capacity)?, now()],
            )?;
            for report in reports {
                apply_report(tx, pool, report)?;
            }
            if busy {
                return Ok(None);
            }
            let mut query = tx.prepare(
                "SELECT document,task FROM operations WHERE task IS NOT NULL ORDER BY rowid",
            )?;
            let rows = query.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (document, task) = row?;
                let mut operation: Operation = serde_json::from_str(&document)?;
                if !matches!(
                    operation.phase,
                    Phase::Queued | Phase::WaitingForAgent | Phase::Running
                ) {
                    continue;
                }
                let task: Task = serde_json::from_str(&task)?;
                if task.pool_id == pool
                    && (enabled
                        || load_service(tx, task.service_id)?.actor_id.is_some()
                        || task.action == Action::Delete)
                {
                    operation.phase = Phase::Running;
                    save_operation(tx, &operation)?;
                    return Ok(Some(task));
                }
            }
            Ok(None)
        })
    }

    pub fn pending_retirement(&self) -> Result<Vec<(Service, Operation)>> {
        self.tx(|tx| {
            let mut query = tx.prepare("SELECT document FROM operations ORDER BY rowid")?;
            let rows = query.query_map([], |row| row.get::<_, String>(0))?;
            let mut pending = Vec::new();
            for row in rows {
                let operation: Operation = serde_json::from_str(&row?)?;
                if operation.action == Action::Delete && operation.phase == Phase::Running {
                    let service = load_service(tx, operation.service_id)?;
                    if service.state == "retiring" {
                        pending.push((service, operation));
                    }
                }
            }
            Ok(pending)
        })
    }

    pub fn retired(&self, mut operation: Operation) -> Result<()> {
        self.tx(|tx| {
            let mut service = load_service(tx, operation.service_id)?;
            ensure!(
                service.revision == operation.revision && service.state == "retiring",
                "stale retirement operation"
            );
            service.state = "deleted".into();
            tx.execute(
                "DELETE FROM service_credentials WHERE service_id=?1",
                [service.id.to_string()],
            )?;
            operation.phase = Phase::Succeeded;
            operation.detail = "Service data reclaimed and Realm retired".into();
            save_service(tx, &service)?;
            save_operation(tx, &operation)
        })
    }
}

fn recent(last_seen: u64) -> bool {
    last_seen != 0 && now().saturating_sub(last_seen) <= POOL_TIMEOUT_SECONDS
}

fn check_pool(tx: &Transaction<'_>, pool: Uuid, selected: &Service) -> Result<()> {
    let (enabled, capacity, last_seen): (bool, String, u64) = tx
        .query_row(
            "SELECT enabled,capacity,last_seen FROM pools WHERE id=?1",
            [pool.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .context("unknown resource pool")?;
    let capacity: Capacity = serde_json::from_str(&capacity)?;
    ensure!(
        enabled && recent(last_seen),
        "resource pool is disabled or offline"
    );
    ensure!(
        capacity.profiles.contains(&selected.package.profile),
        "resource pool does not support the Workload Profile"
    );
    if capacity.backend == crate::protocol::Backend::Kubernetes {
        ensure!(
            capacity.storage_class.is_some(),
            "resource pool has no configured StorageClass"
        );
    }
    let mut query = tx.prepare("SELECT document FROM services WHERE id <> ?1")?;
    let rows = query.query_map([selected.id.to_string()], |row| row.get::<_, String>(0))?;
    let budget = |service: &Service| {
        service.deployment.as_ref().map_or_else(
            || Resources::for_profile(&service.package.profile),
            Resources::from_deployment,
        )
    };
    let mut allocated = budget(selected);
    for row in rows {
        let mut service = serde_json::from_str(&row?)?;
        expire(&mut service);
        if service.pool_id == Some(pool) && service.state != "deleted" {
            allocated.reserve(budget(&service));
        }
    }
    ensure!(
        allocated.fits(&capacity),
        "resource pool has no unreserved Service capacity"
    );
    Ok(())
}

fn request(tx: &Transaction<'_>, key: &str, fingerprint: &str) -> Result<Option<String>> {
    let stored: Option<(String, String)> = tx
        .query_row(
            "SELECT fingerprint,result FROM requests WHERE request_key=?1",
            [key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((prior, result)) = stored {
        ensure!(
            prior == fingerprint,
            "idempotency key was used for a different request"
        );
        return Ok(Some(result));
    }
    Ok(None)
}

fn insert_service(tx: &Transaction<'_>, package: Package, name: String) -> Result<Service> {
    let service = Service {
        id: Uuid::new_v4(),
        name,
        package,
        state: "available".into(),
        pool_id: None,
        lease_id: None,
        lease_until: None,
        actor_id: None,
        realm: None,
        revision: 0,
        deployment: None,
        application: None,
    };
    tx.execute(
        "INSERT INTO services VALUES (?1,?2)",
        params![service.id.to_string(), serde_json::to_string(&service)?],
    )?;
    Ok(service)
}

fn initialize_service(
    tx: &Transaction<'_>,
    service: &mut Service,
    prefix: &str,
    domain: &str,
    open: bool,
) -> Result<Operation> {
    ensure!(
        service.package.front.is_some(),
        "select a matching Front before initialization"
    );
    check_pool(
        tx,
        service.pool_id.context("Service has no resource pool")?,
        service,
    )?;
    service.realm = Some(format!("{prefix}-{}@{domain}", service.id.simple()));
    schedule_initialization(tx, service, Uuid::new_v4(), open)
}

fn schedule_initialization(
    tx: &Transaction<'_>,
    service: &mut Service,
    operation_id: Uuid,
    open: bool,
) -> Result<Operation> {
    service.lease_id = None;
    service.lease_until = None;
    let mut operation = begin_operation_with_id(tx, service, Action::Start, operation_id)?;
    let mut seed = [0u8; 32];
    seed[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    seed[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    tx.execute(
        "INSERT INTO service_credentials (service_id,key_seed) VALUES (?1,?2)",
        params![service.id.to_string(), seed.as_slice()],
    )?;
    operation.needs_realm = true;
    operation.detail = if open { "open" } else { "invite-only" }.into();
    save_operation(tx, &operation)?;
    Ok(operation)
}

fn remember(tx: &Transaction<'_>, key: &str, fingerprint: &str, id: Uuid) -> Result<()> {
    tx.execute(
        "INSERT INTO requests VALUES (?1,?2,?3)",
        params![key, fingerprint, id.to_string()],
    )?;
    Ok(())
}

fn load_service(tx: &Transaction<'_>, id: Uuid) -> Result<Service> {
    let raw: String = tx
        .query_row(
            "SELECT document FROM services WHERE id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()?
        .context("unknown Service")?;
    let mut service = serde_json::from_str(&raw)?;
    expire(&mut service);
    Ok(service)
}

fn expire(service: &mut Service) {
    if service
        .lease_until
        .is_some_and(|deadline| deadline <= now())
        && service.state == "reserved"
    {
        service.state = "available".into();
        service.pool_id = None;
        service.lease_id = None;
        service.lease_until = None;
    }
}

fn save_service(tx: &Transaction<'_>, service: &Service) -> Result<()> {
    tx.execute(
        "UPDATE services SET document=?2 WHERE id=?1",
        params![service.id.to_string(), serde_json::to_string(service)?],
    )?;
    Ok(())
}

fn load_operation(tx: &Transaction<'_>, id: Uuid) -> Result<Operation> {
    let raw: String = tx
        .query_row(
            "SELECT document FROM operations WHERE id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()?
        .context("unknown Operation")?;
    Ok(serde_json::from_str(&raw)?)
}

fn save_operation(tx: &Transaction<'_>, operation: &Operation) -> Result<()> {
    tx.execute(
        "UPDATE operations SET document=?2 WHERE id=?1",
        params![operation.id.to_string(), serde_json::to_string(operation)?],
    )?;
    Ok(())
}

fn begin_operation(
    tx: &Transaction<'_>,
    service: &mut Service,
    action: Action,
) -> Result<Operation> {
    begin_operation_with_id(tx, service, action, Uuid::new_v4())
}

fn begin_operation_with_id(
    tx: &Transaction<'_>,
    service: &mut Service,
    action: Action,
    id: Uuid,
) -> Result<Operation> {
    service.revision += 1;
    service.state = "pending".into();
    let operation = Operation {
        id,
        service_id: service.id,
        revision: service.revision,
        action,
        phase: Phase::Queued,
        detail: String::new(),
        needs_realm: false,
    };
    save_service(tx, service)?;
    tx.execute(
        "INSERT INTO operations (id,service_id,document) VALUES (?1,?2,?3)",
        params![
            operation.id.to_string(),
            service.id.to_string(),
            serde_json::to_string(&operation)?
        ],
    )?;
    Ok(operation)
}

fn queue(tx: &Transaction<'_>, service: &Service, operation: &Operation) -> Result<()> {
    let realm_client: Option<String> = tx.query_row(
        "SELECT realm_client FROM service_credentials WHERE service_id=?1",
        [service.id.to_string()],
        |row| row.get(0),
    )?;
    let task = Task {
        operation_id: operation.id,
        pool_id: service.pool_id.context("Service has no resource pool")?,
        service_id: service.id,
        revision: service.revision,
        action: operation.action,
        deployment: service
            .deployment
            .clone()
            .context("Service has no deployment")?,
        realm_client: realm_client
            .map(|value| serde_json::from_str(&value))
            .transpose()?,
    };
    tx.execute(
        "UPDATE operations SET document=?2,task=?3 WHERE id=?1",
        params![
            operation.id.to_string(),
            serde_json::to_string(operation)?,
            serde_json::to_string(&task)?
        ],
    )?;
    Ok(())
}

fn apply_report(tx: &Transaction<'_>, pool: Uuid, report: &Report) -> Result<()> {
    let mut operation = load_operation(tx, report.operation_id)?;
    let mut service = load_service(tx, report.service_id)?;
    ensure!(
        operation.service_id == service.id
            && service.pool_id == Some(pool)
            && operation.revision == report.revision,
        "Agent report does not match the assigned task"
    );
    if service.revision != report.revision
        || matches!(operation.phase, Phase::Succeeded | Phase::Failed)
        || service.state == "retiring"
    {
        return Ok(());
    }
    ensure!(
        matches!(
            report.phase,
            Phase::Succeeded | Phase::Failed | Phase::Running
        ),
        "invalid operation report phase"
    );
    if report.phase == Phase::Succeeded
        && matches!(operation.action, Action::Start | Action::Restart)
    {
        ensure!(
            report.actor_id.is_some(),
            "running Service report has no ActorId"
        );
    }
    if let Some(actor_id) = &report.actor_id {
        let reported = actr_protocol::ActrId::from_string_repr(actor_id)?;
        ensure!(
            service.realm.as_deref() == Some(reported.realm.as_str()),
            "Agent reported an ActorId from another Realm"
        );
        ensure!(
            service
                .actor_id
                .as_ref()
                .is_none_or(|existing| existing == actor_id),
            "Agent reported a different ActorId"
        );
        service.actor_id = Some(actor_id.clone());
    }
    ensure!(
        report.detail.len() <= 4096,
        "Agent report exceeds detail size limit"
    );
    operation.detail = report.detail.clone();
    operation.phase = report.phase;
    if matches!(report.phase, Phase::Failed | Phase::Succeeded) {
        tx.execute(
            "UPDATE operations SET task=NULL WHERE id=?1",
            [operation.id.to_string()],
        )?;
    }
    if report.phase == Phase::Failed {
        service.state = "failed".into();
    } else if report.phase == Phase::Succeeded {
        service.state = match operation.action {
            Action::Start | Action::Restart => "running",
            Action::Stop => "stopped",
            Action::Delete if realm_has_other_services(tx, &service)? => {
                tx.execute(
                    "DELETE FROM service_credentials WHERE service_id=?1",
                    [service.id.to_string()],
                )?;
                operation.detail = "Service resources cleared".into();
                "deleted"
            }
            Action::Delete => {
                operation.phase = Phase::Running;
                operation.detail = "Service resources cleared; retiring Realm".into();
                "retiring"
            }
        }
        .into();
    }
    save_service(tx, &service)?;
    save_operation(tx, &operation)
}

fn realm_has_other_services(tx: &Transaction<'_>, service: &Service) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM services WHERE id != ?1
                AND json_extract(document, '$.realm') = ?2
                AND json_extract(document, '$.state') != 'deleted'
        )",
        params![service.id.to_string(), service.realm],
        |row| row.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Artifact, Backend, StartPublished};

    #[test]
    fn mixed_profiles_share_the_pool_budget() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::open(&directory.path().join("asp.db"))?;
        let pool_id = Uuid::new_v4();
        let capacity = Capacity {
            backend: Backend::Kubernetes,
            architecture: "x86_64".into(),
            cpu_millis: 4000,
            memory_bytes: 4 * 1024 * 1024 * 1024,
            storage_bytes: 10 * 1024 * 1024 * 1024,
            profiles: vec!["actr.native/1".into(), "actr.container/1".into()],
            storage_class: Some("test".into()),
            kubernetes: None,
        };
        let package = |profile: &str| Package {
            name: profile.into(),
            profile: profile.into(),
            service: Artifact {
                sha256: "a".repeat(64),
                actor_type: "publisher.example/service@1.0.0".into(),
                public_key: String::new(),
                key_id: String::new(),
            },
            front: None,
            publisher_id: None,
        };
        store.tx(|tx| {
            tx.execute(
                "INSERT INTO pools VALUES (?1,'Test pool','test-certificate',1,?2,?3)",
                params![
                    pool_id.to_string(),
                    serde_json::to_string(&capacity)?,
                    now()
                ],
            )?;
            let container = insert_service(tx, package("actr.container/1"), "OCI".into())?;
            check_pool(tx, pool_id, &container)?;
            let mut native = insert_service(tx, package("actr.native/1"), "Native".into())?;
            native.pool_id = Some(pool_id);
            native.state = "reserved".into();
            save_service(tx, &native)?;
            assert!(check_pool(tx, pool_id, &container).is_err());

            native.lease_until = Some(0);
            save_service(tx, &native)?;
            check_pool(tx, pool_id, &container)
        })
    }

    #[test]
    fn publisher_deployment_records_one_operation_and_rolls_back_an_invalid_pool() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("asp.db"))?;
        let service = Artifact {
            sha256: "a".repeat(64),
            actor_type: "publisher.example/service@1.0.0".into(),
            public_key: String::new(),
            key_id: String::new(),
        };
        let front = Artifact {
            sha256: "b".repeat(64),
            actor_type: "publisher.example/front@1.0.0".into(),
            ..service.clone()
        };
        let input = StartPublished {
            request_id: Uuid::new_v4(),
            name: "Published service".into(),
            pool_id: Uuid::new_v4(),
            service_digest: service.sha256.clone(),
            front_digest: front.sha256.clone(),
            open: false,
        };
        let package = Package {
            name: service.actor_type.clone(),
            profile: "actr.component/1".into(),
            service,
            front: Some(front),
            publisher_id: None,
        };
        let key = input.request_id.to_string();
        let fingerprint = serde_json::to_string(&input)?;
        assert!(
            store
                .deploy_published(package.clone(), &input, &key, &fingerprint, "afp.example")
                .is_err()
        );
        assert!(store.services()?.is_empty());
        assert!(store.published_deployment(&key, &fingerprint)?.is_none());

        let capacity = Capacity {
            backend: Backend::Vm,
            architecture: "amd64".into(),
            cpu_millis: 250,
            memory_bytes: 128 * 1024 * 1024,
            storage_bytes: 1024 * 1024 * 1024,
            profiles: vec![package.profile.clone()],
            storage_class: None,
            kubernetes: None,
        };
        store.tx(|tx| {
            tx.execute(
                "INSERT INTO pools VALUES (?1,'Test VM','test-certificate',1,?2,?3)",
                params![
                    input.pool_id.to_string(),
                    serde_json::to_string(&capacity)?,
                    now()
                ],
            )?;
            Ok(())
        })?;
        let first =
            store.deploy_published(package.clone(), &input, &key, &fingerprint, "afp.example")?;
        let retry = store.deploy_published(package, &input, &key, &fingerprint, "afp.example")?;
        assert_eq!(retry.id, first.id);
        assert_eq!(retry.service_id, first.service_id);
        assert_eq!(store.services()?.len(), 1);
        assert_eq!(store.operations()?.len(), 1);
        assert!(
            store
                .published_deployment(&key, "other deployment")
                .is_err()
        );
        let deployed = store.service(first.service_id)?;
        assert_eq!(deployed.pool_id, Some(input.pool_id));
        assert_eq!(
            deployed.realm.as_deref(),
            Some(format!("service-{}@afp.example", deployed.id.simple()).as_str())
        );
        Ok(())
    }
}
