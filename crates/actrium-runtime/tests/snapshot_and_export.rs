//! End-to-end tests for dual-key encrypted snapshots, six-gate `restore`,
//! three-stage quota enforcement, cross-identity `import` with key re-wrap,
//! and host-driven offline Workspace export after permanent Service purge.

use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use actr_pack::{
    ACTR_PACKAGE_FORMAT_V2, ActrDescriptor, ActrPackageManifest, COMPONENT_PROFILE_V1,
    HostRequirements, PackageExtensions, PackageFileEntry, SignatureDescriptor, WorkloadDescriptor,
    WorkspaceAccess, WorkspaceRequirement, WorkspaceRequirements,
};
use actrium_runtime::{
    CreateLocalInstanceRequest, FileKeyStore, FileSnapshotKeyStore, ImportSnapshotRequest,
    LocalServiceManager, NoopWorkloadRunner, QuotaKind, SnapshotError, SnapshotManager,
    SnapshotManifest, SnapshotQuota, instance_kek_id, workspace_kek_id,
};
use tempfile::TempDir;

fn manifest_v(version: &str) -> ActrPackageManifest {
    ActrPackageManifest {
        format: ACTR_PACKAGE_FORMAT_V2.to_owned(),
        actr: ActrDescriptor {
            publisher: "notes.example".to_owned(),
            name: "team-notes".to_owned(),
            version: version.to_owned(),
            display_name: None,
        },
        workload: WorkloadDescriptor {
            profile: COMPONENT_PROFILE_V1.to_owned(),
            entry: "bin/service.wasm".to_owned(),
            config: BTreeMap::new(),
            http: BTreeMap::new(),
            rpc_contract: None,
            wasm: None,
            keel: None,
            oci: None,
        },
        host: HostRequirements {
            profile: "actr.host/1".to_owned(),
            api: "^1.0.0".to_owned(),
            required_capabilities: vec!["wasi.data.read-write".to_owned()],
            optional_capabilities: Vec::new(),
        },
        workspace: Some(WorkspaceRequirements {
            requirement: WorkspaceRequirement::Required,
            access: Some(WorkspaceAccess::ReadWrite),
            providers: vec!["managed-store".to_owned(), "local-folder".to_owned()],
        }),
        dependencies: BTreeMap::new(),
        extensions: PackageExtensions::default(),
        signature: SignatureDescriptor {
            algorithm: "ed25519".to_owned(),
            key_id: "actr-pub-0123456789abcdef".to_owned(),
        },
        files: vec![PackageFileEntry {
            path: "bin/service.wasm".to_owned(),
            role: "workload".to_owned(),
            media_type: "application/wasm".to_owned(),
            size: 16,
            sha256: "a".repeat(64),
        }],
    }
}

