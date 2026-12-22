//! Dual-key encrypted Snapshots, six-gate same-identity `restore`,
//! cross-identity `import` with key re-wrapping, and host-driven offline
//! Workspace export.
//!
//! Aligns with `docs/product/actrium-v1/08-workspace-lifecycle-and-storage.zh.md`
//! (§4.6, §10, §11, §14), `09-security-and-privacy.zh.md` (§12, §14),
//! `10-requirements-and-acceptance.zh.md` (FR-SEC-034, AC-014, AC-015), and
//! `workspace-service-lifecycle-diagrams.zh.html`.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use actrium_core::session::ProgramRelease;
use aes_gcm::{
    Aes256Gcm, Key, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use rand::RngCore;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

use crate::{LifecycleService, ServiceInstance, WorkspaceBroker, WorkspaceRecord};

pub const SNAPSHOT_SCHEMA_VERSION: u32 = 1;
const MANIFEST_FILE: &str = "manifest.json";
const WORKLOAD_BLOB_FILE: &str = "workload.enc";
const WORKSPACE_BLOB_FILE: &str = "workspace.enc";
const EXPORT_MANIFEST_FILE: &str = "export-manifest.json";
const EXPORT_BLOB_FILE: &str = "workspace-export.enc";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaKind {
    SnapshotCount,
    SingleSnapshotBytes,
    TotalInstanceBytes,
}

#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error("snapshot `{0}` was not found")]
    NotFound(String),
    #[error("snapshot quota exceeded ({kind:?}): observed {observed} exceeds limit {limit}")]
    QuotaExceeded {
        kind: QuotaKind,
        limit: u64,
        observed: u64,
    },
    #[error("quiesce timed out after {0:?}; snapshot aborted without interrupting service")]
    QuiesceTimeout(Duration),
    #[error("quiesce failed: {0}")]
    QuiesceFailed(String),
    #[error("program release or service package digest mismatch: {0}")]
    ProgramMismatch(String),
    #[error("snapshot schema version mismatch: expected {expected}, found {found}")]
    SchemaVersionMismatch { expected: u32, found: u32 },
    #[error("workspace fingerprint mismatch: expected {expected:?}, found {found:?}")]
    WorkspaceFingerprintMismatch {
        expected: Option<String>,
        found: Option<String>,
    },
    #[error("instance ActrId mismatch: expected `{expected}`, found `{found}`")]
    IdentityMismatch { expected: String, found: String },
    #[error("encryption key unavailable or unwrap failed: {0}")]
    KeyUnavailable(String),
    #[error("snapshot integrity verification failed: {0}")]
    IntegrityMismatch(String),
    #[error("explicit user confirmation is required for cross-identity import")]
    UserConfirmationRequired,
    #[error("unsafe path detected in archive or directory: {0}")]
    UnsafePath(String),
    #[error("snapshot key store error: {0}")]
    KeyStore(String),
    #[error("snapshot lock poisoned")]
    LockPoisoned,
    #[error("snapshot I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("snapshot JSON failed: {0}")]
    Json(#[from] serde_json::Error),
}

/// Three-stage quota limits enforced before quiesce, during streaming
/// encryption, and prior to atomic commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotQuota {
    pub max_single_bytes: u64,
    pub max_total_bytes: u64,
    pub max_retained_count: usize,
}

impl Default for SnapshotQuota {
    fn default() -> Self {
        Self {
            max_single_bytes: 64 * 1024 * 1024,
            max_total_bytes: 256 * 1024 * 1024,
            max_retained_count: 16,
        }
    }
}

/// Separate KEK storage for instance-domain keys and Workspace-domain keys.
///
/// Purging an instance deletes only `instance-kek:<actr_id>` while preserving
/// `workspace-kek:<workspace_id>` so retained Workspaces remain readable and
/// exportable offline.
pub trait SnapshotKeyStore: Send + Sync {
    fn get_or_create_kek(&self, key_id: &str) -> Result<[u8; 32], SnapshotError>;
    fn get_kek(&self, key_id: &str) -> Result<Option<[u8; 32]>, SnapshotError>;
    fn delete_kek(&self, key_id: &str) -> Result<(), SnapshotError>;
}

/// File-backed KEK store for local hosts and tests. Platform shells plug in
/// OS Keychain / Credential Locker / Android Keystore implementations.
pub struct FileSnapshotKeyStore {
    root: PathBuf,
    lock: Mutex<()>,
}

impl FileSnapshotKeyStore {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, SnapshotError> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self {
            root,
            lock: Mutex::new(()),
        })
    }

    fn key_path(&self, key_id: &str) -> PathBuf {
        let digest = hex_sha256(key_id.as_bytes());
        self.root.join(format!("{digest}.kek"))
    }
}

