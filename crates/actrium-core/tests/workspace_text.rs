#![cfg(any(target_os = "macos", windows))]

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

fn import_bytes(db: &GuestLocalStorage, bytes: &[u8]) -> Value {
    use base64::{Engine, engine::general_purpose::STANDARD};
    const CHUNK: usize = 256 * 1024;
    for (index, chunk) in bytes.chunks(CHUNK).enumerate() {
        let request = json!({
            "action":"write", "transfer":1, "offset":index * CHUNK, "base64":STANDARD.encode(chunk)
        });
        call(db, "a", request).unwrap();
    }
    let finish = json!({
        "action":"finish", "transfer":1, "offset":bytes.len(), "name":"large.txt", "type":"text/plain"
    });
    call(db, "a", finish).unwrap()
}

fn stored_path(db: &GuestLocalStorage, meta: &Value) -> std::path::PathBuf {
    db.stored_file_path("a".into(), meta["fileId"].as_str().unwrap().into())
        .unwrap()
        .into()
}

#[test]
fn text_edits_share_the_storage_limit_and_never_publish_an_oversized_result() {
    use std::io::{Read, Seek, SeekFrom};
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    let limit = 256 * 1024 * 1024;
    let meta = import_bytes(&db, &[b'a'; 1024]);
    let id = &meta["fileId"];
    let path = stored_path(&db, &meta);
    let edit = |old: &str, new: &str| {
        call(
            &db,
            "a",
            json!({"action":"editText","fileId":id,"oldString":old,"newString":new,"replaceAll":true}),
        )
    };
    let append = |line: &str| {
        call(
            &db,
            "a",
            json!({"action":"editText","fileId":id,"insertAt":"end","newString":line}),
        )
    };

    let grown = edit("a", &"b".repeat(256 * 1024 - 1)).unwrap();
    assert_eq!(grown["size"], limit - 1024);
    assert_eq!(grown["replacements"], 1024);
    let suffix = "x".repeat(1022);
    assert_eq!(append(&suffix).unwrap()["size"], limit);
    assert!(matches!(append("more"), Err(GuestFileError::QuotaExceeded)));
    assert!(matches!(
        edit("b", &"c".repeat(4096)),
        Err(GuestFileError::QuotaExceeded)
    ));
    let mut file = std::fs::File::open(&path).unwrap();
    assert_eq!(file.metadata().unwrap().len(), limit);
    file.seek(SeekFrom::End(-1025)).unwrap();
    let mut tail = String::new();
    file.read_to_string(&mut tail).unwrap();
    assert_eq!(tail, format!("b\n{suffix}\n"));
    assert_eq!(edit(&suffix, "ok").unwrap()["size"], limit - 1020);
    call(
        &db,
        "a",
        json!({"action":"writeText","fileId":id,"content":"rewritten"}),
    )
    .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"rewritten");
}

#[test]
fn matches_span_chunks_and_keep_non_overlapping_semantics() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    let chunk = 256 * 1024;
    let old = format!("\u{732b}{}🐈", "x".repeat(chunk + 5));
    let original = format!("{}{old}{old}aaaaa", "b".repeat(chunk - 1));
    let meta = import_bytes(&db, original.as_bytes());
    let path = stored_path(&db, &meta);
    let edit = |old: &str, new: &str, all: bool| {
        call(
            &db,
            "a",
            json!({"action":"editText","fileId":meta["fileId"],"oldString":old,"newString":new,"replaceAll":all}),
        )
    };
    assert!(
        edit(&old, "bad", false)
            .unwrap_err()
            .to_string()
            .contains("Multiple matches")
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    assert_eq!(edit(&old, "yes", true).unwrap()["replacements"], 2);
    assert_eq!(edit("aa", "", true).unwrap()["replacements"], 2);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        format!("{}yesyesa", "b".repeat(chunk - 1))
    );
}

#[test]
fn every_split_of_a_multibyte_match_agrees_with_literal_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    let old = "\u{732b}🐈ab\u{732b}";
    for split in 0..=old.len() {
        let prefix = "z".repeat(256 * 1024 - split);
        let original = format!("{prefix}{old}🐈ab\u{732b}{old}");
        let meta = import_bytes(&db, original.as_bytes());
        let request = json!({"action":"editText","fileId":meta["fileId"],
            "oldString":old,"newString":"X","replaceAll":true});
        let result = call(&db, "a", request).unwrap();
        assert_eq!(result["replacements"], original.matches(old).count());
        assert_eq!(
            std::fs::read_to_string(stored_path(&db, &meta)).unwrap(),
            original.replace(old, "X"),
            "split {split}"
        );
    }
}

#[test]
fn inserts_handle_crlf_split_at_a_chunk_and_an_unterminated_last_line() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    let prefix = "x".repeat(256 * 1024 - 1);
    let text = format!("{prefix}\r\nlast");
    let meta = import_bytes(&db, text.as_bytes());
    let path = stored_path(&db, &meta);
    for at in [json!(1), json!(3), json!("start")] {
        call(
            &db,
            "a",
            json!({"action":"editText","fileId":meta["fileId"],"insertAt":at,"newString":"new"}),
        )
        .unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        format!("new\r\n{prefix}\r\nnew\r\nlast\r\nnew\r\n")
    );
}

