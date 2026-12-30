//! Unified local Service Manager combining `LifecycleService`,
//! `LocalRealmStore`, `LocalEmbeddedSignaling`, `WorkspaceBroker`, and
//! `InMemorySessionService` for the Actrium v1 local vertical slice.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use actr_pack::{ActrPackageManifest, WorkspaceAccess};
use actrium_core::session::{
    AttachRequest, AuthorizeAttach as AttachAuthorization, AuthorizeAttachDecision, DetachRequest,
    MemberRole, PrivacyState, ProgramRelease, Runtime, VerifiedChannel,
};
use async_trait::async_trait;
use thiserror::Error;
use uuid::Uuid;

use crate::{
    AttachOutcome, AttachQuotaContext, AttachmentPolicy, AuthorizeAttach, AuthorizeRequest,
    AuthorizeTakeover, CreateInstanceRequest, FileSnapshotKeyStore, GuestWorkspaceContext,
    ImportOutcome, ImportSnapshotRequest, InMemorySessionService, InstanceTombstone,
    LifecycleError, LifecycleService, LifecycleState, LocalEmbeddedSignaling, LocalKeyStore,
    LocalRealmError, LocalRealmStore, MembershipProvider, OfflineExportManifest, Principal,
    PrivacyContext, PrivacyDecision, PrivacyPolicy, QuotaDecision, RequestAuthorizationDecision,
    RequestContext, RequestQuotaContext, ResourceQuota, RestoreOutcome, ServiceConfig,
    ServiceInstance, ServicePolicies, SessionError, SnapshotError, SnapshotManager,
    SnapshotManifest, SnapshotQuota, TakeoverContext, WorkspaceBroker, WorkspaceError,
};

const DEFAULT_CREDENTIAL_TTL_SECS: u64 = 3600;
const DEFAULT_WORKSPACE_LEASE_TTL_SECS: u64 = 300;

