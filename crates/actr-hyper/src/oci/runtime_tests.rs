use super::*;

#[test]
fn authorized_output_is_retained_in_the_private_local_file() {
    let dir = tempfile::tempdir().unwrap();
    let sender = local_guest_log(dir.path()).unwrap();
    let marker = "synthetic-guest-output-local-only";
    sender
        .try_send(Event::Log {
            stream: super::super::supervisor::LogStream::Stderr,
            message: marker.to_owned(),
        })
        .unwrap();
    drop(sender);
    let path = dir.path().join("guest.log");
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        if fs::read_to_string(&path).unwrap().contains(marker) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Guest log writer timed out"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, 0o600);
}