#[tokio::test]
async fn snapshot_restore_roundtrip_and_six_gate_enforcement() {
    let dir = TempDir::new().unwrap();
    let keys = Arc::new(FileKeyStore::open(dir.path().join("keys")).unwrap());
    let runner = Arc::new(NoopWorkloadRunner::default());
    let manager = LocalServiceManager::open(dir.path(), keys, runner).unwrap();

    let ws = manager
        .workspaces()
        .provision_managed("Team Docs", WorkspaceAccess::ReadWrite)
        .unwrap();
    let created = manager
        .create_instance(CreateLocalInstanceRequest {
            idempotency_key: "snap-inst-1".to_owned(),
            manifest: manifest_v("1.0.0"),
            service_package_digest: "sha256:pkg-v1".to_owned(),
            front_package_digest: None,
            workspace_id: Some(ws.workspace_id.clone()),
        })
        .await
        .unwrap();
    let actr_id = created.instance.actr_id.clone();

    // Populate both layers: instance private store + Workspace user data.
    let store_file = manager.lifecycle().store_dir(&actr_id).join("kv.bin");
    let state_file = manager
        .lifecycle()
        .instance_dir(&actr_id)
        .join("workload-state/cursor.txt");
    let ws_file = Path::new(&ws.locator).join("doc.md");
    fs::write(&store_file, b"SECRET_STORE_PAYLOAD_V1").unwrap();
    fs::write(&state_file, b"cursor=42").unwrap();
    fs::write(&ws_file, b"SECRET_WORKSPACE_NOTES_V1").unwrap();

    // Create dual-key encrypted snapshot.
    let snap = manager.create_snapshot(&actr_id).unwrap();
    let snap_dir = manager
        .lifecycle()
        .instance_dir(&actr_id)
        .join("snapshots")
        .join(&snap.snapshot_id);

    // Ciphertext blobs must never contain plaintext.
    let workload_ct = fs::read(snap_dir.join("workload.enc")).unwrap();
    let ws_ct = fs::read(snap_dir.join("workspace.enc")).unwrap();
    assert!(
        !workload_ct
            .windows(23)
            .any(|w| w == b"SECRET_STORE_PAYLOAD_V1")
    );
    assert!(!ws_ct.windows(25).any(|w| w == b"SECRET_WORKSPACE_NOTES_V1"));
    assert_eq!(
        snap.workload_layer.dek_envelope.kek_id,
        instance_kek_id(&actr_id)
    );
    assert_eq!(
        snap.workspace_layer.as_ref().unwrap().dek_envelope.kek_id,
        workspace_kek_id(&ws.workspace_id)
    );

    // Mutate live state and restore via six-gate validator.
    fs::write(&store_file, b"CORRUPTED").unwrap();
    fs::write(&ws_file, b"CORRUPTED_WS").unwrap();
    let restored = manager
        .restore_snapshot(&actr_id, &snap.snapshot_id)
        .unwrap();
    assert_eq!(restored.restored_workload_files, 2);
    assert_eq!(restored.restored_workspace_files, 1);
    assert_eq!(fs::read(&store_file).unwrap(), b"SECRET_STORE_PAYLOAD_V1");
    assert_eq!(fs::read(&state_file).unwrap(), b"cursor=42");
    assert_eq!(fs::read(&ws_file).unwrap(), b"SECRET_WORKSPACE_NOTES_V1");

    // Helper: mutate live state to a sentinel and assert failed restore leaves it untouched.
    fs::write(&ws_file, b"LIVE_SENTINEL").unwrap();
    let manifest_path = snap_dir.join("manifest.json");
    let orig_manifest_bytes = fs::read(&manifest_path).unwrap();

    // Gate 1: Program / package digest mismatch.
    let mut bad = snap.clone();
    bad.service_package_digest = "sha256:other-pkg".to_owned();
    fs::write(&manifest_path, serde_json::to_vec(&bad).unwrap()).unwrap();
    assert!(matches!(
        manager.restore_snapshot(&actr_id, &snap.snapshot_id),
        Err(actrium_runtime::LocalManagerError::Snapshot(
            SnapshotError::ProgramMismatch(_)
        ))
    ));
    assert_eq!(fs::read(&ws_file).unwrap(), b"LIVE_SENTINEL");

    // Gate 2: Schema version mismatch.
    let mut bad = snap.clone();
    bad.schema_version = 99;
    fs::write(&manifest_path, serde_json::to_vec(&bad).unwrap()).unwrap();
    assert!(matches!(
        manager.restore_snapshot(&actr_id, &snap.snapshot_id),
        Err(actrium_runtime::LocalManagerError::Snapshot(
            SnapshotError::SchemaVersionMismatch { found: 99, .. }
        ))
    ));

    // Gate 3: Workspace fingerprint mismatch (e.g. after rebind).
    let mut bad = snap.clone();
    bad.workspace_fingerprint = Some("different-fingerprint".to_owned());
    fs::write(&manifest_path, serde_json::to_vec(&bad).unwrap()).unwrap();
    assert!(matches!(
        manager.restore_snapshot(&actr_id, &snap.snapshot_id),
        Err(actrium_runtime::LocalManagerError::Snapshot(
            SnapshotError::WorkspaceFingerprintMismatch { .. }
        ))
    ));

    // Gate 4: Instance ActrId mismatch.
    let mut bad = snap.clone();
    bad.actr_id = "other-actr.local.actr.alt".to_owned();
    fs::write(&manifest_path, serde_json::to_vec(&bad).unwrap()).unwrap();
    assert!(matches!(
        manager.restore_snapshot(&actr_id, &snap.snapshot_id),
        Err(actrium_runtime::LocalManagerError::Snapshot(
            SnapshotError::IdentityMismatch { .. }
        ))
    ));

    // Restore valid manifest, then test Gate 6: Integrity hash tamper.
    fs::write(&manifest_path, &orig_manifest_bytes).unwrap();
    let mut tampered = workload_ct.clone();
    tampered[0] ^= 0xff;
    fs::write(snap_dir.join("workload.enc"), &tampered).unwrap();
    assert!(matches!(
        manager.restore_snapshot(&actr_id, &snap.snapshot_id),
        Err(actrium_runtime::LocalManagerError::Snapshot(
            SnapshotError::IntegrityMismatch(_)
        ))
    ));
    fs::write(snap_dir.join("workload.enc"), &workload_ct).unwrap();

    // Gate 5: Missing KEK must fail closed (never fall back to plaintext).
    manager.snapshots().purge_instance_key(&actr_id).unwrap();
    assert!(matches!(
        manager.restore_snapshot(&actr_id, &snap.snapshot_id),
        Err(actrium_runtime::LocalManagerError::Snapshot(
            SnapshotError::KeyUnavailable(_)
        ))
    ));
    assert_eq!(fs::read(&ws_file).unwrap(), b"LIVE_SENTINEL");
}