#[derive(Debug, Error)]
pub enum LocalManagerError {
    #[error("lifecycle error: {0}")]
    Lifecycle(#[from] LifecycleError),
    #[error("local Realm error: {0}")]
    LocalRealm(#[from] LocalRealmError),
    #[error("Workspace error: {0}")]
    Workspace(#[from] WorkspaceError),
    #[error("session error: {0}")]
    Session(#[from] SessionError),
    #[error("snapshot error: {0}")]
    Snapshot(#[from] SnapshotError),
    #[error("workload runtime error: {0}")]
    Workload(String),
    #[error("local manager lock poisoned")]
    LockPoisoned,
}

/// Launch specification handed to a [`LocalWorkloadRunner`] (such as
/// `actr-hyper`'s `WasmWorkloadV2`) when starting a local Service.
#[derive(Debug, Clone)]
pub struct LocalServiceLaunchSpec {
    pub actr_id: String,
    pub realm_name: String,
    pub program_release: ProgramRelease,
    pub service_package_digest: String,
    pub instance_dir: PathBuf,
    pub store_dir: PathBuf,
    /// Canonical host directory for WASI `/data` preopen, only populated when
    /// the Service holds a valid Workspace lease.
    pub workspace_dir: Option<(PathBuf, WorkspaceAccess)>,
}

/// Pluggable workload runtime executor (e.g., `actr-hyper` WASM Component Host).
#[async_trait]
pub trait LocalWorkloadRunner: Send + Sync {
    async fn start_workload(&self, spec: LocalServiceLaunchSpec) -> Result<(), String>;
    async fn stop_workload(&self, actr_id: &str) -> Result<(), String>;
}

/// No-op workload runner useful for tests and headless verification.
#[derive(Default)]
pub struct NoopWorkloadRunner {
    running: Mutex<HashMap<String, LocalServiceLaunchSpec>>,
}

impl NoopWorkloadRunner {
    pub fn is_running(&self, actr_id: &str) -> bool {
        self.running
            .lock()
            .is_ok_and(|guard| guard.contains_key(actr_id))
    }

    pub fn spec(&self, actr_id: &str) -> Option<LocalServiceLaunchSpec> {
        self.running
            .lock()
            .ok()
            .and_then(|guard| guard.get(actr_id).cloned())
    }
}

#[async_trait]
impl LocalWorkloadRunner for NoopWorkloadRunner {
    async fn start_workload(&self, spec: LocalServiceLaunchSpec) -> Result<(), String> {
        let mut guard = self
            .running
            .lock()
            .map_err(|_| "noop runner lock poisoned".to_owned())?;
        guard.insert(spec.actr_id.clone(), spec);
        Ok(())
    }

    async fn stop_workload(&self, actr_id: &str) -> Result<(), String> {
        let mut guard = self
            .running
            .lock()
            .map_err(|_| "noop runner lock poisoned".to_owned())?;
        guard.remove(actr_id);
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct CreateLocalInstanceRequest {
    pub idempotency_key: String,
    pub manifest: ActrPackageManifest,
    pub service_package_digest: String,
    pub front_package_digest: Option<String>,
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CreatedLocalInstance {
    pub instance: ServiceInstance,
    pub realm_id: String,
    pub realm_link: String,
}

/// Exact session compatibility parameters for starting a local Service.
#[derive(Debug, Clone)]
pub struct LocalSessionSpec {
    pub allowed_front_actr_types: BTreeSet<String>,
    pub package_digest: Vec<u8>,
    pub guest_digest: Vec<u8>,
    pub protocol_fingerprint: Vec<u8>,
    pub supported_runtimes: Vec<Runtime>,
    pub program_capabilities: BTreeSet<String>,
    pub routes: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone)]
pub enum LocalOpenOutcome {
    Running {
        instance: ServiceInstance,
        guest_workspace: Option<GuestWorkspaceContext>,
    },
    StoppedStartable {
        instance: ServiceInstance,
    },
    Suspended {
        instance: ServiceInstance,
    },
    Trashed {
        instance: ServiceInstance,
    },
}

struct RunningSessionState {
    service: Arc<InMemorySessionService>,
    channels: HashMap<String, (VerifiedChannel, u64)>,
}

/// Unified local Service Manager orchestrating durable lifecycle, local Realms,
/// Workspace leases, embedded loopback signaling, and Front–Service sessions.
pub struct LocalServiceManager {
    lifecycle: LifecycleService,
    realms: Arc<LocalRealmStore>,
    signaling: Arc<LocalEmbeddedSignaling>,
    workspaces: Arc<WorkspaceBroker>,
    snapshots: Arc<SnapshotManager>,
    key_store: Arc<dyn LocalKeyStore>,
    runner: Arc<dyn LocalWorkloadRunner>,
    sessions: Mutex<HashMap<String, RunningSessionState>>,
}

impl LocalServiceManager {
    pub fn open(
        root: impl Into<PathBuf>,
        key_store: Arc<dyn LocalKeyStore>,
        runner: Arc<dyn LocalWorkloadRunner>,
    ) -> Result<Self, LocalManagerError> {
        Self::open_with_installation_id(root, key_store, runner, None)
    }

    pub fn open_with_installation_id(
        root: impl Into<PathBuf>,
        key_store: Arc<dyn LocalKeyStore>,
        runner: Arc<dyn LocalWorkloadRunner>,
        preferred_installation_id: Option<String>,
    ) -> Result<Self, LocalManagerError> {
        let root = root.into();
        let lifecycle = LifecycleService::open(root.join("lifecycle"))?;
        let realms = Arc::new(LocalRealmStore::open_with_installation_id(
            root.join("realms"),
            key_store.clone(),
            preferred_installation_id,
        )?);
        let signaling = Arc::new(LocalEmbeddedSignaling::new(realms.clone()));
        let workspaces = Arc::new(WorkspaceBroker::open(root.join("workspace-broker"))?);
        let snapshot_keys = Arc::new(FileSnapshotKeyStore::open(root.join("snapshot-keys"))?);
        let snapshots = Arc::new(SnapshotManager::new(
            snapshot_keys,
            SnapshotQuota::default(),
        ));
        Ok(Self {
            lifecycle,
            realms,
            signaling,
            workspaces,
            snapshots,
            key_store,
            runner,
            sessions: Mutex::new(HashMap::new()),
        })
    }

    pub fn lifecycle(&self) -> &LifecycleService {
        &self.lifecycle
    }

    pub fn realms(&self) -> &LocalRealmStore {
        &self.realms
    }

    pub fn signaling(&self) -> &LocalEmbeddedSignaling {
        &self.signaling
    }

    pub fn workspaces(&self) -> &WorkspaceBroker {
        &self.workspaces
    }

    pub fn snapshots(&self) -> &SnapshotManager {
        &self.snapshots
    }

    /// Create a dual-key encrypted snapshot at a quiesced logical point.
    pub fn create_snapshot(&self, actr_id: &str) -> Result<SnapshotManifest, LocalManagerError> {
        Ok(self
            .snapshots
            .create_snapshot(&self.lifecycle, &self.workspaces, actr_id, || Ok(()))?)
    }

    /// Restore an instance from a committed snapshot via the six-gate validator.
    pub fn restore_snapshot(
        &self,
        actr_id: &str,
        snapshot_id: &str,
    ) -> Result<RestoreOutcome, LocalManagerError> {
        Ok(self.snapshots.restore_snapshot(
            &self.lifecycle,
            &self.workspaces,
            actr_id,
            snapshot_id,
        )?)
    }

    /// Import a snapshot across identities (upgrade, cross-Realm, or rebind)
    /// with explicit user confirmation and key re-wrapping.
    pub fn import_snapshot(
        &self,
        request: ImportSnapshotRequest,
    ) -> Result<ImportOutcome, LocalManagerError> {
        Ok(self
            .snapshots
            .import_snapshot(&self.lifecycle, &self.workspaces, request)?)
    }

    /// Host-driven offline Workspace export that works even when the Service is
    /// Stopped, Trashed, Deleted, or quarantined.
    pub fn export_workspace_offline(
        &self,
        workspace_id: &str,
        export_kek: &[u8; 32],
        output_dir: &Path,
    ) -> Result<OfflineExportManifest, LocalManagerError> {
        Ok(self.snapshots.export_workspace_offline(
            &self.workspaces,
            workspace_id,
            export_kek,
            output_dir,
        )?)
    }

    /// Run crash recovery on startup, preserving all committed identities and
    /// tombstones.
    pub async fn recover(&self) -> Result<(), LocalManagerError> {
        self.lifecycle.recover().await?;
        Ok(())
    }

    /// Idempotently create a new local instance backed by a brand-new local
    /// Realm (`<realm_id>@<installation-id>.actr.alt`) and validated Workspace
    /// binding (AC-001, AC-002).
    pub async fn create_instance(
        &self,
        request: CreateLocalInstanceRequest,
    ) -> Result<CreatedLocalInstance, LocalManagerError> {
        // Validate `[workspace]` manifest rules before allocating any Realm or identity.
        let workspace_record = self
            .workspaces
            .validate_for_manifest(&request.manifest, request.workspace_id.as_deref())?;

        // Idempotent replay: if this idempotency_key already committed an
        // intent, reuse its realm_name rather than allocating a second Realm.
        let (realm_id, realm_name) =
            if let Some(existing) = self.lifecycle.creation_intent(&request.idempotency_key)? {
                let realm_id = existing
                    .realm_name
                    .split_once('@')
                    .map(|(id, _)| id.to_owned())
                    .ok_or_else(|| LocalRealmError::RealmNotFound(existing.realm_name.clone()))?;
                (realm_id, existing.realm_name)
            } else {
                let realm = self.realms.create_realm()?;
                (realm.realm_id, realm.realm_name)
            };

        let program_release = ProgramRelease {
            publisher: request.manifest.actr.publisher.clone(),
            name: request.manifest.actr.name.clone(),
            version: request.manifest.actr.version.clone(),
        };
        let mut create_req = CreateInstanceRequest::new(
            request.idempotency_key,
            program_release,
            request.service_package_digest,
            realm_name,
        );
        create_req.front_package_digest = request.front_package_digest;
        create_req.workspace = workspace_record.as_ref().map(|ws| ws.to_binding());

        let instance = self.lifecycle.create(create_req).await?;
        self.realms
            .bind_primary_service(&realm_id, &instance.actr_id)?;
        let realm_link = self.realms.identity().realm_link(&realm_id);
        Ok(CreatedLocalInstance {
            instance,
            realm_id,
            realm_link,
        })
    }

    /// Start a local Service: enforce `[workspace]`, acquire exclusive-writer
    /// lease, start the workload runner, register on embedded loopback
    /// signaling, and activate its `actrium.session.v1` session service.
    pub async fn start_service(
        &self,
        actr_id: &str,
        manifest: &ActrPackageManifest,
        session_spec: LocalSessionSpec,
    ) -> Result<ServiceInstance, LocalManagerError> {
        let instance = self.lifecycle.instance(actr_id)?;
        let workspace_id = instance
            .workspace
            .as_ref()
            .map(|ws| ws.workspace_id.as_str());
        self.workspaces
            .validate_for_manifest(manifest, workspace_id)?;

        let workspace_dir = if let Some(ws_id) = workspace_id {
            self.workspaces
                .acquire_lease(ws_id, actr_id, DEFAULT_WORKSPACE_LEASE_TTL_SECS)?;
            match self.workspaces.resolve_leased_host_dir(ws_id, actr_id) {
                Ok(dir) => Some(dir),
                Err(err) => {
                    let _ = self.workspaces.release_lease(ws_id, actr_id);
                    return Err(err.into());
                }
            }
        } else {
            None
        };

        let spec = LocalServiceLaunchSpec {
            actr_id: instance.actr_id.clone(),
            realm_name: instance.realm_name.clone(),
            program_release: instance.program_release.clone(),
            service_package_digest: instance.service_package_digest.clone(),
            instance_dir: self.lifecycle.instance_dir(actr_id),
            store_dir: self.lifecycle.store_dir(actr_id),
            workspace_dir,
        };

        if let Err(err) = self.runner.start_workload(spec).await {
            if let Some(ws_id) = workspace_id {
                let _ = self.workspaces.release_lease(ws_id, actr_id);
            }
            let _ = self
                .lifecycle
                .mark_start_failed(actr_id, &instance.runtime_instance_id)
                .await;
            return Err(LocalManagerError::Workload(err));
        }

        let started = match self.lifecycle.start(actr_id).await {
            Ok(instance) => instance,
            Err(err) => {
                let _ = self.runner.stop_workload(actr_id).await;
                if let Some(ws_id) = workspace_id {
                    let _ = self.workspaces.release_lease(ws_id, actr_id);
                }
                return Err(err.into());
            }
        };

        let realm_id = realm_id_from_name(&started.realm_name)?;
        let actr_type = format!(
            "{}/{}@{}",
            started.program_release.publisher,
            started.program_release.name,
            started.program_release.version
        );
        let service_cred = self.realms.issue_local_credential(
            realm_id,
            &started.actr_id,
            &actr_type,
            MemberRole::Owner,
            DEFAULT_CREDENTIAL_TTL_SECS,
        )?;
        self.signaling
            .register_service(service_cred, started.runtime_instance_id.clone())?;

        let service_signing_key = self
            .key_store
            .get_or_create_signing_key(&format!("local-actr-key:{}", started.actr_id))?;
        let session_config = ServiceConfig {
            service_actr_id: started.actr_id.clone(),
            runtime_instance_id: started.runtime_instance_id.clone(),
            service_signing_key,
            allowed_front_actr_types: session_spec.allowed_front_actr_types,
            program: started.program_release.clone(),
            package_digest: session_spec.package_digest,
            guest_digest: session_spec.guest_digest,
            protocol_fingerprint: session_spec.protocol_fingerprint,
            supported_runtimes: session_spec.supported_runtimes,
            program_capabilities: session_spec.program_capabilities.clone(),
            routes: session_spec.routes,
            attachment_policy: AttachmentPolicy::Exclusive,
            lease_duration: Duration::from_secs(60),
            heartbeat_interval: Duration::from_secs(15),
            grace_period: Duration::from_secs(30),
            replay_retention: ServiceConfig::DEFAULT_REPLAY_RETENTION,
            max_active_sessions: ServiceConfig::DEFAULT_MAX_ACTIVE_SESSIONS,
            max_replay_entries: ServiceConfig::DEFAULT_MAX_REPLAY_ENTRIES,
            max_completed_sessions: ServiceConfig::DEFAULT_MAX_COMPLETED_SESSIONS,
        };
        let policies = local_owner_policies(
            self.realms.installation_id().to_owned(),
            session_spec.program_capabilities,
        );
        let session_service = Arc::new(
            InMemorySessionService::new(session_config, policies)
                .map_err(|err| LocalManagerError::Workload(err.to_string()))?,
        );
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| LocalManagerError::LockPoisoned)?;
        sessions.insert(
            started.actr_id.clone(),
            RunningSessionState {
                service: session_service,
                channels: HashMap::new(),
            },
        );

        Ok(started)
    }

    /// Stop a local Service while preserving its `ActrId`, store, and Workspace.
    pub async fn stop_service(&self, actr_id: &str) -> Result<ServiceInstance, LocalManagerError> {
        let instance = self.lifecycle.instance(actr_id)?;
        self.signaling.unregister_service(actr_id);
        {
            let mut sessions = self
                .sessions
                .lock()
                .map_err(|_| LocalManagerError::LockPoisoned)?;
            sessions.remove(actr_id);
        }
        let _ = self.runner.stop_workload(actr_id).await;
        if let Some(ws) = &instance.workspace {
            self.workspaces.release_lease(&ws.workspace_id, actr_id)?;
        }
        Ok(self.lifecycle.stop(actr_id).await?)
    }

    /// Resolve a local Realm link (`actr://<installation-id>.actr.alt/<realm_id>`).
    /// Rejects foreign `.actr.alt` links with `LocalRealmForeign` (AC-019) and
    /// never creates a replacement instance when Stopped (AC-003).
    pub fn open_local_link(&self, link: &str) -> Result<LocalOpenOutcome, LocalManagerError> {
        let (_uri, record) = self.realms.resolve_local_link(link)?;
        let actr_id = record
            .primary_service_actr_id
            .as_deref()
            .ok_or_else(|| LocalRealmError::RealmNotFound(record.realm_name.clone()))?;
        let instance = self.lifecycle.instance(actr_id)?;
        match instance.lifecycle_state {
            LifecycleState::Running => {
                let guest_workspace = match &instance.workspace {
                    Some(ws) => Some(self.workspaces.guest_context(&ws.workspace_id)?),
                    None => None,
                };
                Ok(LocalOpenOutcome::Running {
                    instance,
                    guest_workspace,
                })
            }
            LifecycleState::Stopped => Ok(LocalOpenOutcome::StoppedStartable { instance }),
            LifecycleState::Suspended => Ok(LocalOpenOutcome::Suspended { instance }),
            LifecycleState::Trashed => Ok(LocalOpenOutcome::Trashed { instance }),
            other => Err(LifecycleError::NotAttachable {
                actr_id: instance.actr_id,
                state: other,
            }
            .into()),
        }
    }

    /// Attach a local Front Actr to a running local Service via embedded
    /// loopback signaling and the `actrium.session.v1` Attach protocol.
    /// Returns the `AttachOutcome` along with the strictly sanitized
    /// `GuestWorkspaceContext` (FR-SVC-005).
    pub async fn attach_front(
        &self,
        service_actr_id: &str,
        front_actr_type: &str,
        mut request: AttachRequest,
    ) -> Result<(AttachOutcome, Option<GuestWorkspaceContext>), LocalManagerError> {
        let instance = self.lifecycle.instance(service_actr_id)?;
        let realm_id = realm_id_from_name(&instance.realm_name)?;
        let front_actr_id = self.realms.allocate_actr_id(realm_id)?;
        let front_cred = self.realms.issue_local_credential(
            realm_id,
            &front_actr_id,
            front_actr_type,
            MemberRole::Owner,
            DEFAULT_CREDENTIAL_TTL_SECS,
        )?;
        let front_runtime_id = format!("front-rt-{}", Uuid::new_v4().simple());
        let channel =
            self.signaling
                .connect_front(&front_cred, &front_runtime_id, service_actr_id)?;
        let session_service = {
            let guard = self
                .sessions
                .lock()
                .map_err(|_| LocalManagerError::LockPoisoned)?;
            guard
                .get(service_actr_id)
                .map(|entry| entry.service.clone())
                .ok_or_else(|| LocalRealmError::ServiceOffline(service_actr_id.to_owned()))?
        };
        request.front_actr_id = front_actr_id.clone();
        request.service_actr_id = service_actr_id.to_owned();
        request.channel_id = channel.channel_id.clone();
        request.channel_transcript_digest = channel.channel_transcript_digest.clone();
        // Sign the AttachRequest with the Front Actr's local private key.
        let front_key = self
            .key_store
            .get_or_create_signing_key(&format!("local-actr-key:{front_actr_id}"))?;
        crate::sign_attach_request(&mut request, &front_key);

        let outcome = session_service.attach(request, &channel).await?;
        {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|_| LocalManagerError::LockPoisoned)?;
            if let Some(entry) = guard.get_mut(service_actr_id) {
                entry.channels.insert(
                    outcome.response.session_id.clone(),
                    (channel, outcome.response.lease_epoch),
                );
            }
        }
        let guest_workspace = match &instance.workspace {
            Some(ws) => Some(self.workspaces.guest_context(&ws.workspace_id)?),
            None => None,
        };
        Ok((outcome, guest_workspace))
    }

    /// Detach a Front session (Tab close). Leaves Service running, `ActrId`
    /// preserved, and Workspace untouched (AC-008).
    pub async fn detach_front(
        &self,
        service_actr_id: &str,
        session_id: &str,
    ) -> Result<(), LocalManagerError> {
        let (session_service, channel, lease_epoch) = {
            let mut guard = self
                .sessions
                .lock()
                .map_err(|_| LocalManagerError::LockPoisoned)?;
            let entry = guard
                .get_mut(service_actr_id)
                .ok_or_else(|| LocalRealmError::ServiceOffline(service_actr_id.to_owned()))?;
            let (channel, lease_epoch) = entry
                .channels
                .remove(session_id)
                .ok_or_else(|| LocalRealmError::ServiceOffline(session_id.to_owned()))?;
            (entry.service.clone(), channel, lease_epoch)
        };
        session_service
            .detach(
                DetachRequest {
                    session_id: session_id.to_owned(),
                    lease_epoch,
                },
                &channel,
            )
            .await?;
        Ok(())
    }

    /// Move a Service to Trash: stops it if running, releases its Workspace
    /// lease, and keeps `ActrId`, keys, store, and Workspace intact (AC-014).
    pub async fn trash_service(&self, actr_id: &str) -> Result<ServiceInstance, LocalManagerError> {
        let instance = self.lifecycle.instance(actr_id)?;
        if instance.lifecycle_state == LifecycleState::Running {
            self.stop_service(actr_id).await?;
        }
        Ok(self.lifecycle.trash(actr_id).await?)
    }

    /// Restore a Trashed Service with its exact original `ActrId` (AC-014).
    pub async fn restore_service(
        &self,
        actr_id: &str,
    ) -> Result<ServiceInstance, LocalManagerError> {
        Ok(self.lifecycle.restore(actr_id).await?)
    }

    /// Permanently purge a Trashed Service: revokes its local key, writes a
    /// permanent tombstone, deletes instance private store, retires the local
    /// Realm, and NEVER deletes the bound Workspace (AC-014, FR-SEC-009).
    pub async fn purge_service(
        &self,
        actr_id: &str,
    ) -> Result<InstanceTombstone, LocalManagerError> {
        let instance = self.lifecycle.instance(actr_id)?;
        if let Some(ws) = &instance.workspace {
            self.workspaces.release_lease(&ws.workspace_id, actr_id)?;
        }
        self.signaling.unregister_service(actr_id);
        self.realms.revoke_actr_key(actr_id)?;
        self.snapshots.purge_instance_key(actr_id)?;
        let realm_id = realm_id_from_name(&instance.realm_name)?;
        let _ = self.realms.retire_realm(realm_id);
        Ok(self.lifecycle.purge(actr_id).await?)
    }
}

fn realm_id_from_name(realm_name: &str) -> Result<&str, LocalRealmError> {
    realm_name
        .split_once('@')
        .map(|(id, _)| id)
        .ok_or_else(|| LocalRealmError::RealmNotFound(realm_name.to_owned()))
}

struct LocalOwnerPolicy {
    expected_member: String,
    capabilities: BTreeSet<String>,
}

#[async_trait]
impl MembershipProvider for LocalOwnerPolicy {
    async fn principal(
        &self,
        _front_actr_id: &str,
        member: &str,
        client_key: &str,
    ) -> Result<Option<Principal>, SessionError> {
        if member != self.expected_member {
            return Ok(None);
        }
        Ok(Some(Principal {
            member: member.to_owned(),
            client_key: client_key.to_owned(),
            role: MemberRole::Owner,
            capabilities: self.capabilities.clone(),
        }))
    }
}

#[async_trait]
impl AuthorizeAttach for LocalOwnerPolicy {
    async fn authorize_attach(
        &self,
        context: AttachAuthorization,
    ) -> Result<AuthorizeAttachDecision, SessionError> {
        Ok(AuthorizeAttachDecision {
            allowed: context.role == MemberRole::Owner,
            allowed_capabilities: context.requested_capabilities,
            denial_reason: (context.role != MemberRole::Owner)
                .then(|| "local Realm requires installation owner".into()),
        })
    }
}

#[async_trait]
impl AuthorizeTakeover for LocalOwnerPolicy {
    async fn authorize_takeover(&self, context: TakeoverContext) -> Result<bool, SessionError> {
        Ok(context.requesting.role == MemberRole::Owner)
    }
}

#[async_trait]
impl AuthorizeRequest for LocalOwnerPolicy {
    async fn authorize_request(
        &self,
        context: RequestContext,
    ) -> Result<RequestAuthorizationDecision, SessionError> {
        Ok(RequestAuthorizationDecision {
            allowed: context.principal.role == MemberRole::Owner,
            denial_reason: None,
        })
    }
}

#[async_trait]
impl PrivacyPolicy for LocalOwnerPolicy {
    async fn evaluate(&self, _context: PrivacyContext) -> Result<PrivacyDecision, SessionError> {
        Ok(PrivacyDecision {
            state: PrivacyState {
                actr_state_digest: vec![1; 32],
                application_state_digest: vec![2; 32],
                assurance_digest: vec![3; 32],
                expires_at_epoch_secs: u64::MAX,
            },
            allowed_capabilities: self.capabilities.clone(),
        })
    }
}

#[async_trait]
impl ResourceQuota for LocalOwnerPolicy {
    async fn check_attach(
        &self,
        _context: AttachQuotaContext,
    ) -> Result<QuotaDecision, SessionError> {
        Ok(QuotaDecision {
            allowed: true,
            denial_reason: None,
        })
    }

    async fn check_request(
        &self,
        _context: RequestQuotaContext,
    ) -> Result<QuotaDecision, SessionError> {
        Ok(QuotaDecision {
            allowed: true,
            denial_reason: None,
        })
    }
}

fn local_owner_policies(
    installation_id: String,
    capabilities: BTreeSet<String>,
) -> ServicePolicies {
    let policy = Arc::new(LocalOwnerPolicy {
        expected_member: format!("local:{installation_id}"),
        capabilities,
    });
    ServicePolicies {
        membership: policy.clone(),
        authorize_attach: policy.clone(),
        authorize_takeover: policy.clone(),
        authorize_request: policy.clone(),
        privacy: policy.clone(),
        quota: policy,
    }
}