impl SnapshotKeyStore for FileSnapshotKeyStore {
    fn get_or_create_kek(&self, key_id: &str) -> Result<[u8; 32], SnapshotError> {
        let _guard = self.lock.lock().map_err(|_| SnapshotError::LockPoisoned)?;
        let path = self.key_path(key_id);
        if path.exists() {
            let bytes = fs::read(&path)?;
            return bytes
                .try_into()
                .map_err(|_| SnapshotError::KeyStore(format!("corrupt KEK `{key_id}`")));
        }
        let mut kek = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut kek);
        atomic_write_bytes(&path, &kek)?;
        Ok(kek)
    }

    fn get_kek(&self, key_id: &str) -> Result<Option<[u8; 32]>, SnapshotError> {
        let _guard = self.lock.lock().map_err(|_| SnapshotError::LockPoisoned)?;
        let path = self.key_path(key_id);
        if !path.exists() {
            return Ok(None);
        }
        let bytes = fs::read(&path)?;
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| SnapshotError::KeyStore(format!("corrupt KEK `{key_id}`")))?;
        Ok(Some(arr))
    }

    fn delete_kek(&self, key_id: &str) -> Result<(), SnapshotError> {
        let _guard = self.lock.lock().map_err(|_| SnapshotError::LockPoisoned)?;
        let path = self.key_path(key_id);
        if path.exists() {
            // Overwrite before unlink for defense-in-depth on local filesystems.
            let _ = fs::write(&path, [0u8; 32]);
            fs::remove_file(&path)?;
        }
        Ok(())
    }
}

pub fn instance_kek_id(actr_id: &str) -> String {
    format!("instance-kek:{actr_id}")
}

pub fn workspace_kek_id(workspace_id: &str) -> String {
    format!("workspace-kek:{workspace_id}")
}