#[test]
fn invalid_late_bytes_abort_all_edits_and_remove_the_stage() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    let mut data = vec![b'x'; 256 * 1024 + 7];
    data[0] = b'a';
    for byte in [0, 0xff, 0xf0] {
        *data.last_mut().unwrap() = byte;
        let meta = import_bytes(&db, &data);
        let id = &meta["fileId"];
        let path = stored_path(&db, &meta);
        let tmp = path.ancestors().nth(4).unwrap().join("tmp");
        for request in [
            json!({"action":"editText","fileId":id,"oldString":"a","newString":"A"}),
            json!({"action":"editText","fileId":id,"insertAt":"start","newString":"A"}),
            json!({"action":"writeText","fileId":id,"content":"A"}),
        ] {
            assert!(call(&db, "a", request).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), data);
            assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0);
        }
    }
}

#[test]
fn insert_lines_preserves_original_bytes_and_file_identity() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    let original = (1..=16384)
        .map(|n| format!("Line {n:05} | Actrium attachment preview test...................\n"))
        .collect::<String>();
    assert_eq!(original.len(), 1024 * 1024);
    let meta = import_bytes(&db, original.as_bytes());
    let id = &meta["fileId"];
    let path = stored_path(&db, &meta);
    let insert = |at: Value, text: &str| json!({"action":"editText","fileId":id,"insertAt":at,"newString":text});
    let result = call(&db, "a", insert(json!("end"), "123123")).unwrap();
    assert_eq!(result["fileId"], *id);
    assert_eq!(result["replacements"], 1);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{original}123123\n")
    );
    call(&db, "a", insert(json!(8192), "middle")).unwrap();
    call(&db, "a", insert(json!("start"), "first")).unwrap();
    let mut expected = original;
    expected.insert_str(8192 * 64, "middle\n");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("first\n{expected}123123\n")
    );
}

#[test]
fn insertion_respects_bom_crlf_and_rejects_ambiguous_edits() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    let meta = call(
        &db,
        "a",
        json!({"action":"writeText","name":"a.txt","content":"\u{feff}one\r\ntwo"}),
    )
    .unwrap();
    let id = &meta["fileId"];
    let path = db
        .stored_file_path("a".into(), id.as_str().unwrap().into())
        .unwrap();
    let insert =
        |at: Value| json!({"action":"editText","fileId":id,"insertAt":at,"newString":"add"});
    for bad in [json!(0), json!(-1), json!(3), json!("middle"), json!(null)] {
        assert!(call(&db, "a", insert(bad)).is_err());
    }
    let mut mixed = insert(json!("end"));
    mixed["oldString"] = json!("one");
    assert!(call(&db, "a", mixed).is_err());
    assert!(call(&db, "b", insert(json!("end"))).is_err());
    for at in [json!("start"), json!(2), json!("end")] {
        call(&db, "a", insert(at)).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "\u{feff}add\r\none\r\nadd\r\ntwo\r\nadd\r\n"
    );
}

#[cfg(windows)]
#[test]
fn locked_destination_rejects_edits_without_publishing_new_metadata() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    let meta = import_bytes(&db, b"old");
    let path = stored_path(&db, &meta);
    let locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .unwrap();
    let edit = json!({"action":"editText","fileId":meta["fileId"],"oldString":"old","newString":"updated"});
    assert!(call(&db, "a", edit.clone()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
    assert_eq!(
        call(&db, "a", json!({"action":"get","fileId":meta["fileId"]})).unwrap(),
        meta
    );
    drop(locked);
    assert_eq!(call(&db, "a", edit).unwrap()["size"], 7);
    assert_eq!(std::fs::read(path).unwrap(), b"updated");
}

#[cfg(windows)]
#[test]
fn interrupted_metadata_update_recovers_only_the_committed_version() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(&dir);
    let meta = import_bytes(&db, b"old");
    let path = stored_path(&db, &meta);
    let folder = path.parent().unwrap().parent().unwrap();
    let pending = folder.join("metadata.pending");
    let mut updated = meta.clone();
    updated["size"] = json!(7);
    let get = json!({"action":"get","fileId":meta["fileId"]});
    std::fs::write(&pending, updated.to_string()).unwrap();
    assert_eq!(call(&db, "a", get.clone()).unwrap(), meta);
    assert!(!pending.exists());
    std::fs::write(&pending, updated.to_string()).unwrap();
    std::fs::write(&path, b"updated").unwrap();
    assert_eq!(call(&db, "a", get.clone()).unwrap(), updated);
    assert!(!pending.exists());
    std::fs::write(&path, b"unexpected").unwrap();
    assert!(call(&db, "a", get).is_err());
}
