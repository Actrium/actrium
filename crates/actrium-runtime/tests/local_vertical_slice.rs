//! End-to-end verification of the Actrium v1 local vertical slice:
//! Local Service Manager + Workspace Broker (`[workspace]`, `exclusive-writer`)
//! + Local Realm (`<installation-id>.actr.alt`, embedded loopback signaling).
//!
//! Covers: AC-001, AC-002, AC-003, AC-008, AC-009, AC-013, AC-014, AC-019,
//! FR-SVC-005, FR-SVC-013, and FR-SEC-009.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    sync::Arc,
};

use actr_pack::{
    ACTR_PACKAGE_FORMAT_V2, ActrDescriptor, ActrPackageManifest, COMPONENT_PROFILE_V1,
    HostRequirements, PackageExtensions, PackageFileEntry, SignatureDescriptor, WorkloadDescriptor,
    WorkspaceAccess, WorkspaceRequirement, WorkspaceRequirements,
};
use actrium_core::realm_link::ActrUriError;
use actrium_runtime::{
    AttachRequest, CreateLocalInstanceRequest, FileKeyStore, LeaseMode, LifecycleState,
    LocalManagerError, LocalOpenOutcome, LocalRealmError, LocalServiceManager, LocalSessionSpec,
    NoopWorkloadRunner, ProgramRelease, Runtime, WorkspaceError,
};
use tempfile::TempDir;

