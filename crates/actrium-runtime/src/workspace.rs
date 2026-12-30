//! Workspace Broker: managed/user-selected Workspace provisioning, manifest
//! `[workspace]` enforcement, `exclusive-writer` lease management, and
//! sanitized Guest launch context.
//!
//! Core invariant (`docs/product/actrium-v1/08-workspace-lifecycle-and-storage.zh.md`):
//! - Workspace belongs to Service, never to Front.
//! - Front Guest only sees `{ display_name, mode }` — never raw paths,
//!   security-scoped bookmarks, OAuth tokens, or encryption keys.
//! - Purging a Service releases its lease and NEVER deletes the Workspace.

use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use actr_pack::{ActrPackageManifest, WorkspaceAccess};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

use crate::lifecycle::WorkspaceBinding;

pub const PROVIDER_MANAGED_STORE: &str = "managed-store";
pub const PROVIDER_LOCAL_FOLDER: &str = "local-folder";
pub const PROVIDER_CLOUD_DRIVE: &str = "cloud-drive";

const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum WorkspaceError {
    #[error("Workspace `{0}` was not found")]
    NotFound(String),
    #[error("Workspace manifest requirement not satisfied: {0}")]
    ManifestMismatch(String),
    #[error(
        "Workspace `{workspace_id}` write lease conflict: already held by Service `{holder_actr_id}`"
    )]
    LeaseConflict {
        workspace_id: String,
        holder_actr_id: String,
    },
    #[error("Service `{actr_id}` does not hold an active lease on Workspace `{workspace_id}`")]
    LeaseRequired {
        workspace_id: String,
        actr_id: String,
    },
    #[error("invalid Workspace path `{0}`: {1}")]
    InvalidPath(String, String),
    #[error("Workspace `{0}` still has active leases and cannot be deleted")]
    InUse(String),
    #[error("explicit confirmation is required to delete Workspace `{0}`")]
    DeleteConfirmationRequired(String),
    #[error("Workspace broker lock poisoned")]
    LockPoisoned,
    #[error("Workspace I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("Workspace JSON failed: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkspaceLeasePolicy {
    ExclusiveWriter,
    SharedReaders,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRecord {
    pub schema_version: u32,
    pub workspace_id: String,
    pub display_name: String,
    pub provider: String,
    /// Host-owned canonical locator (directory path for managed-store / local-folder).
    pub locator: String,
    pub access_mode: WorkspaceAccess,
    pub lease_policy: WorkspaceLeasePolicy,
    pub created_at_epoch_secs: u64,
}

impl WorkspaceRecord {
    pub fn to_binding(&self) -> WorkspaceBinding {
        WorkspaceBinding {
            workspace_id: self.workspace_id.clone(),
            display_name: self.display_name.clone(),
            provider: self.provider.clone(),
            locator: self.locator.clone(),
            access_mode: match self.access_mode {
                WorkspaceAccess::ReadOnly => "read-only".to_owned(),
                WorkspaceAccess::ReadWrite => "read-write".to_owned(),
            },
            credential_ref: None,
            lease_policy: match self.lease_policy {
                WorkspaceLeasePolicy::ExclusiveWriter => "exclusive-writer".to_owned(),
                WorkspaceLeasePolicy::SharedReaders => "shared-readers".to_owned(),
            },
            created_at_epoch_secs: self.created_at_epoch_secs,
        }
    }

    pub fn guest_context(&self) -> GuestWorkspaceContext {
        GuestWorkspaceContext {
            display_name: self.display_name.clone(),
            mode: match self.access_mode {
                WorkspaceAccess::ReadOnly => "read-only".to_owned(),
                WorkspaceAccess::ReadWrite => "read-write".to_owned(),
            },
        }
    }
}

