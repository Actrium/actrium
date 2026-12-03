#![cfg(all(target_os = "macos", feature = "guest-storage-sqlcipher"))]

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Barrier;
use std::thread;

#[path = "support/publisher_storage.rs"]
mod support;

use actr_protocol::KeyStatus::Active;
use actrium_core::{GuestLocalStorage, GuestLocalStorageError, has_legacy_guest_storage};
use rusqlite::{Connection, config::DbConfig};

const ORIGIN: &str = "encrypted-test-origin";
const KEY: &str = "encrypted-test-item-key";
const VALUE: &str = "encrypted-test-item-value";
const DATABASE_KEY: [u8; 32] = [42; 32];

fn assert_no_plaintext(path: &Path) {
    let bytes = fs::read(path).unwrap();
    assert!(!bytes.starts_with(b"SQLite format 3\0"));
    for secret in [ORIGIN, KEY, VALUE] {
        assert!(
            !bytes
                .windows(secret.len())
                .any(|window| window == secret.as_bytes())
        );
    }
}

#[test]
fn encrypted_database_survives_reopen_and_rejects_other_readers() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("guest.sqlite");
    let store = GuestLocalStorage::new_encrypted(path.display().to_string(), DATABASE_KEY.to_vec())
        .unwrap();
    store
        .set_item(ORIGIN.into(), KEY.into(), VALUE.into())
        .unwrap();
    drop(store);

    assert_no_plaintext(&path);
    let before = fs::read(&path).unwrap();
    let sqlite = Command::new("/usr/bin/sqlite3")
        .arg("-readonly")
        .arg(&path)
        .arg("SELECT value FROM guest_local_storage")
        .output()
        .unwrap();
    assert!(
        !sqlite.status.success(),
        "plain SQLite could read the encrypted database"
    );
    assert!(matches!(
        GuestLocalStorage::new_encrypted(path.display().to_string(), vec![1; 32]),
        Err(GuestLocalStorageError::DatabaseUnlockFailed)
    ));
    assert_eq!(fs::read(&path).unwrap(), before);

    let reopened =
        GuestLocalStorage::new_encrypted(path.display().to_string(), DATABASE_KEY.to_vec())
            .unwrap();
    assert_eq!(
        reopened
            .get_item(ORIGIN.into(), KEY.into())
            .unwrap()
            .as_deref(),
        Some(VALUE)
    );
}

#[test]
fn invalid_key_never_creates_a_database() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("guest.sqlite");
    assert!(matches!(
        GuestLocalStorage::new_encrypted(path.display().to_string(), vec![1; 31]),
        Err(GuestLocalStorageError::DatabaseUnlockFailed)
    ));
    assert!(!path.exists());
}

#[test]
fn migrates_a_plaintext_database_with_committed_wal_data() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("guest.sqlite");
    let identity = seed_legacy_publisher(&path);
    write_uncheckpointed_guest_data(&path);
    assert!(
        !fs::read(&path)
            .unwrap()
            .windows(VALUE.len())
            .any(|part| part == VALUE.as_bytes())
    );
    assert!(path.with_extension("sqlite-wal").exists());

    assert!(has_legacy_guest_storage(path.display().to_string()).unwrap());
    let migrated =
        GuestLocalStorage::new_encrypted(path.display().to_string(), DATABASE_KEY.to_vec())
            .unwrap();
    assert_eq!(
        migrated
            .get_item(ORIGIN.into(), KEY.into())
            .unwrap()
            .as_deref(),
        Some(VALUE)
    );
    let publisher = migrated
        .accepted_publishers(vec!["publisher.example".into()])
        .unwrap();
    assert_eq!(
        publisher[0].storage_identity.as_deref(),
        Some(identity.as_str())
    );
    drop(migrated);
    assert!(!has_legacy_guest_storage(path.display().to_string()).unwrap());
    assert_no_plaintext(&path);
    assert!(!path.with_extension("sqlite-wal").exists());
    assert!(!path.with_extension("sqlite-shm").exists());
}

fn seed_legacy_publisher(path: &Path) -> String {
    let legacy = GuestLocalStorage::new(path.display().to_string());
    legacy
        .set_item(ORIGIN.into(), KEY.into(), "before-wal".into())
        .unwrap();
    let (root, package) = (support::key(1), support::key(2));
    let profile = support::profile(
        1,
        ("root", &root),
        &[("root", &root, Active)],
        &[(&package, Active)],
        serde_json::json!([]),
    );
    support::accepted(&legacy, profile)
}

fn write_uncheckpointed_guest_data(path: &Path) {
    let connection = Connection::open(path).unwrap();
    connection
        .pragma_update(None, "journal_mode", "WAL")
        .unwrap();
    connection
        .pragma_update(None, "wal_autocheckpoint", 0)
        .unwrap();
    connection
        .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .unwrap();
    connection
        .execute("UPDATE guest_local_storage SET value = ?1", [VALUE])
        .unwrap();
}

#[test]
fn plaintext_with_a_writer_is_preserved_and_can_be_retried() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("guest.sqlite");
    let legacy = GuestLocalStorage::new(path.display().to_string());
    legacy
        .set_item(ORIGIN.into(), KEY.into(), VALUE.into())
        .unwrap();
    drop(legacy);
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch("BEGIN IMMEDIATE").unwrap();
    let before = fs::read(&path).unwrap();

    assert!(
        GuestLocalStorage::new_encrypted(path.display().to_string(), DATABASE_KEY.to_vec())
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    connection.execute_batch("ROLLBACK").unwrap();
    drop(connection);

    let reopened =
        GuestLocalStorage::new_encrypted(path.display().to_string(), DATABASE_KEY.to_vec())
            .unwrap();
    assert_eq!(
        reopened
            .get_item(ORIGIN.into(), KEY.into())
            .unwrap()
            .as_deref(),
        Some(VALUE)
    );
}

#[test]
fn unrelated_plaintext_database_is_preserved() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("guest.sqlite");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch("CREATE TABLE unrelated (value TEXT);")
        .unwrap();
    drop(connection);
    let before = fs::read(&path).unwrap();

    assert!(
        GuestLocalStorage::new_encrypted(path.display().to_string(), DATABASE_KEY.to_vec())
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn concurrent_initial_open_uses_the_same_database_key() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("guest.sqlite");
    let barrier = Barrier::new(4);
    thread::scope(|scope| {
        for index in 0..4 {
            let barrier = &barrier;
            let path = &path;
            scope.spawn(move || {
                barrier.wait();
                let store = GuestLocalStorage::new_encrypted(
                    path.display().to_string(),
                    DATABASE_KEY.to_vec(),
                )
                .unwrap();
                store
                    .set_item(index.to_string(), KEY.into(), VALUE.into())
                    .unwrap();
            });
        }
    });
    let store = GuestLocalStorage::new_encrypted(path.display().to_string(), DATABASE_KEY.to_vec())
        .unwrap();
    for index in 0..4 {
        assert_eq!(
            store
                .get_item(index.to_string(), KEY.into())
                .unwrap()
                .as_deref(),
            Some(VALUE)
        );
    }
}