fn service_manifest(workspace: Option<WorkspaceRequirements>) -> ActrPackageManifest {
    ActrPackageManifest {
        format: ACTR_PACKAGE_FORMAT_V2.to_owned(),
        actr: ActrDescriptor {
            publisher: "notes.example".to_owned(),
            name: "team-notes".to_owned(),
            version: "1.4.2".to_owned(),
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
        workspace,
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

fn session_spec() -> LocalSessionSpec {
    let mut routes = BTreeMap::new();
    routes.insert(
        "notes.v1.NotesService/GetNote".to_owned(),
        BTreeSet::from(["notes.read".to_owned()]),
    );
    LocalSessionSpec {
        allowed_front_actr_types: BTreeSet::from([
            "notes.example/team-notes-front@1.4.2".to_owned()
        ]),
        package_digest: vec![1; 32],
        guest_digest: vec![2; 32],
        protocol_fingerprint: vec![3; 32],
        supported_runtimes: vec![Runtime {
            actrium_version: "0.13".to_owned(),
            front_host_api: "1".to_owned(),
            keel_api: "1".to_owned(),
        }],
        program_capabilities: BTreeSet::from(["notes.read".to_owned()]),
        routes,
    }
}

fn attach_request(attach_id: &str) -> AttachRequest {
    AttachRequest {
        attach_id: attach_id.to_owned(),
        front_actr_id: String::new(),
        service_actr_id: String::new(),
        channel_id: String::new(),
        channel_transcript_digest: Vec::new(),
        program: ProgramRelease {
            publisher: "notes.example".to_owned(),
            name: "team-notes".to_owned(),
            version: "1.4.2".to_owned(),
        },
        package_digest: vec![1; 32],
        guest_digest: vec![2; 32],
        runtime: Runtime {
            actrium_version: "0.13".to_owned(),
            front_host_api: "1".to_owned(),
            keel_api: "1".to_owned(),
        },
        protocol_fingerprint: vec![3; 32],
        tab_session_nonce: vec![9; 32],
        requested_lease: LeaseMode::Exclusive,
        requested_capabilities: vec!["notes.read".to_owned()],
        challenge_response: Vec::new(),
    }
}

#[tokio::test]
async fn local_vertical_slice_end_to_end() {
    let dir = TempDir::new().unwrap();
    let keys = Arc::new(FileKeyStore::open(dir.path().join("keys")).unwrap());
    let runner = Arc::new(NoopWorkloadRunner::default());
    let manager = LocalServiceManager::open(dir.path(), keys.clone(), runner.clone()).unwrap();

    let manifest = service_manifest(Some(WorkspaceRequirements {
        requirement: WorkspaceRequirement::Required,
        access: Some(WorkspaceAccess::ReadWrite),
        providers: vec!["managed-store".to_owned(), "local-folder".to_owned()],
    }));

    // FR-SVC-013: creating without a required Workspace fails cleanly.
    let missing_ws = manager
        .create_instance(CreateLocalInstanceRequest {
            idempotency_key: "create-missing-ws".to_owned(),
            manifest: manifest.clone(),
            service_package_digest: "sha256:svc-digest-1".to_owned(),
            front_package_digest: Some("sha256:front-digest-1".to_owned()),
            workspace_id: None,
        })
        .await
        .unwrap_err();
    assert!(matches!(
        missing_ws,
        LocalManagerError::Workspace(WorkspaceError::ManifestMismatch(_))
    ));

    // Provision a managed Workspace and write user data to verify preservation.
    let ws = manager
        .workspaces()
        .provision_managed("My Notes", WorkspaceAccess::ReadWrite)
        .unwrap();
    let user_file = Path::new(&ws.locator).join("hello.md");
    fs::write(&user_file, b"# Important Notes").unwrap();

    // AC-001: create local instance with local Realm + managed Workspace.
    let created = manager
        .create_instance(CreateLocalInstanceRequest {
            idempotency_key: "create-notes-1".to_owned(),
            manifest: manifest.clone(),
            service_package_digest: "sha256:svc-digest-1".to_owned(),
            front_package_digest: Some("sha256:front-digest-1".to_owned()),
            workspace_id: Some(ws.workspace_id.clone()),
        })
        .await
        .unwrap();
    let actr_id = created.instance.actr_id.clone();
    assert!(created.realm_link.starts_with("actr://"));
    assert!(created.realm_link.contains(".actr.alt/"));
    assert!(!manager.realms().can_share_link(&created.realm_link));

    // AC-002: idempotent replay returns the exact same ActrId & Realm.
    let replayed = manager
        .create_instance(CreateLocalInstanceRequest {
            idempotency_key: "create-notes-1".to_owned(),
            manifest: manifest.clone(),
            service_package_digest: "sha256:svc-digest-1".to_owned(),
            front_package_digest: Some("sha256:front-digest-1".to_owned()),
            workspace_id: Some(ws.workspace_id.clone()),
        })
        .await
        .unwrap();
    assert_eq!(replayed.instance.actr_id, actr_id);
    assert_eq!(replayed.realm_link, created.realm_link);

    // AC-003: opening stopped local Service reports StoppedStartable, never creates a replacement.
    let opened_stopped = manager.open_local_link(&created.realm_link).unwrap();
    assert!(matches!(
        opened_stopped,
        LocalOpenOutcome::StoppedStartable { ref instance } if instance.actr_id == actr_id
    ));

    // Start Service: acquires Workspace lease, launches workload, registers on loopback signaling.
    let started = manager
        .start_service(&actr_id, &manifest, session_spec())
        .await
        .unwrap();
    assert_eq!(started.lifecycle_state, LifecycleState::Running);
    assert!(runner.is_running(&actr_id));
    assert!(manager.signaling().is_service_online(&actr_id));

    // AC-013: a second writable Service attempting to start on the same Workspace is rejected.
    let second = manager
        .create_instance(CreateLocalInstanceRequest {
            idempotency_key: "create-notes-2".to_owned(),
            manifest: manifest.clone(),
            service_package_digest: "sha256:svc-digest-1".to_owned(),
            front_package_digest: Some("sha256:front-digest-1".to_owned()),
            workspace_id: Some(ws.workspace_id.clone()),
        })
        .await
        .unwrap();
    let conflict = manager
        .start_service(&second.instance.actr_id, &manifest, session_spec())
        .await
        .unwrap_err();
    assert!(matches!(
        conflict,
        LocalManagerError::Workspace(WorkspaceError::LeaseConflict { .. })
    ));

    // AC-008 + FR-SVC-005: Front Attach via embedded signaling, sanitized Guest context, then Detach.
    let (attach_outcome, guest_ws) = manager
        .attach_front(
            &actr_id,
            "notes.example/team-notes-front@1.4.2",
            attach_request("attach-1"),
        )
        .await
        .unwrap();
    let guest_ws = guest_ws.expect("guest workspace context");
    assert_eq!(guest_ws.display_name, "My Notes");
    assert_eq!(guest_ws.mode, "read-write");

    manager
        .detach_front(&actr_id, &attach_outcome.response.session_id)
        .await
        .unwrap();
    assert_eq!(
        manager
            .lifecycle()
            .instance(&actr_id)
            .unwrap()
            .lifecycle_state,
        LifecycleState::Running
    );
    assert!(user_file.exists());

    // AC-009: full Actrium restart preserves installation_id and restores same ActrId.
    manager.stop_service(&actr_id).await.unwrap();
    drop(manager);

    let runner2 = Arc::new(NoopWorkloadRunner::default());
    let reopened = LocalServiceManager::open(dir.path(), keys, runner2.clone()).unwrap();
    reopened.recover().await.unwrap();
    let restarted = reopened
        .start_service(&actr_id, &manifest, session_spec())
        .await
        .unwrap();
    assert_eq!(restarted.actr_id, actr_id);
    assert_eq!(restarted.lifecycle_state, LifecycleState::Running);

    // AC-019: foreign `.actr.alt` link is rejected with LocalRealmForeign.
    let my_id = reopened.realms().installation_id();
    let foreign_id = if let Some(rest) = my_id.strip_prefix('a') {
        format!("b{rest}")
    } else {
        format!("a{}", &my_id[1..])
    };
    let foreign_link = format!("actr://{foreign_id}.actr.alt/{}", created.realm_id);
    let foreign_err = reopened.open_local_link(&foreign_link).unwrap_err();
    assert!(matches!(
        foreign_err,
        LocalManagerError::LocalRealm(LocalRealmError::Uri(ActrUriError::LocalRealmForeign(_)))
    ));

    // AC-014 + FR-SEC-009: Trash -> Restore keeps same ActrId; Purge writes tombstone & preserves Workspace.
    let trashed = reopened.trash_service(&actr_id).await.unwrap();
    assert_eq!(trashed.lifecycle_state, LifecycleState::Trashed);
    let restored = reopened.restore_service(&actr_id).await.unwrap();
    assert_eq!(restored.actr_id, actr_id);
    assert_eq!(restored.lifecycle_state, LifecycleState::Stopped);

    reopened.trash_service(&actr_id).await.unwrap();
    let tombstone = reopened.purge_service(&actr_id).await.unwrap();
    assert_eq!(tombstone.actr_id, actr_id);
    assert_eq!(tombstone.lifecycle_state, LifecycleState::Deleted);
    // Workspace file MUST still exist after Service purge!
    assert!(user_file.exists());
    assert_eq!(fs::read(&user_file).unwrap(), b"# Important Notes");
}