#[tokio::test]
async fn three_stage_quota_and_quiesce_timeout_leave_no_residue() {
    let dir = TempDir::new().unwrap();
    let keys = Arc::new(FileKeyStore::open(dir.path().join("keys")).unwrap());
    let runner = Arc::new(NoopWorkloadRunner::default());
    let manager = LocalServiceManager::open(dir.path(), keys, runner).unwrap();

    let ws = manager
        .workspaces()
        .provision_managed("Quota WS", WorkspaceAccess::ReadWrite)
        .unwrap();
    let created = manager
        .create_instance(CreateLocalInstanceRequest {
            idempotency_key: "quota-inst".to_owned(),
            manifest: manifest_v("1.0.0"),
            service_package_digest: "sha256:pkg-v1".to_owned(),
            front_package_digest: None,
            workspace_id: Some(ws.workspace_id.clone()),
        })
        .await
        .unwrap();
    let actr_id = created.instance.actr_id;
    fs::write(Path::new(&ws.locator).join("big.bin"), vec![7u8; 4096]).unwrap();

    let snap_keys = Arc::new(FileSnapshotKeyStore::open(dir.path().join("qkeys")).unwrap());

    // Stage 2: single snapshot byte cap rejects and cleans up `.tmp-*`.
    let tight_bytes = SnapshotManager::new(
        snap_keys.clone(),
        SnapshotQuota {
            max_single_bytes: 512,
            max_total_bytes: 1024,
            max_retained_count: 5,
        },
    );
    let err = tight_bytes
        .create_snapshot(manager.lifecycle(), manager.workspaces(), &actr_id, || {
            Ok(())
        })
        .unwrap_err();
    assert!(matches!(
        err,
        SnapshotError::QuotaExceeded {
            kind: QuotaKind::SingleSnapshotBytes,
            ..
        }
    ));
    let snaps_dir = manager.lifecycle().instance_dir(&actr_id).join("snapshots");
    assert_eq!(fs::read_dir(&snaps_dir).unwrap().count(), 0);

    // Quiesce timeout aborts cleanly without residue.
    let normal = SnapshotManager::new(
        snap_keys.clone(),
        SnapshotQuota {
            max_single_bytes: 1024 * 1024,
            max_total_bytes: 1024 * 1024,
            max_retained_count: 1,
        },
    );
    let timeout_err = normal
        .create_snapshot(manager.lifecycle(), manager.workspaces(), &actr_id, || {
            Err(SnapshotError::QuiesceTimeout(Duration::from_secs(5)))
        })
        .unwrap_err();
    assert!(matches!(timeout_err, SnapshotError::QuiesceTimeout(_)));

    // Commit 1 snapshot, then Stage 1 pre-flight count cap blocks BEFORE quiesce runs.
    let _first: SnapshotManifest = normal
        .create_snapshot(manager.lifecycle(), manager.workspaces(), &actr_id, || {
            Ok(())
        })
        .unwrap();
    let quiesce_called = AtomicBool::new(false);
    let count_err = normal
        .create_snapshot(manager.lifecycle(), manager.workspaces(), &actr_id, || {
            quiesce_called.store(true, Ordering::SeqCst);
            Ok(())
        })
        .unwrap_err();
    assert!(matches!(
        count_err,
        SnapshotError::QuotaExceeded {
            kind: QuotaKind::SnapshotCount,
            ..
        }
    ));
    assert!(!quiesce_called.load(Ordering::SeqCst));
}

