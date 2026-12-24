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
    assert!(request("two", "read").is_err());
    assert_eq!(request("one", "get").unwrap(), result);
    assert_eq!(request("one", "read").unwrap(), r#""YWJj""#);
    let stage = |origin: &str| {
        db.stage_file(
            origin.into(),
            file["fileId"].as_str().unwrap().into(),
            dir.path().to_string_lossy().into_owned(),
        )
    };
    assert!(stage("two").is_err());
    assert_eq!(std::fs::read(stage("one").unwrap()).unwrap(), b"abcabc");
    request("one", "remove").unwrap();
    assert!(request("one", "get").is_err());
}

#[test]
fn quotas_include_pending_files_and_do_not_cross_origins() {
    use actrium_core::GuestLocalStorageError::QuotaExceeded;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db").to_string_lossy().into_owned();
    let db = GuestLocalStorage::new(path.clone());
    let other = GuestLocalStorage::new(path.clone());
    let write =
        |offset| json!({"action":"write","transfer":1,"offset":offset,"base64":"YQ=="}).to_string();
    let max = 256 * 1024 * 1024;
    db.file_operation("one".into(), "a".into(), write(0))
        .unwrap();
    // Seed the counters at the boundary without writing a GiB of fixtures.
    let sql = rusqlite::Connection::open(path).unwrap();
    sql.execute("UPDATE guest_files SET size=?1", [max])
        .unwrap();
    assert!(matches!(
        db.file_operation("one".into(), "a".into(), write(max)),
        Err(QuotaExceeded)
    ));
    for document in ["b", "c", "d"] {
        db.file_operation("one".into(), document.into(), write(0))
            .unwrap();
        sql.execute("UPDATE guest_files SET size=?1", [max])
            .unwrap();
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
    let db = GuestLocalStorage::new(":memory:".into());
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
