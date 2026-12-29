#![cfg(any(target_os = "macos", windows))]

use actrium_core::stage_reference_text;
use serde_json::json;
use std::fs;

#[test]
fn reference_edits_stage_the_same_utf8_operations_without_touching_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("original");
    let id = uuid::Uuid::new_v4();
    let original = "a\r\na\r\n";
    fs::write(&source, original).unwrap();
    let cases = [
        (
            json!({"action":"editText","fileId":id,"insertAt":1,"newString":"new"}),
            "a\r\nnew\r\na\r\n",
            1,
        ),
        (
            json!({"action":"editText","fileId":id,"oldString":"a","newString":"b","replaceAll":true}),
            "b\r\nb\r\n",
            2,
        ),
        (
            json!({"action":"writeText","fileId":id,"content":"updated"}),
            "updated",
            0,
        ),
    ];
    for (i, (request, expected, count)) in cases.into_iter().enumerate() {
        let output = dir.path().join(i.to_string());
        let result = stage_reference_text(
            source.display().to_string(),
            output.display().to_string(),
            request.to_string(),
            600_000,
        )
        .unwrap();
        assert_eq!(result, count);
        assert_eq!(fs::read_to_string(output).unwrap(), expected);
        assert_eq!(fs::read_to_string(&source).unwrap(), original);
    }
}

#[test]
fn reference_staging_rejects_ambiguous_edits_invalid_text_and_existing_output() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("original");
    let id = uuid::Uuid::new_v4();
    let stage = |target: &str, request: serde_json::Value| {
        stage_reference_text(
            source.display().to_string(),
            dir.path().join(target).display().to_string(),
            request.to_string(),
            600_000,
        )
    };
    fs::write(&source, "aa").unwrap();
    let write = json!({"action":"writeText","fileId":id,"content":"ok"});
    assert!(stage("original", write.clone()).is_err());
    assert!(
        stage(
            "new",
            json!({"action":"writeText","name":"new","content":"x"})
        )
        .is_err()
    );
    assert!(
        stage(
            "edit",
            json!({"action":"editText","fileId":id,"oldString":"a","newString":"b"})
        )
        .is_err()
    );
    assert_eq!(fs::read_to_string(&source).unwrap(), "aa");
    fs::write(&source, [255]).unwrap();
    assert!(stage("rewrite", write).is_err());
    assert_eq!(fs::read(&source).unwrap(), vec![255]);
}

#[test]
fn reference_edits_cross_the_private_file_limit_in_both_directions() {
    use std::io::{Read, Seek, SeekFrom, Write};

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("original");
    let edited = dir.path().join("edited");
    let rewritten = dir.path().join("rewritten");
    let mut input = fs::File::create(&source).unwrap();
    let chunk = vec![b'a'; 256 * 1024];
    for _ in 0..1024 {
        input.write_all(&chunk).unwrap();
    }
    drop(input);
    let id = uuid::Uuid::new_v4();
    let insert = json!({"action":"editText","fileId":id,"insertAt":"end","newString":"end"});
    let count = stage_reference_text(
        source.display().to_string(),
        edited.display().to_string(),
        insert.to_string(),
        600_000,
    )
    .unwrap();
    assert_eq!(count, 1);
    let mut file = fs::File::open(&edited).unwrap();
    assert_eq!(file.metadata().unwrap().len(), 256 * 1024 * 1024 + 5);
    file.seek(SeekFrom::End(-6)).unwrap();
    let mut tail = [0; 6];
    file.read_exact(&mut tail).unwrap();
    assert_eq!(&tail, b"a\nend\n");

    let rewrite = json!({"action":"writeText","fileId":id,"content":"ok"});
    stage_reference_text(
        edited.display().to_string(),
        rewritten.display().to_string(),
        rewrite.to_string(),
        600_000,
    )
    .unwrap();
    assert_eq!(fs::read(rewritten).unwrap(), b"ok");
    assert_eq!(fs::metadata(source).unwrap().len(), 256 * 1024 * 1024);
}

#[test]
fn expired_reference_edit_never_creates_output() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let output = dir.path().join("output");
    fs::write(&source, "original").unwrap();
    let change = json!({"action":"writeText","fileId":uuid::Uuid::new_v4(),"content":"new"});
    let result = stage_reference_text(
        source.display().to_string(),
        output.display().to_string(),
        change.to_string(),
        0,
    );
    assert!(
        matches!(result, Err(actrium_core::GuestFileError::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut)
    );
    assert!(!output.exists());
    assert_eq!(fs::read(source).unwrap(), b"original");
}