/// Deterministic fingerprint binding a snapshot to a specific Workspace
/// identity, provider, and canonical locator. Rebinding changes the
/// fingerprint so old snapshots can only enter via explicit `import`.
pub fn workspace_fingerprint(record: &WorkspaceRecord) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"actrium-workspace-fingerprint-v1\0");
    hasher.update(record.workspace_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(record.provider.as_bytes());
    hasher.update(b"\0");
    hasher.update(record.locator.as_bytes());
    hex::encode(hasher.finalize())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrappedDekEnvelope {
    pub kek_id: String,
    pub nonce_b64: String,
    pub wrapped_dek_b64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedLayerMeta {
    pub blob_file: String,
    pub nonce_b64: String,
    pub ciphertext_sha256: String,
    pub ciphertext_bytes: u64,
    pub dek_envelope: WrappedDekEnvelope,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotManifest {
    pub schema_version: u32,
    pub snapshot_id: String,
    pub actr_id: String,
    pub program_release: ProgramRelease,
    pub service_package_digest: String,
    pub workspace_id: Option<String>,
    pub workspace_fingerprint: Option<String>,
    pub workload_layer: EncryptedLayerMeta,
    pub workspace_layer: Option<EncryptedLayerMeta>,
    pub total_ciphertext_bytes: u64,
    pub created_at_epoch_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineExportManifest {
    pub schema_version: u32,
    pub export_id: String,
    pub workspace_id: String,
    pub workspace_fingerprint: String,
    pub display_name: String,
    pub layer: EncryptedLayerMeta,
    pub created_at_epoch_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileBundle {
    /// Relative path -> raw bytes (base64-encoded in JSON).
    files: BTreeMap<String, String>,
}

/// Request to import an existing snapshot into a different instance (upgrade,
/// cross-Realm migration, or Workspace rebind).
pub struct ImportSnapshotRequest {
    pub source_actr_id: String,
    pub snapshot_id: String,
    pub target_actr_id: String,
    pub target_workspace_id: Option<String>,
    pub user_confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportOutcome {
    pub target_actr_id: String,
    pub target_workspace_id: Option<String>,
    pub imported_workload_files: usize,
    pub imported_workspace_files: usize,
    pub rewrapped_snapshot_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreOutcome {
    pub snapshot_id: String,
    pub actr_id: String,
    pub restored_workload_files: usize,
    pub restored_workspace_files: usize,
}

/// Host-side manager for dual-key encrypted snapshots, six-gate restore,
/// cross-identity import with key re-wrap, and offline Workspace export.
pub struct SnapshotManager {
    key_store: std::sync::Arc<dyn SnapshotKeyStore>,
    quota: SnapshotQuota,
}

impl SnapshotManager {
    pub fn new(key_store: std::sync::Arc<dyn SnapshotKeyStore>, quota: SnapshotQuota) -> Self {
        Self { key_store, quota }
    }

    pub fn key_store(&self) -> &dyn SnapshotKeyStore {
        self.key_store.as_ref()
    }

    pub fn quota(&self) -> SnapshotQuota {
        self.quota
    }

    /// Delete only the instance-domain KEK on permanent purge, leaving any
    /// Workspace-domain KEK intact so retained Workspaces stay readable.
    pub fn purge_instance_key(&self, actr_id: &str) -> Result<(), SnapshotError> {
        self.key_store.delete_kek(&instance_kek_id(actr_id))
    }

    /// List committed snapshots for `actr_id`, ignoring incomplete `.tmp-*` dirs.
    pub fn list_snapshots(
        &self,
        lifecycle: &LifecycleService,
        actr_id: &str,
    ) -> Result<Vec<SnapshotManifest>, SnapshotError> {
        let dir = lifecycle.instance_dir(actr_id).join("snapshots");
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut manifests = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(".tmp-") || !entry.file_type()?.is_dir() {
                continue;
            }
            let manifest_path = entry.path().join(MANIFEST_FILE);
            if manifest_path.exists() {
                manifests.push(read_json::<SnapshotManifest>(&manifest_path)?);
            }
        }
        manifests.sort_by_key(|m| m.created_at_epoch_secs);
        Ok(manifests)
    }

    /// Create an encrypted, two-layer snapshot at a single quiesced point `P`.
    ///
    /// Enforces three-stage quota protection:
    /// 1. Pre-flight check before quiesce (count + existing bytes).
    /// 2. Hard byte cap during streaming encryption into a temporary staging dir.
    /// 3. Final check before atomic directory rename into `snapshots/<id>`.
    pub fn create_snapshot<Q>(
        &self,
        lifecycle: &LifecycleService,
        workspaces: &WorkspaceBroker,
        actr_id: &str,
        quiesce: Q,
    ) -> Result<SnapshotManifest, SnapshotError>
    where
        Q: FnOnce() -> Result<(), SnapshotError>,
    {
        let instance = lifecycle
            .instance(actr_id)
            .map_err(|e| SnapshotError::QuiesceFailed(e.to_string()))?;
        let snapshots_dir = lifecycle.instance_dir(actr_id).join("snapshots");
        fs::create_dir_all(&snapshots_dir)?;

        // Stage 1: Pre-flight quota check BEFORE quiescing the workload.
        let existing = self.list_snapshots(lifecycle, actr_id)?;
        if existing.len() >= self.quota.max_retained_count {
            return Err(SnapshotError::QuotaExceeded {
                kind: QuotaKind::SnapshotCount,
                limit: self.quota.max_retained_count as u64,
                observed: (existing.len() + 1) as u64,
            });
        }
        let existing_total: u64 = existing.iter().map(|m| m.total_ciphertext_bytes).sum();
        if existing_total >= self.quota.max_total_bytes {
            return Err(SnapshotError::QuotaExceeded {
                kind: QuotaKind::TotalInstanceBytes,
                limit: self.quota.max_total_bytes,
                observed: existing_total,
            });
        }

        // Quiesce hook so both layers align to a single logical point P.
        quiesce()?;

        let snapshot_id = format!("snap_{}", Uuid::new_v4().simple());
        let tmp_dir = snapshots_dir.join(format!(".tmp-{snapshot_id}"));
        fs::create_dir_all(&tmp_dir)?;

        let result = self.stage_and_commit_snapshot(
            lifecycle,
            workspaces,
            &instance,
            &snapshot_id,
            &tmp_dir,
            &snapshots_dir.join(&snapshot_id),
            existing_total,
        );
        if result.is_err() {
            let _ = fs::remove_dir_all(&tmp_dir);
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn stage_and_commit_snapshot(
        &self,
        lifecycle: &LifecycleService,
        workspaces: &WorkspaceBroker,
        instance: &ServiceInstance,
        snapshot_id: &str,
        tmp_dir: &Path,
        final_dir: &Path,
        existing_total: u64,
    ) -> Result<SnapshotManifest, SnapshotError> {
        let instance_dir = lifecycle.instance_dir(&instance.actr_id);
        let workload_bundle = collect_workload_bundle(&instance_dir)?;
        let workload_plain = serde_json::to_vec(&workload_bundle)?;

        // Encrypt workload layer with fresh instance DEK wrapped by instance KEK.
        let inst_kek_id = instance_kek_id(&instance.actr_id);
        let inst_kek = self.key_store.get_or_create_kek(&inst_kek_id)?;
        let (workload_ct, workload_meta) = encrypt_layer(
            &workload_plain,
            &inst_kek,
            &inst_kek_id,
            WORKLOAD_BLOB_FILE,
            &format!("workload:{}:{snapshot_id}", instance.actr_id),
        )?;

        // Stage 2 (workload): hard byte cap before writing to disk.
        self.check_byte_quotas(workload_meta.ciphertext_bytes, existing_total)?;
        atomic_write_bytes(&tmp_dir.join(WORKLOAD_BLOB_FILE), &workload_ct)?;

        // Optional Workspace layer encrypted with independent Workspace DEK/KEK.
        let mut workspace_id_out = None;
        let mut workspace_fp_out = None;
        let mut workspace_layer_out = None;
        let mut total_bytes = workload_meta.ciphertext_bytes;

        if let Some(binding) = &instance.workspace {
            let record = workspaces
                .get(&binding.workspace_id)
                .map_err(|e| SnapshotError::QuiesceFailed(e.to_string()))?;
            let ws_bundle = collect_directory_bundle(Path::new(&record.locator))?;
            let ws_plain = serde_json::to_vec(&ws_bundle)?;
            let ws_kek_id = workspace_kek_id(&record.workspace_id);
            let ws_kek = self.key_store.get_or_create_kek(&ws_kek_id)?;
            let (ws_ct, ws_meta) = encrypt_layer(
                &ws_plain,
                &ws_kek,
                &ws_kek_id,
                WORKSPACE_BLOB_FILE,
                &format!("workspace:{}:{snapshot_id}", record.workspace_id),
            )?;

            total_bytes = total_bytes.saturating_add(ws_meta.ciphertext_bytes);
            // Stage 2 (combined): hard byte cap before writing Workspace blob.
            self.check_byte_quotas(total_bytes, existing_total)?;
            atomic_write_bytes(&tmp_dir.join(WORKSPACE_BLOB_FILE), &ws_ct)?;

            workspace_id_out = Some(record.workspace_id.clone());
            workspace_fp_out = Some(workspace_fingerprint(&record));
            workspace_layer_out = Some(ws_meta);
        }

        // Stage 3: Final check + write manifest + atomic rename commit.
        self.check_byte_quotas(total_bytes, existing_total)?;
        let manifest = SnapshotManifest {
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            snapshot_id: snapshot_id.to_owned(),
            actr_id: instance.actr_id.clone(),
            program_release: instance.program_release.clone(),
            service_package_digest: instance.service_package_digest.clone(),
            workspace_id: workspace_id_out,
            workspace_fingerprint: workspace_fp_out,
            workload_layer: workload_meta,
            workspace_layer: workspace_layer_out,
            total_ciphertext_bytes: total_bytes,
            created_at_epoch_secs: now_epoch_secs(),
        };
        atomic_write_json(&tmp_dir.join(MANIFEST_FILE), &manifest)?;
        fs::rename(tmp_dir, final_dir)?;
        Ok(manifest)
    }

    fn check_byte_quotas(
        &self,
        single_bytes: u64,
        existing_total: u64,
    ) -> Result<(), SnapshotError> {
        if single_bytes > self.quota.max_single_bytes {
            return Err(SnapshotError::QuotaExceeded {
                kind: QuotaKind::SingleSnapshotBytes,
                limit: self.quota.max_single_bytes,
                observed: single_bytes,
            });
        }
        let projected = existing_total.saturating_add(single_bytes);
        if projected > self.quota.max_total_bytes {
            return Err(SnapshotError::QuotaExceeded {
                kind: QuotaKind::TotalInstanceBytes,
                limit: self.quota.max_total_bytes,
                observed: projected,
            });
        }
        Ok(())
    }

    /// Six-gate same-identity `restore`. Any gate failure preserves live data
    /// untouched; restoration stages into temporary directories before swapping.
    pub fn restore_snapshot(
        &self,
        lifecycle: &LifecycleService,
        workspaces: &WorkspaceBroker,
        actr_id: &str,
        snapshot_id: &str,
    ) -> Result<RestoreOutcome, SnapshotError> {
        let instance =
            lifecycle
                .instance(actr_id)
                .map_err(|e| SnapshotError::IdentityMismatch {
                    expected: actr_id.to_owned(),
                    found: e.to_string(),
                })?;
        let snap_dir = lifecycle
            .instance_dir(actr_id)
            .join("snapshots")
            .join(snapshot_id);
        let manifest_path = snap_dir.join(MANIFEST_FILE);
        if !manifest_path.exists() {
            return Err(SnapshotError::NotFound(snapshot_id.to_owned()));
        }
        let manifest = read_json::<SnapshotManifest>(&manifest_path)?;

        // Gate 1: Program Release + pinned Service package digest.
        if !program_release_eq(&manifest.program_release, &instance.program_release)
            || manifest.service_package_digest != instance.service_package_digest
        {
            return Err(SnapshotError::ProgramMismatch(format!(
                "snapshot program/digest does not match instance `{actr_id}`"
            )));
        }

        // Gate 2: Snapshot schema version.
        if manifest.schema_version != SNAPSHOT_SCHEMA_VERSION {
            return Err(SnapshotError::SchemaVersionMismatch {
                expected: SNAPSHOT_SCHEMA_VERSION,
                found: manifest.schema_version,
            });
        }

        // Gate 3: Workspace fingerprint.
        let current_ws = match &instance.workspace {
            Some(binding) => Some(
                workspaces
                    .get(&binding.workspace_id)
                    .map_err(|e| SnapshotError::QuiesceFailed(e.to_string()))?,
            ),
            None => None,
        };
        let current_fp = current_ws.as_ref().map(workspace_fingerprint);
        if manifest.workspace_fingerprint != current_fp {
            return Err(SnapshotError::WorkspaceFingerprintMismatch {
                expected: current_fp,
                found: manifest.workspace_fingerprint,
            });
        }

        // Gate 4: Instance ActrId exact match.
        if manifest.actr_id != instance.actr_id {
            return Err(SnapshotError::IdentityMismatch {
                expected: instance.actr_id.clone(),
                found: manifest.actr_id.clone(),
            });
        }

        // Gate 5 & 6: Key availability + SHA-256 + AEAD integrity verification.
        let (workload_bundle, workspace_bundle) =
            self.verify_and_decrypt_layers(&snap_dir, &manifest)?;

        // Atomic restore into workload directories and Workspace directory.
        let instance_dir = lifecycle.instance_dir(actr_id);
        restore_workload_bundle(&instance_dir, &workload_bundle)?;
        let restored_ws_files =
            if let (Some(ws_record), Some(ws_bundle)) = (&current_ws, &workspace_bundle) {
                restore_directory_atomic(Path::new(&ws_record.locator), ws_bundle)?;
                ws_bundle.files.len()
            } else {
                0
            };

        Ok(RestoreOutcome {
            snapshot_id: snapshot_id.to_owned(),
            actr_id: actr_id.to_owned(),
            restored_workload_files: workload_bundle.files.len(),
            restored_workspace_files: restored_ws_files,
        })
    }

    /// Cross-identity / upgrade / rebind `import` with explicit user
    /// confirmation and key re-wrapping into the target instance's KEK domain.
    pub fn import_snapshot(
        &self,
        lifecycle: &LifecycleService,
        workspaces: &WorkspaceBroker,
        request: ImportSnapshotRequest,
    ) -> Result<ImportOutcome, SnapshotError> {
        if !request.user_confirmed {
            return Err(SnapshotError::UserConfirmationRequired);
        }

        let snap_dir = lifecycle
            .instance_dir(&request.source_actr_id)
            .join("snapshots")
            .join(&request.snapshot_id);
        let manifest_path = snap_dir.join(MANIFEST_FILE);
        if !manifest_path.exists() {
            return Err(SnapshotError::NotFound(request.snapshot_id.clone()));
        }
        let manifest = read_json::<SnapshotManifest>(&manifest_path)?;

        // Verify schema version, key availability, and cryptographic integrity.
        if manifest.schema_version != SNAPSHOT_SCHEMA_VERSION {
            return Err(SnapshotError::SchemaVersionMismatch {
                expected: SNAPSHOT_SCHEMA_VERSION,
                found: manifest.schema_version,
            });
        }
        let (workload_bundle, workspace_bundle) =
            self.verify_and_decrypt_layers(&snap_dir, &manifest)?;

        // Apply workload state to target instance.
        let target_dir = lifecycle.instance_dir(&request.target_actr_id);
        restore_workload_bundle(&target_dir, &workload_bundle)?;

        // Apply Workspace state to target Workspace if requested.
        let imported_ws_files = if let (Some(target_ws_id), Some(ws_bundle)) =
            (&request.target_workspace_id, &workspace_bundle)
        {
            let target_ws = workspaces
                .get(target_ws_id)
                .map_err(|e| SnapshotError::QuiesceFailed(e.to_string()))?;
            restore_directory_atomic(Path::new(&target_ws.locator), ws_bundle)?;
            ws_bundle.files.len()
        } else {
            0
        };

        // Re-wrap into a fresh baseline snapshot under the target instance's KEK
        // so the imported state remains recoverable even after the old instance is purged.
        let rewrapped =
            self.create_snapshot(lifecycle, workspaces, &request.target_actr_id, || Ok(()))?;

        Ok(ImportOutcome {
            target_actr_id: request.target_actr_id,
            target_workspace_id: request.target_workspace_id,
            imported_workload_files: workload_bundle.files.len(),
            imported_workspace_files: imported_ws_files,
            rewrapped_snapshot_id: rewrapped.snapshot_id,
        })
    }

    /// Host-driven offline Workspace export.
    ///
    /// Does NOT require the Service to be `Running`, does NOT execute Guest
    /// code, and does NOT depend on any instance KEK — so a quarantined or
    /// permanently purged Service's Workspace remains fully exportable.
    pub fn export_workspace_offline(
        &self,
        workspaces: &WorkspaceBroker,
        workspace_id: &str,
        export_kek: &[u8; 32],
        output_dir: &Path,
    ) -> Result<OfflineExportManifest, SnapshotError> {
        let record = workspaces
            .get(workspace_id)
            .map_err(|e| SnapshotError::QuiesceFailed(e.to_string()))?;

        // Ensure Workspace KEK exists independently of any Service instance.
        let _ws_kek = self
            .key_store
            .get_or_create_kek(&workspace_kek_id(workspace_id))?;

        let bundle = collect_directory_bundle(Path::new(&record.locator))?;
        let plain = serde_json::to_vec(&bundle)?;
        let export_id = format!("exp_{}", Uuid::new_v4().simple());
        let (ct, layer) = encrypt_layer(
            &plain,
            export_kek,
            &format!("export-kek:{export_id}"),
            EXPORT_BLOB_FILE,
            &format!("offline-export:{workspace_id}:{export_id}"),
        )?;

        fs::create_dir_all(output_dir)?;
        let manifest = OfflineExportManifest {
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            export_id,
            workspace_id: record.workspace_id.clone(),
            workspace_fingerprint: workspace_fingerprint(&record),
            display_name: record.display_name.clone(),
            layer,
            created_at_epoch_secs: now_epoch_secs(),
        };
        atomic_write_bytes(&output_dir.join(EXPORT_BLOB_FILE), &ct)?;
        atomic_write_json(&output_dir.join(EXPORT_MANIFEST_FILE), &manifest)?;
        Ok(manifest)
    }

    /// Decrypt and verify an offline Workspace export bundle into `target_dir`.
    pub fn extract_offline_export(
        export_dir: &Path,
        export_kek: &[u8; 32],
        target_dir: &Path,
    ) -> Result<usize, SnapshotError> {
        let manifest = read_json::<OfflineExportManifest>(&export_dir.join(EXPORT_MANIFEST_FILE))?;
        let ct = fs::read(export_dir.join(&manifest.layer.blob_file))?;
        let plain = decrypt_layer(
            &ct,
            &manifest.layer,
            export_kek,
            &format!(
                "offline-export:{}:{}",
                manifest.workspace_id, manifest.export_id
            ),
        )?;
        let bundle: FileBundle = serde_json::from_slice(&plain)?;
        fs::create_dir_all(target_dir)?;
        restore_directory_atomic(target_dir, &bundle)?;
        Ok(bundle.files.len())
    }

    fn verify_and_decrypt_layers(
        &self,
        snap_dir: &Path,
        manifest: &SnapshotManifest,
    ) -> Result<(FileBundle, Option<FileBundle>), SnapshotError> {
        let inst_kek = self
            .key_store
            .get_kek(&manifest.workload_layer.dek_envelope.kek_id)?
            .ok_or_else(|| {
                SnapshotError::KeyUnavailable(format!(
                    "missing instance KEK `{}`",
                    manifest.workload_layer.dek_envelope.kek_id
                ))
            })?;
        let workload_ct = fs::read(snap_dir.join(&manifest.workload_layer.blob_file))?;
        let workload_plain = decrypt_layer(
            &workload_ct,
            &manifest.workload_layer,
            &inst_kek,
            &format!("workload:{}:{}", manifest.actr_id, manifest.snapshot_id),
        )?;
        let workload_bundle: FileBundle = serde_json::from_slice(&workload_plain)?;

        let workspace_bundle = if let (Some(ws_meta), Some(ws_id)) =
            (&manifest.workspace_layer, &manifest.workspace_id)
        {
            let ws_kek = self
                .key_store
                .get_kek(&ws_meta.dek_envelope.kek_id)?
                .ok_or_else(|| {
                    SnapshotError::KeyUnavailable(format!(
                        "missing Workspace KEK `{}`",
                        ws_meta.dek_envelope.kek_id
                    ))
                })?;
            let ws_ct = fs::read(snap_dir.join(&ws_meta.blob_file))?;
            let ws_plain = decrypt_layer(
                &ws_ct,
                ws_meta,
                &ws_kek,
                &format!("workspace:{ws_id}:{}", manifest.snapshot_id),
            )?;
            Some(serde_json::from_slice::<FileBundle>(&ws_plain)?)
        } else {
            None
        };

        Ok((workload_bundle, workspace_bundle))
    }
}

fn encrypt_layer(
    plaintext: &[u8],
    kek: &[u8; 32],
    kek_id: &str,
    blob_file: &str,
    aad: &str,
) -> Result<(Vec<u8>, EncryptedLayerMeta), SnapshotError> {
    let mut dek = [0u8; 32];
    let mut data_nonce_bytes = [0u8; 12];
    let mut wrap_nonce_bytes = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut dek);
    rand::rngs::OsRng.fill_bytes(&mut data_nonce_bytes);
    rand::rngs::OsRng.fill_bytes(&mut wrap_nonce_bytes);

    let data_cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&dek));
    let ciphertext = data_cipher
        .encrypt(
            Nonce::from_slice(&data_nonce_bytes),
            Payload {
                msg: plaintext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| SnapshotError::KeyStore("AES-GCM layer encryption failed".into()))?;

    let wrap_cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(kek));
    let wrapped_dek = wrap_cipher
        .encrypt(
            Nonce::from_slice(&wrap_nonce_bytes),
            Payload {
                msg: &dek,
                aad: kek_id.as_bytes(),
            },
        )
        .map_err(|_| SnapshotError::KeyStore("AES-GCM DEK wrap failed".into()))?;

    let meta = EncryptedLayerMeta {
        blob_file: blob_file.to_owned(),
        nonce_b64: BASE64.encode(data_nonce_bytes),
        ciphertext_sha256: hex_sha256(&ciphertext),
        ciphertext_bytes: ciphertext.len() as u64,
        dek_envelope: WrappedDekEnvelope {
            kek_id: kek_id.to_owned(),
            nonce_b64: BASE64.encode(wrap_nonce_bytes),
            wrapped_dek_b64: BASE64.encode(wrapped_dek),
        },
    };
    Ok((ciphertext, meta))
}

fn decrypt_layer(
    ciphertext: &[u8],
    meta: &EncryptedLayerMeta,
    kek: &[u8; 32],
    aad: &str,
) -> Result<Vec<u8>, SnapshotError> {
    let actual_hash = hex_sha256(ciphertext);
    if actual_hash != meta.ciphertext_sha256 {
        return Err(SnapshotError::IntegrityMismatch(format!(
            "ciphertext SHA-256 mismatch for `{}`",
            meta.blob_file
        )));
    }
    let wrap_nonce = BASE64
        .decode(&meta.dek_envelope.nonce_b64)
        .map_err(|_| SnapshotError::IntegrityMismatch("invalid wrap nonce base64".into()))?;
    let wrapped_dek = BASE64
        .decode(&meta.dek_envelope.wrapped_dek_b64)
        .map_err(|_| SnapshotError::IntegrityMismatch("invalid wrapped DEK base64".into()))?;
    if wrap_nonce.len() != 12 {
        return Err(SnapshotError::IntegrityMismatch(
            "invalid wrap nonce length".into(),
        ));
    }
    let wrap_cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(kek));
    let dek = wrap_cipher
        .decrypt(
            Nonce::from_slice(&wrap_nonce),
            Payload {
                msg: &wrapped_dek,
                aad: meta.dek_envelope.kek_id.as_bytes(),
            },
        )
        .map_err(|_| SnapshotError::KeyUnavailable("failed to unwrap DEK with KEK".into()))?;
    if dek.len() != 32 {
        return Err(SnapshotError::KeyUnavailable(
            "unwrapped DEK has invalid length".into(),
        ));
    }

    let data_nonce = BASE64
        .decode(&meta.nonce_b64)
        .map_err(|_| SnapshotError::IntegrityMismatch("invalid layer nonce base64".into()))?;
    if data_nonce.len() != 12 {
        return Err(SnapshotError::IntegrityMismatch(
            "invalid layer nonce length".into(),
        ));
    }
    let data_cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&dek));
    data_cipher
        .decrypt(
            Nonce::from_slice(&data_nonce),
            Payload {
                msg: ciphertext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| {
            SnapshotError::IntegrityMismatch(format!(
                "AEAD authentication failed for `{}`",
                meta.blob_file
            ))
        })
}

fn collect_workload_bundle(instance_dir: &Path) -> Result<FileBundle, SnapshotError> {
    let mut files = BTreeMap::new();
    for subdir in ["actr-store", "workload-state"] {
        let dir = instance_dir.join(subdir);
        if dir.exists() {
            collect_recursive(&dir, &dir, subdir, &mut files)?;
        }
    }
    Ok(FileBundle { files })
}

fn collect_directory_bundle(root: &Path) -> Result<FileBundle, SnapshotError> {
    let mut files = BTreeMap::new();
    if root.exists() {
        collect_recursive(root, root, "", &mut files)?;
    }
    Ok(FileBundle { files })
}

fn collect_recursive(
    base: &Path,
    current: &Path,
    prefix: &str,
    out: &mut BTreeMap<String, String>,
) -> Result<(), SnapshotError> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(SnapshotError::UnsafePath(format!(
                "symlink not allowed in snapshot: {}",
                path.display()
            )));
        }
        if meta.is_dir() {
            collect_recursive(base, &path, prefix, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(base)
                .map_err(|e| SnapshotError::UnsafePath(e.to_string()))?;
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let key = if prefix.is_empty() {
                rel_str
            } else {
                format!("{prefix}/{rel_str}")
            };
            validate_relative_key(&key)?;
            out.insert(key, BASE64.encode(fs::read(&path)?));
        }
    }
    Ok(())
}

fn restore_workload_bundle(instance_dir: &Path, bundle: &FileBundle) -> Result<(), SnapshotError> {
    let mut store_files = BTreeMap::new();
    let mut state_files = BTreeMap::new();
    for (k, v) in &bundle.files {
        validate_relative_key(k)?;
        if let Some(rest) = k.strip_prefix("actr-store/") {
            store_files.insert(rest.to_owned(), v.clone());
        } else if let Some(rest) = k.strip_prefix("workload-state/") {
            state_files.insert(rest.to_owned(), v.clone());
        } else {
            return Err(SnapshotError::UnsafePath(format!(
                "unexpected workload bundle entry `{k}`"
            )));
        }
    }
    restore_directory_atomic(
        &instance_dir.join("actr-store"),
        &FileBundle { files: store_files },
    )?;
    restore_directory_atomic(
        &instance_dir.join("workload-state"),
        &FileBundle { files: state_files },
    )?;
    Ok(())
}

fn restore_directory_atomic(target: &Path, bundle: &FileBundle) -> Result<(), SnapshotError> {
    let parent = target
        .parent()
        .ok_or_else(|| SnapshotError::UnsafePath("target directory has no parent".into()))?;
    fs::create_dir_all(parent)?;
    let nonce = Uuid::new_v4().simple();
    let staging = parent.join(format!(".restore-stage-{nonce}"));
    let backup = parent.join(format!(".restore-bak-{nonce}"));
    fs::create_dir_all(&staging)?;

    let stage_result = (|| -> Result<(), SnapshotError> {
        for (rel, encoded) in &bundle.files {
            validate_relative_key(rel)?;
            let bytes = BASE64.decode(encoded).map_err(|_| {
                SnapshotError::IntegrityMismatch(format!("invalid base64 for `{rel}`"))
            })?;
            let dest = staging.join(rel);
            if let Some(p) = dest.parent() {
                fs::create_dir_all(p)?;
            }
            atomic_write_bytes(&dest, &bytes)?;
        }
        Ok(())
    })();

    if let Err(err) = stage_result {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }

    let had_existing = target.exists();
    if had_existing {
        fs::rename(target, &backup)?;
    }
    if let Err(err) = fs::rename(&staging, target) {
        if had_existing {
            let _ = fs::rename(&backup, target);
        }
        let _ = fs::remove_dir_all(&staging);
        return Err(err.into());
    }
    if had_existing {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(())
}

fn validate_relative_key(key: &str) -> Result<(), SnapshotError> {
    if key.is_empty() || key.starts_with('/') || key.contains('\0') {
        return Err(SnapshotError::UnsafePath(key.to_owned()));
    }
    for segment in key.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(SnapshotError::UnsafePath(key.to_owned()));
        }
    }
    Ok(())
}

fn program_release_eq(a: &ProgramRelease, b: &ProgramRelease) -> bool {
    a.publisher == b.publisher && a.name == b.name && a.version == b.version
}

fn hex_sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, SnapshotError> {
    let bytes = fs::read(path)?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), SnapshotError> {
    let bytes = serde_json::to_vec_pretty(value)?;
    atomic_write_bytes(path, &bytes)
}

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), SnapshotError> {
    let tmp = path.with_extension(format!("tmp-{}", Uuid::new_v4().simple()));
    let mut file = File::create(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}
