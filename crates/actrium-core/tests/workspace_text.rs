#![cfg(target_os = "macos")]

use actrium_core::{GuestFileError, GuestLocalStorage};
use serde_json::{Value, json};

fn call(db: &GuestLocalStorage, origin: &str, input: Value) -> Result<Value, GuestFileError> {
    let reply = db.file_operation(origin.into(), "doc".into(), input.to_string())?;
    Ok(serde_json::from_str(&reply).unwrap())
}

fn store(dir: &tempfile::TempDir) -> GuestLocalStorage {
    GuestLocalStorage::new(dir.path().join("store.db").to_string_lossy().into_owned())
}

#[test]
fn text_changes_keep_identity_and_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    let meta = call(
        &db,
        "a",
        json!({"action":"writeText","name":"notes.md","content":"\u{e9}\r\nabc abc"}),
    )
    .unwrap();
    let id = &meta["fileId"];
    let path = db
        .stored_file_path("a".into(), id.as_str().unwrap().into())
        .unwrap();
    let edit = json!({"action":"editText","fileId":id,"oldString":"abc","newString":"$1🐈","replaceAll":true});
    assert!(call(&db, "b", edit.clone()).is_err());
    let result = call(&db, "a", edit).unwrap();
    assert_eq!(result["replacements"], 2);
    assert_eq!(result["fileId"], *id);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "\u{e9}\r\n$1🐈 $1🐈"
    );
    drop(db);
    let db = store(&dir);
    let updated = call(&db, "a", json!({"action":"get","fileId":id})).unwrap();
    assert_eq!(updated["size"], "\u{e9}\r\n$1🐈 $1🐈".len());
    call(
        &db,
        "a",
        json!({"action":"editText","fileId":id,"oldString":"\u{e9}","newString":""}),
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "\r\n$1🐈 $1🐈");
    let empty = call(
        &db,
        "a",
        json!({"action":"writeText","fileId":id,"content":""}),
    )
    .unwrap();
    assert_eq!(empty["fileId"], *id);
    assert_eq!(empty["name"], "notes.md");
    assert_eq!(std::fs::read(path).unwrap(), b"");
}

#[test]
fn failed_edits_leave_the_imported_copy_intact() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    call(
        &db,
        "a",
        json!({"action":"write","transfer":1,"offset":0,"base64":"YWJjYWJj"}),
    )
    .unwrap();
    let meta = call(
        &db,
        "a",
        json!({"action":"finish","transfer":1,"offset":6,"name":"notes.txt","type":"text/plain"}),
    )
    .unwrap();
    let id = &meta["fileId"];
    let path = db
        .stored_file_path("a".into(), id.as_str().unwrap().into())
        .unwrap();
    for old in ["", "missing", "abc"] {
        let edit = json!({"action":"editText","fileId":id,"oldString":old,"newString":"new"});
        assert!(call(&db, "a", edit).is_err());
    }
    for invalid in [
        json!({"action":"writeText","name":"../file","content":"x"}),
        json!({"action":"writeText","name":"other","fileId":id,"content":"x"}),
        json!({"action":"writeText","content":"x"}),
    ] {
        assert!(call(&db, "a", invalid).is_err());
    }
    assert_eq!(std::fs::read(&path).unwrap(), b"abcabc");
    std::fs::write(&path, [0xff; 6]).unwrap();
    assert!(
        call(
            &db,
            "a",
            json!({"action":"editText","fileId":id,"oldString":"a","newString":"b"})
        )
        .is_err()
    );
    let rewrite = json!({"action":"writeText","fileId":id,"content":"new"});
    assert!(call(&db, "a", rewrite).is_err());
    assert_eq!(std::fs::read(path).unwrap(), [0xff; 6]);
}

#[test]
fn replacement_quota_charges_only_growth_and_includes_pending_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    let meta = call(
        &db,
        "a",
        json!({"action":"writeText","name":"a.txt","content":"abc"}),
    )
    .unwrap();
    let id = &meta["fileId"];
    let path = std::path::PathBuf::from(
        db.stored_file_path("a".into(), id.as_str().unwrap().into())
            .unwrap(),
    );
    let tmp = path.ancestors().nth(4).unwrap().join("tmp");
    let pending = tmp.join("pending");
    std::fs::create_dir(&pending).unwrap();
    std::fs::File::create(pending.join("part"))
        .unwrap()
        .set_len((1 << 30) - 3)
        .unwrap();
    let write = |value| {
        call(
            &db,
            "a",
            json!({"action":"writeText","fileId":id,"content":value}),
        )
    };
    assert!(matches!(write("abcd"), Err(GuestFileError::QuotaExceeded)));
    assert_eq!(std::fs::read(&path).unwrap(), b"abc");
    write("def").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"def");
    write("a").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"a");
}

#[test]
fn abandoned_text_writes_are_not_counted_as_resumable_uploads() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    let meta = call(
        &db,
        "a",
        json!({"action":"writeText","name":"a.txt","content":"a"}),
    )
    .unwrap();
    let path = std::path::PathBuf::from(
        db.stored_file_path("a".into(), meta["fileId"].as_str().unwrap().into())
            .unwrap(),
    );
    let interrupted = path
        .ancestors()
        .nth(4)
        .unwrap()
        .join("tmp/.text-interrupted");
    std::fs::create_dir(&interrupted).unwrap();
    std::fs::File::create(interrupted.join("part"))
        .unwrap()
        .set_len(1 << 30)
        .unwrap();
    call(
        &db,
        "a",
        json!({"action":"writeText","fileId":meta["fileId"],"content":"ab"}),
    )
    .unwrap();
    assert!(!interrupted.exists());
}

fn save_text(db: &GuestLocalStorage, size: usize) -> Value {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let chunk = 256 * 1024;
    for offset in (0..size).step_by(chunk) {
        let base64 = STANDARD.encode(vec![b'a'; chunk.min(size - offset)]);
        call(
            db,
            "a",
            json!({"action":"write","transfer":1,"offset":offset,"base64":base64}),
        )
        .unwrap();
    }
    call(db,"a",json!({"action":"finish","transfer":1,"offset":size,"name":"large.txt","type":"text/plain"})).unwrap()
}

#[test]
fn text_mutations_bound_both_input_and_expansion_without_limiting_storage() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    let limit = 16 * 1024 * 1024;
    let at_limit = save_text(&db, limit);
    let over_limit = save_text(&db, limit + 1);
    let edit = |meta: &Value| {
        call(
            &db,
            "a",
            json!({"action":"editText","fileId":meta["fileId"],"oldString":"a","newString":"aa","replaceAll":true}),
        )
    };
    let rewrite = |meta: &Value| {
        call(
            &db,
            "a",
            json!({"action":"writeText","fileId":meta["fileId"],"content":"x"}),
        )
    };
    for rejected in [edit(&at_limit), edit(&over_limit), rewrite(&over_limit)] {
        assert!(rejected.unwrap_err().to_string().contains("16 MiB"));
    }
    for meta in [&at_limit, &over_limit] {
        assert_eq!(
            call(&db, "a", json!({"action":"get","fileId":meta["fileId"]})).unwrap(),
            *meta
        );
    }
    assert_eq!(rewrite(&at_limit).unwrap()["size"], 1);
}