/// Strictly sanitized Workspace metadata visible to a Keel Front Guest
/// (FR-SVC-005). Never carries absolute paths, bookmark tokens, OAuth tokens,
/// or encryption keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuestWorkspaceContext {
    pub display_name: String,
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveWorkspaceLease {
    pub lease_id: String,
    pub workspace_id: String,
    pub holder_actr_id: String,
    pub access_mode: WorkspaceAccess,
    pub lease_policy: WorkspaceLeasePolicy,
    pub acquired_at_epoch_secs: u64,
    pub expires_at_epoch_secs: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct LocatorLeaseTable {
    schema_version: u32,
    locator: String,
    leases: Vec<ActiveWorkspaceLease>,
}

/// Host-side Workspace Broker enforcing `[workspace]` declarations,
/// `exclusive-writer` write leases, and WASI data directory resolution.
pub struct WorkspaceBroker {
    root: PathBuf,
    lock: Mutex<()>,
}

impl WorkspaceBroker {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, WorkspaceError> {
        let root = root.into();
        fs::create_dir_all(root.join("workspaces").join("registry"))?;
        fs::create_dir_all(root.join("workspaces").join("leases"))?;
        fs::create_dir_all(root.join("workspaces").join("data"))?;
        Ok(Self {
            root,
            lock: Mutex::new(()),
        })
    }

    fn registry_path(&self, workspace_id: &str) -> PathBuf {
        self.root
            .join("workspaces")
            .join("registry")
            .join(format!("{workspace_id}.json"))
    }

    fn managed_data_dir(&self, workspace_id: &str) -> PathBuf {
        self.root.join("workspaces").join("data").join(workspace_id)
    }

    fn lease_table_path(&self, locator: &str) -> PathBuf {
        let digest = hex_sha256(locator.as_bytes());
        self.root
            .join("workspaces")
            .join("leases")
            .join(format!("{digest}.json"))
    }

    /// Provision a new Actrium-managed Workspace under `workspaces/data/<id>/`.
    pub fn provision_managed(
        &self,
        display_name: impl Into<String>,
        access_mode: WorkspaceAccess,
    ) -> Result<WorkspaceRecord, WorkspaceError> {
        let _guard = self.lock.lock().map_err(|_| WorkspaceError::LockPoisoned)?;
        let workspace_id = format!("ws_{}", Uuid::new_v4().simple());
        let data_dir = self.managed_data_dir(&workspace_id);
        fs::create_dir_all(&data_dir)?;
        let canonical = canonicalize_safe_dir(&data_dir)?;
        let record = WorkspaceRecord {
            schema_version: SCHEMA_VERSION,
            workspace_id,
            display_name: display_name.into(),
            provider: PROVIDER_MANAGED_STORE.to_owned(),
            locator: canonical.to_string_lossy().into_owned(),
            access_mode,
            lease_policy: default_lease_policy(access_mode),
            created_at_epoch_secs: now_epoch_secs(),
        };
        atomic_write_json(&self.registry_path(&record.workspace_id), &record)?;
        Ok(record)
    }

    /// Register a user-selected local directory as a Workspace. Rejects
    /// non-existent paths, non-directories, filesystem roots, and symlink
    /// aliases to forbidden roots.
    pub fn register_local_folder(
        &self,
        display_name: impl Into<String>,
        path: &Path,
        access_mode: WorkspaceAccess,
    ) -> Result<WorkspaceRecord, WorkspaceError> {
        let _guard = self.lock.lock().map_err(|_| WorkspaceError::LockPoisoned)?;
        let canonical = canonicalize_safe_dir(path)?;
        let workspace_id = format!("ws_{}", Uuid::new_v4().simple());
        let record = WorkspaceRecord {
            schema_version: SCHEMA_VERSION,
            workspace_id,
            display_name: display_name.into(),
            provider: PROVIDER_LOCAL_FOLDER.to_owned(),
            locator: canonical.to_string_lossy().into_owned(),
            access_mode,
            lease_policy: default_lease_policy(access_mode),
            created_at_epoch_secs: now_epoch_secs(),
        };
        atomic_write_json(&self.registry_path(&record.workspace_id), &record)?;
        Ok(record)
    }

    pub fn get(&self, workspace_id: &str) -> Result<WorkspaceRecord, WorkspaceError> {
        read_optional_json::<WorkspaceRecord>(&self.registry_path(workspace_id))?
            .ok_or_else(|| WorkspaceError::NotFound(workspace_id.to_owned()))
    }

    /// Verify that an instance's bound Workspace (if any) satisfies the signed
    /// Service manifest's `[workspace]` declaration before entering `Ready`.
    pub fn validate_for_manifest(
        &self,
        manifest: &ActrPackageManifest,
        workspace_id: Option<&str>,
    ) -> Result<Option<WorkspaceRecord>, WorkspaceError> {
        let record = match workspace_id {
            Some(id) => Some(self.get(id)?),
            None => None,
        };
        let binding = record
            .as_ref()
            .map(|ws| (ws.provider.as_str(), ws.access_mode));
        manifest
            .validate_workspace_binding(binding)
            .map_err(|err| WorkspaceError::ManifestMismatch(err.to_string()))?;
        Ok(record)
    }

    /// Acquire or renew a Workspace lease for `holder_actr_id`.
    ///
    /// Enforces `exclusive-writer` (AC-013): two writable Services cannot hold
    /// concurrent leases on the same canonical locator.
    pub fn acquire_lease(
        &self,
        workspace_id: &str,
        holder_actr_id: &str,
        ttl_secs: u64,
    ) -> Result<ActiveWorkspaceLease, WorkspaceError> {
        self.acquire_lease_at(workspace_id, holder_actr_id, ttl_secs, now_epoch_secs())
    }

    pub fn acquire_lease_at(
        &self,
        workspace_id: &str,
        holder_actr_id: &str,
        ttl_secs: u64,
        now: u64,
    ) -> Result<ActiveWorkspaceLease, WorkspaceError> {
        let _guard = self.lock.lock().map_err(|_| WorkspaceError::LockPoisoned)?;
        let record = self.get(workspace_id)?;
        let table_path = self.lease_table_path(&record.locator);
        let mut table =
            read_optional_json::<LocatorLeaseTable>(&table_path)?.unwrap_or_else(|| {
                LocatorLeaseTable {
                    schema_version: SCHEMA_VERSION,
                    locator: record.locator.clone(),
                    leases: Vec::new(),
                }
            });
        // Prune expired leases so crashed holders recover automatically.
        table
            .leases
            .retain(|lease| lease.expires_at_epoch_secs > now);

        // Enforce exclusive-writer invariant across all workspaces sharing this locator.
        for existing in &table.leases {
            if existing.holder_actr_id == holder_actr_id {
                continue;
            }
            let conflicts = record.access_mode == WorkspaceAccess::ReadWrite
                || existing.access_mode == WorkspaceAccess::ReadWrite
                || record.lease_policy == WorkspaceLeasePolicy::ExclusiveWriter
                || existing.lease_policy == WorkspaceLeasePolicy::ExclusiveWriter;
            if conflicts {
                return Err(WorkspaceError::LeaseConflict {
                    workspace_id: workspace_id.to_owned(),
                    holder_actr_id: existing.holder_actr_id.clone(),
                });
            }
        }

        let expires_at = now.saturating_add(ttl_secs.max(1));
        if let Some(existing) = table.leases.iter_mut().find(|lease| {
            lease.holder_actr_id == holder_actr_id && lease.workspace_id == workspace_id
        }) {
            existing.expires_at_epoch_secs = expires_at;
            let updated = existing.clone();
            atomic_write_json(&table_path, &table)?;
            return Ok(updated);
        }

        let lease = ActiveWorkspaceLease {
            lease_id: format!("wlease_{}", Uuid::new_v4().simple()),
            workspace_id: workspace_id.to_owned(),
            holder_actr_id: holder_actr_id.to_owned(),
            access_mode: record.access_mode,
            lease_policy: record.lease_policy,
            acquired_at_epoch_secs: now,
            expires_at_epoch_secs: expires_at,
        };
        table.leases.push(lease.clone());
        atomic_write_json(&table_path, &table)?;
        Ok(lease)
    }

    pub fn release_lease(
        &self,
        workspace_id: &str,
        holder_actr_id: &str,
    ) -> Result<(), WorkspaceError> {
        let _guard = self.lock.lock().map_err(|_| WorkspaceError::LockPoisoned)?;
        let record = match self.get(workspace_id) {
            Ok(record) => record,
            Err(WorkspaceError::NotFound(_)) => return Ok(()),
            Err(err) => return Err(err),
        };
        let table_path = self.lease_table_path(&record.locator);
        let Some(mut table) = read_optional_json::<LocatorLeaseTable>(&table_path)? else {
            return Ok(());
        };
        table
            .leases
            .retain(|lease| lease.holder_actr_id != holder_actr_id);
        atomic_write_json(&table_path, &table)?;
        Ok(())
    }

    /// Resolve the host directory path for WASI `/data` preopen ONLY if
    /// `holder_actr_id` currently holds a valid non-expired lease.
    pub fn resolve_leased_host_dir(
        &self,
        workspace_id: &str,
        holder_actr_id: &str,
    ) -> Result<(PathBuf, WorkspaceAccess), WorkspaceError> {
        self.resolve_leased_host_dir_at(workspace_id, holder_actr_id, now_epoch_secs())
    }

    pub fn resolve_leased_host_dir_at(
        &self,
        workspace_id: &str,
        holder_actr_id: &str,
        now: u64,
    ) -> Result<(PathBuf, WorkspaceAccess), WorkspaceError> {
        let _guard = self.lock.lock().map_err(|_| WorkspaceError::LockPoisoned)?;
        let record = self.get(workspace_id)?;
        let table_path = self.lease_table_path(&record.locator);
        let table = read_optional_json::<LocatorLeaseTable>(&table_path)?.unwrap_or_default();
        let has_lease = table.leases.iter().any(|lease| {
            lease.workspace_id == workspace_id
                && lease.holder_actr_id == holder_actr_id
                && lease.expires_at_epoch_secs > now
        });
        if !has_lease {
            return Err(WorkspaceError::LeaseRequired {
                workspace_id: workspace_id.to_owned(),
                actr_id: holder_actr_id.to_owned(),
            });
        }
        let path = canonicalize_safe_dir(Path::new(&record.locator))?;
        Ok((path, record.access_mode))
    }

    /// Return strictly sanitized Workspace metadata for a Keel Front Guest.
    pub fn guest_context(
        &self,
        workspace_id: &str,
    ) -> Result<GuestWorkspaceContext, WorkspaceError> {
        Ok(self.get(workspace_id)?.guest_context())
    }

    /// Independent, high-risk Workspace deletion action (FR-SEC-009, AC-014).
    /// Never called automatically when a Service is trashed or purged.
    pub fn delete_workspace_explicitly(
        &self,
        workspace_id: &str,
        confirm_delete_data: bool,
    ) -> Result<(), WorkspaceError> {
        if !confirm_delete_data {
            return Err(WorkspaceError::DeleteConfirmationRequired(
                workspace_id.to_owned(),
            ));
        }
        let _guard = self.lock.lock().map_err(|_| WorkspaceError::LockPoisoned)?;
        let record = self.get(workspace_id)?;
        let now = now_epoch_secs();
        let table_path = self.lease_table_path(&record.locator);
        if let Some(table) = read_optional_json::<LocatorLeaseTable>(&table_path)?
            && table.leases.iter().any(|lease| {
                lease.workspace_id == workspace_id && lease.expires_at_epoch_secs > now
            })
        {
            return Err(WorkspaceError::InUse(workspace_id.to_owned()));
        }
        // Only remove on-disk data for managed-store workspaces; user-selected
        // local folders are unregistered without destroying user directories.
        if record.provider == PROVIDER_MANAGED_STORE {
            let managed_dir = self.managed_data_dir(workspace_id);
            if managed_dir.exists() {
                fs::remove_dir_all(&managed_dir)?;
            }
        }
        let reg_path = self.registry_path(workspace_id);
        if reg_path.exists() {
            fs::remove_file(&reg_path)?;
        }
        Ok(())
    }
}

fn default_lease_policy(access_mode: WorkspaceAccess) -> WorkspaceLeasePolicy {
    match access_mode {
        WorkspaceAccess::ReadWrite => WorkspaceLeasePolicy::ExclusiveWriter,
        WorkspaceAccess::ReadOnly => WorkspaceLeasePolicy::SharedReaders,
    }
}

fn canonicalize_safe_dir(path: &Path) -> Result<PathBuf, WorkspaceError> {
    let canonical = fs::canonicalize(path)
        .map_err(|err| WorkspaceError::InvalidPath(path.display().to_string(), err.to_string()))?;
    if !canonical.is_dir() {
        return Err(WorkspaceError::InvalidPath(
            canonical.display().to_string(),
            "Workspace locator must be a directory".into(),
        ));
    }
    if canonical.parent().is_none() || canonical == Path::new("/System/Volumes/Data") {
        return Err(WorkspaceError::InvalidPath(
            canonical.display().to_string(),
            "Workspace locator cannot be a filesystem or volume root".into(),
        ));
    }
    Ok(canonical)
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn hex_sha256(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn read_optional_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, WorkspaceError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), WorkspaceError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(value)?;
    let tmp = path.with_extension(format!("tmp.{}", Uuid::new_v4().simple()));
    {
        let mut file = File::create(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn exclusive_writer_blocks_second_service_and_recovers_after_expiry() {
        let dir = TempDir::new().unwrap();
        let broker = WorkspaceBroker::open(dir.path()).unwrap();
        let ws = broker
            .provision_managed("Team Notes", WorkspaceAccess::ReadWrite)
            .unwrap();

        // Guest context never exposes raw paths or locators (FR-SVC-005).
        let guest = broker.guest_context(&ws.workspace_id).unwrap();
        assert_eq!(guest.display_name, "Team Notes");
        assert_eq!(guest.mode, "read-write");

        // Service 1 acquires exclusive writer lease.
        let lease1 = broker
            .acquire_lease_at(&ws.workspace_id, "1.r1@local.actr.alt", 60, 1000)
            .unwrap();
        assert_eq!(lease1.holder_actr_id, "1.r1@local.actr.alt");

        // Service 2 attempting to acquire a write lease on the same Workspace fails (AC-013).
        let conflict = broker
            .acquire_lease_at(&ws.workspace_id, "2.r2@local.actr.alt", 60, 1010)
            .unwrap_err();
        assert!(matches!(
            conflict,
            WorkspaceError::LeaseConflict {
                ref holder_actr_id,
                ..
            } if holder_actr_id == "1.r1@local.actr.alt"
        ));

        // Even registering a second workspace pointing to the same folder is blocked.
        let alias = broker
            .register_local_folder(
                "Alias Notes",
                Path::new(&ws.locator),
                WorkspaceAccess::ReadWrite,
            )
            .unwrap();
        let alias_conflict = broker
            .acquire_lease_at(&alias.workspace_id, "2.r2@local.actr.alt", 60, 1010)
            .unwrap_err();
        assert!(matches!(
            alias_conflict,
            WorkspaceError::LeaseConflict { .. }
        ));

        // After lease expiry (crash recovery), Service 2 can acquire cleanly.
        let lease2 = broker
            .acquire_lease_at(&ws.workspace_id, "2.r2@local.actr.alt", 60, 1061)
            .unwrap();
        assert_eq!(lease2.holder_actr_id, "2.r2@local.actr.alt");

        // Leased directory resolves for holder and fails for non-holder.
        assert!(
            broker
                .resolve_leased_host_dir_at(&ws.workspace_id, "2.r2@local.actr.alt", 1070)
                .is_ok()
        );
        assert!(matches!(
            broker.resolve_leased_host_dir_at(&ws.workspace_id, "1.r1@local.actr.alt", 1070),
            Err(WorkspaceError::LeaseRequired { .. })
        ));
    }

    #[test]
    fn shared_readers_allow_multiple_read_only_services() {
        let dir = TempDir::new().unwrap();
        let broker = WorkspaceBroker::open(dir.path()).unwrap();
        let folder = dir.path().join("docs");
        fs::create_dir_all(&folder).unwrap();

        let ws1 = broker
            .register_local_folder("Docs A", &folder, WorkspaceAccess::ReadOnly)
            .unwrap();
        let ws2 = broker
            .register_local_folder("Docs B", &folder, WorkspaceAccess::ReadOnly)
            .unwrap();

        broker
            .acquire_lease_at(&ws1.workspace_id, "1.r1@local.actr.alt", 60, 1000)
            .unwrap();
        broker
            .acquire_lease_at(&ws2.workspace_id, "2.r2@local.actr.alt", 60, 1005)
            .unwrap();
    }

    #[test]
    fn explicit_delete_requires_confirmation_and_no_active_lease() {
        let dir = TempDir::new().unwrap();
        let broker = WorkspaceBroker::open(dir.path()).unwrap();
        let ws = broker
            .provision_managed("Notes", WorkspaceAccess::ReadWrite)
            .unwrap();
        let data_file = Path::new(&ws.locator).join("note.txt");
        fs::write(&data_file, b"important user data").unwrap();

        broker
            .acquire_lease(&ws.workspace_id, "1.r1@local.actr.alt", 60)
            .unwrap();
        assert!(matches!(
            broker.delete_workspace_explicitly(&ws.workspace_id, false),
            Err(WorkspaceError::DeleteConfirmationRequired(_))
        ));
        assert!(matches!(
            broker.delete_workspace_explicitly(&ws.workspace_id, true),
            Err(WorkspaceError::InUse(_))
        ));
        broker
            .release_lease(&ws.workspace_id, "1.r1@local.actr.alt")
            .unwrap();
        assert!(data_file.exists());
        broker
            .delete_workspace_explicitly(&ws.workspace_id, true)
            .unwrap();
        assert!(!data_file.exists());
    }
}
