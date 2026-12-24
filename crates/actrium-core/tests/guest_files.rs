use actrium_core::GuestLocalStorage;
use serde_json::{Value, json};

#[test]
fn private_files_survive_restart_and_are_scoped_to_origin() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db").to_string_lossy().into_owned();
    let open = || GuestLocalStorage::new(path.clone());
    let db = open();
    let write =
        |offset| json!({"action":"write","transfer":1,"offset":offset,"base64":"YWJj"}).to_string();
    db.file_operation("one".into(), "tab".into(), write(0))
        .unwrap();
    assert!(
        db.file_operation("one".into(), "tab".into(), write(1))
            .is_err()
    );
    db.file_operation("one".into(), "tab".into(), write(3))
        .unwrap();
    let finish =
        json!({"action":"finish","transfer":1,"offset":6,"name":"a.txt","type":"text/plain"});
    assert!(
        db.file_operation("one".into(), "other".into(), finish.to_string())
            .is_err()
    );
    let result = db
        .file_operation("one".into(), "tab".into(), finish.to_string())
        .unwrap();
    let file: Value = serde_json::from_str(&result).unwrap();
    drop(db);
    let db = open();
    let request = |origin: &str, action: &str| {
        db.file_operation(
            origin.into(),
            "new".into(),
            json!({"action":action,"fileId":file["fileId"],"offset":0}).to_string(),
        )
    };
    assert!(request("two", "get").is_err());
    assert_eq!(request("one", "get").unwrap(), result);
    let resolve =
        |origin: &str| db.stored_file_path(origin.into(), file["fileId"].as_str().unwrap().into());
    assert!(resolve("two").is_err());
    let original = std::path::PathBuf::from(resolve("one").unwrap());
    assert_eq!(original.file_name().unwrap(), "a.txt");
    assert!(original.starts_with(dir.path().join("GuestStorage")));
    assert_eq!(std::fs::read(&original).unwrap(), b"abcabc");
    assert_eq!(resolve("one").unwrap(), original.to_string_lossy());
    assert!(!dir.path().join("store.db").exists());
    request("two", "remove").unwrap();
    assert!(original.exists());
    request("one", "remove").unwrap();
    assert!(request("one", "get").is_err());
    assert!(!original.exists());
}

#[test]
fn quotas_include_pending_files_and_do_not_cross_origins() {
    use actrium_core::GuestFileError::QuotaExceeded;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db").to_string_lossy().into_owned();
    let db = GuestLocalStorage::new(path.clone());
    let other = GuestLocalStorage::new(path.clone());
    let write =
        |offset| json!({"action":"write","transfer":1,"offset":offset,"base64":"YQ=="}).to_string();
    let max = 256 * 1024 * 1024;
    db.file_operation("one".into(), "a".into(), write(0))
        .unwrap();
    let root = std::fs::read_dir(dir.path().join("GuestStorage"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let extend = || {
        for entry in std::fs::read_dir(root.join("tmp")).unwrap() {
            let path = entry.unwrap().path().join("part");
            std::fs::OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_len(max)
                .unwrap();
        }
    };
    extend();
    assert!(matches!(
        db.file_operation("one".into(), "a".into(), write(max)),
        Err(QuotaExceeded)
    ));
    for document in ["b", "c", "d"] {
        db.file_operation("one".into(), document.into(), write(0))
            .unwrap();
        extend();
    }
    assert!(matches!(
        other.file_operation("one".into(), "e".into(), write(0)),
        Err(QuotaExceeded)
    ));
    other
        .file_operation("two".into(), "e".into(), write(0))
        .unwrap();
    db.file_operation(
        "one".into(),
        "a".into(),
        json!({"action":"abort","transfer":1}).to_string(),
    )
    .unwrap();
    other
        .file_operation("one".into(), "e".into(), write(0))
        .unwrap();
}

#[test]
fn invalid_names_and_partial_transfers_never_publish() {
    let dir = tempfile::tempdir().unwrap();
    let db = GuestLocalStorage::new(dir.path().join("profile.db").to_string_lossy().into_owned());
    let call = |request: Value| db.file_operation("one".into(), "tab".into(), request.to_string());
    call(json!({"action":"abort","transfer":5})).unwrap();
    call(json!({"action":"write","transfer":5,"offset":0,"base64":"YQ=="})).unwrap();
    for (name, offset) in [("../unsafe", 1), ("unsafe", 2), ("", 1)] {
        assert!(
            call(json!({"action":"finish","transfer":5,"offset":offset,"name":name,"type":""}))
                .is_err()
        );
    }
    call(json!({"action":"abort","transfer":5})).unwrap();
    assert!(call(json!({"action":"finish","transfer":5,"offset":1,"name":"a","type":""})).is_err());
    call(json!({"action":"finish","transfer":6,"offset":0,"name":"empty","type":""})).unwrap();
}

#[test]
fn parallel_documents_cannot_both_claim_the_last_byte() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.db").to_string_lossy().into_owned();
    let request = json!({"action":"write","transfer":1,"offset":0,"base64":"YQ=="}).to_string();
    let db = GuestLocalStorage::new(path.clone());
    for doc in ["a", "b", "c", "d"] {
        db.file_operation("origin".into(), doc.into(), request.clone())
            .unwrap();
    }
    let root = std::fs::read_dir(dir.path().join("GuestStorage"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    for (index, entry) in std::fs::read_dir(root.join("tmp")).unwrap().enumerate() {
        let part = entry.unwrap().path().join("part");
        std::fs::OpenOptions::new()
            .write(true)
            .open(part)
            .unwrap()
            .set_len(256 * 1024 * 1024 - u64::from(index == 0))
            .unwrap();
    }
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|s| {
        let start = |doc: &str| {
            let store = GuestLocalStorage::new(path.clone());
            barrier.wait();
            store.file_operation("origin".into(), doc.into(), request.clone())
        };
        let a = s.spawn(move || start("x"));
        let b = s.spawn(move || start("y"));
        let results = [a.join().unwrap(), b.join().unwrap()];
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|r| matches!(r, Err(actrium_core::GuestFileError::QuotaExceeded)))
                .count(),
            1
        );
    });
}

