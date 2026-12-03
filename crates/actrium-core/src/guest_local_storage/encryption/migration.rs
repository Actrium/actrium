use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OpenFlags, TransactionBehavior, params};

use super::{GuestLocalStorageError as Error, open_keyed, raw_key, safe_flags};

pub(super) fn is_legacy(path: &Path) -> Result<bool, Error> {
    let source = Connection::open_with_flags(path, safe_flags(OpenFlags::SQLITE_OPEN_READ_ONLY))?;
    match has_guest_tables(&source) {
        Err(error)
            if matches!(
                error.sqlite_error_code(),
                Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
            ) =>
        {
            Ok(false)
        }
        result => Ok(result?),
    }
}

fn has_guest_tables(connection: &Connection) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT count(*) = 5 FROM sqlite_schema WHERE type = 'table' AND name IN (
            'guest_local_storage', 'guest_publishers', 'guest_publisher_keys',
            'guest_storage_programs', 'guest_storage_copies'
         )",
        [],
        |row| row.get(0),
    )
}

pub(super) fn migrate(path: &Path, key: &[u8]) -> Result<(), Error> {
    let _lock = migration_lock(path)?;
    if !is_legacy(path)? {
        // Another Host completed the migration before we acquired the lock.
        return Ok(());
    }
    let directory = path.parent().ok_or_else(|| {
        migration_error("finding the storage directory", "missing parent directory")
    })?;
    let mut source = open_source(path)?;
    let temporary = tempfile::Builder::new()
        .prefix(".guest-storage-encrypted-")
        .tempfile_in(directory)
        .map_err(|error| migration_error("creating an encrypted copy", error))?;
    export(&mut source, temporary.path(), key)?;
    check_copy(temporary.path(), key)?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| migration_error("syncing the encrypted copy", error))?;
    temporary
        .persist(path)
        .map_err(|error| migration_error("replacing the legacy database", error.error))?;
    File::open(directory)
        .and_then(|file| file.sync_all())
        .map_err(|error| migration_error("syncing the storage directory", error))?;
    // Hold the legacy SQLite lock through replacement to exclude a running alpha build.
    drop(source);
    Ok(())
}

fn migration_lock(path: &Path) -> Result<File, Error> {
    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".migration.lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(lock_path)
        .map_err(|error| migration_error("opening the migration lock", error))?;
    lock.try_lock()
        .map_err(|error| migration_error("acquiring the migration lock", error))?;
    Ok(lock)
}

fn open_source(path: &Path) -> Result<Connection, Error> {
    let source = Connection::open_with_flags(path, safe_flags(OpenFlags::SQLITE_OPEN_READ_WRITE))?;
    source.busy_timeout(Duration::from_secs(2))?;
    source.pragma_update(None, "temp_store", "MEMORY")?;
    // SQLite checkpoints committed WAL pages and removes the legacy sidecars when leaving WAL.
    let mode: String =
        source.pragma_update_and_check(None, "journal_mode", "DELETE", |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("delete") {
        return Err(migration_error("checkpointing legacy storage", mode));
    }
    source.pragma_update(Some("main"), "locking_mode", "EXCLUSIVE")?;
    Ok(source)
}

fn export(source: &mut Connection, destination: &Path, key: &[u8]) -> Result<(), Error> {
    let destination = destination
        .to_str()
        .ok_or_else(|| migration_error("opening the encrypted copy", "invalid destination path"))?;
    let key = raw_key(key);
    let key_text = std::str::from_utf8(&*key)
        .map_err(|error| migration_error("encoding the database key", error))?;
    source.execute(
        "ATTACH DATABASE ?1 AS encrypted KEY ?2",
        params![destination, key_text],
    )?;
    copy_tables(source)?;
    source.execute_batch("DETACH DATABASE encrypted")?;
    Ok(())
}

fn copy_tables(source: &mut Connection) -> Result<(), Error> {
    let transaction = source.transaction_with_behavior(TransactionBehavior::Exclusive)?;
    let mode: String = transaction.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("delete") {
        return Err(migration_error("locking legacy storage", mode));
    }
    if !has_guest_tables(&transaction)? {
        return Err(migration_error(
            "validating legacy storage",
            "missing Guest storage tables",
        ));
    }
    transaction.query_row("SELECT sqlcipher_export('encrypted')", [], |_| Ok(()))?;
    let version: i64 = transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
    transaction.pragma_update(Some("encrypted"), "user_version", version)?;
    transaction.commit()?;
    Ok(())
}

fn check_copy(path: &Path, key: &[u8]) -> Result<(), Error> {
    let copy = open_keyed(path, key, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let integrity: String = copy.pragma_query_value(None, "integrity_check", |row| row.get(0))?;
    if integrity != "ok" || !has_guest_tables(&copy)? {
        return Err(migration_error(
            "validating the encrypted copy",
            "database integrity check failed",
        ));
    }
    Ok(())
}

fn migration_error(operation: &str, error: impl std::fmt::Display) -> Error {
    Error::DatabaseFailure(format!(
        "Guest storage migration failed while {operation}: {error}"
    ))
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn a_full_destination_preserves_the_legacy_database() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory
            .path()
            .canonicalize()
            .unwrap()
            .join("legacy.sqlite");
        let legacy = crate::GuestLocalStorage::new(path.display().to_string());
        legacy
            .set_item("origin".into(), "key".into(), "saved value".into())
            .unwrap();
        drop(legacy);
        let before = std::fs::read(&path).unwrap();

        let mut source = open_source(&path).unwrap();
        let destination = path.with_file_name("encrypted.sqlite");
        File::create(&destination).unwrap();
        source
            .execute(
                "ATTACH DATABASE ?1 AS encrypted KEY ?2",
                params![destination.to_str().unwrap(), "test-key"],
            )
            .unwrap();
        source
            .pragma_update(Some("encrypted"), "max_page_count", 1)
            .unwrap();
        assert!(
            matches!(
                copy_tables(&mut source),
                Err(Error::DatabaseFailure(ref error)) if error.contains("database or disk is full")
            ),
            "the export should fail when the encrypted destination is full"
        );
        drop(source);

        assert_eq!(std::fs::read(&path).unwrap(), before);
        migrate(&path, &[42; 32]).unwrap();
        assert!(!is_legacy(&path).unwrap());
    }
}