#[tokio::test]
async fn cross_identity_import_rewraps_keys_and_offline_export_survives_purge() {
    let dir = TempDir::new().unwrap();
    let keys = Arc::new(FileKeyStore::open(dir.path().join("keys")).unwrap());
    let runner = Arc::new(NoopWorkloadRunner::default());
    let manager = LocalServiceManager::open(dir.path(), keys, runner).unwrap();

    let ws_v1 = manager
        .workspaces()
        .provision_managed("Notes v1", WorkspaceAccess::ReadWrite)
        .unwrap();
    let v1 = manager
        .create_instance(CreateLocalInstanceRequest {
            idempotency_key: "upgrade-v1".to_owned(),
            manifest: manifest_v("1.0.0"),
            service_package_digest: "sha256:pkg-v1".to_owned(),
            front_package_digest: None,
            workspace_id: Some(ws_v1.workspace_id.clone()),
        })
        .await
        .unwrap();
    let v1_id = v1.instance.actr_id.clone();
    fs::write(
        manager.lifecycle().store_dir(&v1_id).join("state.json"),
        b"{\"version\":1}",
    )
    .unwrap();
    fs::write(Path::new(&ws_v1.locator).join("readme.md"), b"User Data").unwrap();

    let v1_snap = manager.create_snapshot(&v1_id).unwrap();

    // Create v2 instance with a new ActrId and new Workspace.
    let ws_v2 = manager
        .workspaces()
        .provision_managed("Notes v2", WorkspaceAccess::ReadWrite)
        .unwrap();
    let v2 = manager
        .create_instance(CreateLocalInstanceRequest {
            idempotency_key: "upgrade-v2".to_owned(),
            manifest: manifest_v("2.0.0"),
            service_package_digest: "sha256:pkg-v2".to_owned(),
            front_package_digest: None,
            workspace_id: Some(ws_v2.workspace_id.clone()),
        })
        .await
        .unwrap();
    let v2_id = v2.instance.actr_id.clone();

    // Import without explicit user confirmation must be rejected.
    let unconfirmed = manager.import_snapshot(ImportSnapshotRequest {
        source_actr_id: v1_id.clone(),
        snapshot_id: v1_snap.snapshot_id.clone(),
        target_actr_id: v2_id.clone(),
        target_workspace_id: Some(ws_v2.workspace_id.clone()),
        user_confirmed: false,
    });
    assert!(matches!(
        unconfirmed,
        Err(actrium_runtime::LocalManagerError::Snapshot(
            SnapshotError::UserConfirmationRequired
        ))
    ));

    // Confirmed import transfers state and re-wraps under v2's KEK.
    let imported = manager
        .import_snapshot(ImportSnapshotRequest {
            source_actr_id: v1_id.clone(),
            snapshot_id: v1_snap.snapshot_id.clone(),
            target_actr_id: v2_id.clone(),
            target_workspace_id: Some(ws_v2.workspace_id.clone()),
            user_confirmed: true,
        })
        .unwrap();
    assert_eq!(imported.imported_workload_files, 1);
    assert_eq!(imported.imported_workspace_files, 1);
    assert_eq!(
        fs::read(manager.lifecycle().store_dir(&v2_id).join("state.json")).unwrap(),
        b"{\"version\":1}"
    );
    assert_eq!(
        fs::read(Path::new(&ws_v2.locator).join("readme.md")).unwrap(),
        b"User Data"
    );

    // Permanently purge v1: destroys v1's instance KEK, leaves Workspace v1 & its KEK intact.
    manager.trash_service(&v1_id).await.unwrap();
    manager.purge_service(&v1_id).await.unwrap();
    assert!(
        manager
            .snapshots()
            .key_store()
            .get_kek(&instance_kek_id(&v1_id))
            .unwrap()
            .is_none()
    );
    assert!(
        manager
            .snapshots()
            .key_store()
            .get_kek(&workspace_kek_id(&ws_v1.workspace_id))
            .unwrap()
            .is_some()
    );

    // v2's re-wrapped snapshot must STILL restore cleanly even after v1 is purged!
    fs::write(
        manager.lifecycle().store_dir(&v2_id).join("state.json"),
        b"BROKEN",
    )
    .unwrap();
    manager
        .restore_snapshot(&v2_id, &imported.rewrapped_snapshot_id)
        .unwrap();
    assert_eq!(
        fs::read(manager.lifecycle().store_dir(&v2_id).join("state.json")).unwrap(),
        b"{\"version\":1}"
    );

    // Host-driven offline export works on ws_v1 even though v1 is Deleted (never Running).
    let export_kek: [u8; 32] = rand::Rng::r#gen(&mut rand::rngs::OsRng);
    let export_dir = dir.path().join("offline-export");
    let export_manifest = manager
        .export_workspace_offline(&ws_v1.workspace_id, &export_kek, &export_dir)
        .unwrap();
    assert_eq!(export_manifest.workspace_id, ws_v1.workspace_id);

    // Verify encrypted export decrypts to exact original user files.
    let extracted_dir = dir.path().join("extracted");
    let count =
        SnapshotManager::extract_offline_export(&export_dir, &export_kek, &extracted_dir).unwrap();
    assert_eq!(count, 1);
    assert_eq!(
        fs::read(extracted_dir.join("readme.md")).unwrap(),
        b"User Data"
    );
}