#[test]
fn abandoned_transfers_expire_without_touching_committed_files() {
    use std::fs::{self, FileTimes, OpenOptions};
    use std::time::{Duration, SystemTime};
    let dir = tempfile::tempdir().unwrap();
    let store = GuestLocalStorage::new(dir.path().join("guest.db").to_string_lossy().into_owned());
    let call = |value: Value| {
        store
            .file_operation("one".into(), "tab".into(), value.to_string())
            .unwrap()
    };
    let write =
        |transfer| call(json!({"action":"write","transfer":transfer,"offset":0,"base64":"YWJj"}));
    write(1);
    let result = call(
        json!({"action":"finish","transfer":1,"offset":3,"name":"abc.txt","type":"text/plain"}),
    );
    let metadata: Value = serde_json::from_str(&result).unwrap();
    let original = store
        .stored_file_path("one".into(), metadata["fileId"].as_str().unwrap().into())
        .unwrap();
    write(2);
    let root = fs::read_dir(dir.path().join("GuestStorage"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let part = fs::read_dir(root.join("tmp"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("part");
    let times = FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(7200));
    OpenOptions::new()
        .write(true)
        .open(&part)
        .unwrap()
        .set_times(times)
        .unwrap();
    write(3);
    assert!(!part.exists());
    call(json!({"action":"abort","transfer":3}));
    assert_eq!(fs::read_dir(root.join("tmp")).unwrap().count(), 0);
    assert_eq!(fs::read(original).unwrap(), b"abc");
}

#[cfg(unix)]
#[test]
fn refuses_a_redirected_storage_root() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("GuestStorage")).unwrap();
    let store = GuestLocalStorage::new(dir.path().join("guest.db").to_string_lossy().into_owned());
    let request = json!({"action":"write","transfer":1,"offset":0,"base64":"YQ=="});
    assert!(
        store
            .file_operation("origin".into(), "tab".into(), request.to_string())
            .is_err()
    );
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[test]
fn interrupted_publish_is_reclaimed_before_another_write() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        GuestLocalStorage::new(dir.path().join("profile.db").to_string_lossy().into_owned());
    let write = |transfer| {
        let input = json!({"action":"write","transfer":transfer,"offset":0,"base64":"YWJj"});
        store
            .file_operation("one".into(), "tab".into(), input.to_string())
            .unwrap();
    };
    write(1);
    let root = std::fs::read_dir(dir.path().join("GuestStorage"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let pending = std::fs::read_dir(root.join("tmp"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    // Simulate termination between the two renames in finish.
    std::fs::create_dir(pending.join("content")).unwrap();
    std::fs::rename(pending.join("part"), pending.join("content/a.txt")).unwrap();
    write(2);
    assert!(!pending.exists());
    assert_eq!(std::fs::read_dir(root.join("files")).unwrap().count(), 0);
}
