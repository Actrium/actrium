//! Dedicated child subreaper for one container.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const OUTPUT_LIMIT: u64 = 256 * 1024;
const LOG_CHUNK: usize = 1024;
const LOG_QUEUE: usize = 64;

#[derive(Serialize, Deserialize)]
pub(super) struct Launch {
    pub runtime: PathBuf,
    pub bundle: PathBuf,
    pub cgroup: PathBuf,
    pub instance: String,
    pub image_lock: PathBuf,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guest_log: bool,
    #[serde(default)]
    pub standard_cuda: Option<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum LogStream {
    Stdout,
    Stderr,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(super) enum Event {
    Running { pid: i32 },
    Exited(GuestExit),
    Log { stream: LogStream, message: String },
    LogsDropped { count: u64 },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(super) struct GuestExit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub oom_killed: bool,
}

fn send_event(stdout: &mut impl Write, event: Event) -> Result<()> {
    serde_json::to_writer(&mut *stdout, &event)?;
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    Ok(())
}

/// Run the host-owned supervisor contract used by the OCI backend.
#[doc(hidden)]
pub fn supervisor_main() -> Result<()> {
    let launch_path = std::env::args_os()
        .nth(1)
        .context("missing OCI launch file")?;
    let launch_path = Path::new(&launch_path);
    let bundle = launch_path
        .parent()
        .context("missing OCI bundle directory")?;
    let live = File::open(bundle.join("owner.lock"))?;
    live.lock_shared()?;
    // Reopen the launch record under the lock. If GC won after the host
    // exited, the record no longer exists and this helper must not start.
    let config: Launch = serde_json::from_reader(File::open(launch_path)?)?;
    ensure!(
        config.bundle == bundle,
        "OCI launch record does not match its bundle"
    );
    // The helper parents both OCI runtime commands and orphaned container init
    // processes. This setting is confined to the dedicated helper process.
    let ret = unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) };
    if ret != 0 {
        return Err(io::Error::last_os_error()).context("enable OCI subreaper");
    }
    let image = File::open(&config.image_lock)?;
    image.lock_shared()?;
    let (parent_lost, parent) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = io::stdin().read(&mut [0]);
        let _ = parent_lost.send(());
    });

    // Hold the physical slot through cleanup even if the host exits early.
    let _gpu = config
        .standard_cuda
        .as_deref()
        .map(actr_config::standard_cuda::acquire)
        .transpose()?;
    let result = start_and_wait(&config, parent);
    let clean = cleanup(&config);
    if clean.is_ok() {
        fs::write(config.bundle.join("stopped"), [])?;
    }
    result.and(clean)
}

fn start_and_wait(config: &Launch, parent: mpsc::Receiver<()>) -> Result<()> {
    let (log_tx, log_rx) = mpsc::sync_channel(LOG_QUEUE);
    let dropped = Arc::new(AtomicU64::new(0));
    let bundle = config.bundle.to_str().context("invalid OCI bundle path")?;
    invoke(
        config,
        &["create", "--bundle", bundle, &config.instance],
        Some((&log_tx, &dropped)),
    )?;
    let state = invoke(config, &["state", &config.instance], None)?;
    let state: serde_json::Value = serde_json::from_slice(&state)?;
    let policy = fs::read_to_string(config.bundle.join("config/syd/oci/default.syd-3"))?;
    ensure!(
        state["annotations"]["org.exherbo.syd.config"].as_str() == Some(&policy),
        "Syd did not apply the configured OCI policy"
    );
    let pid = state["pid"]
        .as_i64()
        .and_then(|pid| i32::try_from(pid).ok().filter(|pid| *pid > 0))
        .context("Syd did not report a valid container init PID")?;
    ensure!(
        process_in_cgroup(pid, &config.cgroup)?,
        "container init is outside its cgroup"
    );
    fs::write(config.bundle.join("init.pid"), pid.to_string())?;
    if parent.try_recv().is_ok() {
        bail!("OCI host stopped during container creation");
    }
    invoke(config, &["start", &config.instance], None)?;
    let mut stdout = io::stdout().lock();
    send_event(&mut stdout, Event::Running { pid })?;

    loop {
        // Limit each batch so log floods cannot delay lifecycle supervision.
        for _ in 0..LOG_QUEUE {
            match log_rx.try_recv() {
                Ok(event) => send_event(&mut stdout, event)?,
                Err(_) => break,
            }
        }
        let count = dropped.swap(0, Ordering::Relaxed);
        if count > 0 {
            send_event(&mut stdout, Event::LogsDropped { count })?;
        }
        if let Some(status) = reap_init(pid)? {
            // Give the pipe readers a bounded opportunity to forward the
            // Guest's final output before publishing the terminal event.
            if config.guest_log {
                let deadline = Instant::now() + Duration::from_millis(50);
                for _ in 0..LOG_QUEUE {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    match log_rx.recv_timeout(remaining) {
                        Ok(event) => send_event(&mut stdout, event)?,
                        Err(_) => break,
                    }
                }
                let count = dropped.swap(0, Ordering::Relaxed);
                if count > 0 {
                    send_event(&mut stdout, Event::LogsDropped { count })?;
                }
            }
            let exit = guest_exit(config, status);
            let published = send_event(&mut stdout, Event::Exited(exit));
            let recorded = record_exit(config, exit);
            return published.and(recorded);
        }
        match parent.recv_timeout(Duration::from_millis(50)) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

pub(super) fn process_in_cgroup(pid: i32, cgroup: &Path) -> Result<bool> {
    let expected = cgroup
        .strip_prefix("/sys/fs/cgroup")
        .context("expected cgroup v2 path")?;
    let membership = fs::read_to_string(format!("/proc/{pid}/cgroup"))?;
    Ok(membership.lines().any(|line| {
        line.strip_prefix("0::")
            .and_then(|entry| Path::new(entry).strip_prefix("/").ok())
            == Some(expected)
    }))
}

/// Syd's init can parent the actual executable inside the container.
pub(super) fn guest_peer(pid: i32, init: i32, group: &Path) -> bool {
    let mut candidate = pid;
    for _ in 0..64 {
        if candidate <= 1 || !process_in_cgroup(candidate, group).unwrap_or(false) {
            return false;
        }
        if candidate == init {
            return true;
        }
        let Ok(status) = fs::read_to_string(format!("/proc/{candidate}/status")) else {
            return false;
        };
        let Some(parent) = status
            .lines()
            .find_map(|line| line.strip_prefix("PPid:"))
            .and_then(|value| value.trim().parse::<i32>().ok())
        else {
            return false;
        };
        if parent == candidate {
            return false;
        }
        candidate = parent;
    }
    false
}

pub(super) fn cleanup(config: &Launch) -> Result<()> {
    // Use only the private cgroup allocated to this instance.
    if config.cgroup.exists() {
        let _ = invoke(config, &["kill", "--all", &config.instance, "TERM"], None);
        if !wait_empty(&config.cgroup, Duration::from_secs(1))? {
            fs::write(config.cgroup.join("cgroup.kill"), b"1")?;
            ensure!(
                wait_empty(&config.cgroup, COMMAND_TIMEOUT)?,
                "OCI cgroup remains populated"
            );
        }
    }
    if let Ok(pid) = fs::read_to_string(config.bundle.join("init.pid")) {
        if let Ok(pid) = pid.parse() {
            if let Ok(Some(status)) = reap_init(pid) {
                record_exit(config, guest_exit(config, status))?;
            }
        }
    }
    invoke(config, &["delete", "--force", &config.instance], None)?;
    reap_orphans();
    Ok(())
}

fn guest_exit(config: &Launch, status: ExitStatus) -> GuestExit {
    use std::os::unix::process::ExitStatusExt;

    // The runtime puts every Guest process directly in this private cgroup.
    let oom_killed =
        fs::read_to_string(config.cgroup.join("memory.events.local")).is_ok_and(|events| {
            events
                .lines()
                .find_map(|line| line.strip_prefix("oom_kill "))
                .and_then(|count| count.parse::<u64>().ok())
                .is_some_and(|count| count > 0)
        });
    GuestExit {
        code: status.code(),
        signal: status.signal(),
        oom_killed,
    }
}

fn record_exit(config: &Launch, exit: GuestExit) -> Result<()> {
    fs::write(config.bundle.join("init-exit"), serde_json::to_vec(&exit)?)?;
    Ok(())
}

pub(super) fn wait_empty(group: &Path, duration: Duration) -> Result<bool> {
    let deadline = Instant::now() + duration;
    loop {
        match fs::read_to_string(group.join("cgroup.events")) {
            Ok(events) if events.lines().any(|line| line == "populated 0") => return Ok(true),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error.into()),
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn reap_init(pid: i32) -> Result<Option<ExitStatus>> {
    use std::os::unix::process::ExitStatusExt;

    let mut status = 0;
    // The PID is obtained from Syd and checked against the private cgroup.
    let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
    match result {
        n if n == pid => Ok(Some(ExitStatus::from_raw(status))),
        0 => Ok(None),
        _ => Err(io::Error::last_os_error()).context("reap the container init"),
    }
}

fn reap_orphans() {
    let mut status = 0;
    // The dedicated helper has no unrelated child processes.
    while unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) } > 0 {}
}

fn invoke(
    config: &Launch,
    args: &[&str],
    logs: Option<(&mpsc::SyncSender<Event>, &Arc<AtomicU64>)>,
) -> Result<Vec<u8>> {
    let log = tempfile::tempfile_in(&config.bundle)?;
    let mut read_output = log.try_clone()?;
    let mut cmd = Command::new(&config.runtime);
    cmd.env_clear()
        .env("HOME", &config.bundle)
        .env("PATH", "/usr/bin:/bin")
        .env("SYD_LOG", "warn")
        .env("SYD_LOG_FD", "2")
        .env("XDG_CONFIG_HOME", config.bundle.join("config"))
        .env("XDG_RUNTIME_DIR", config.bundle.join("run"))
        .arg("--root")
        .arg(config.bundle.join("state"))
        .args(args)
        .stdin(Stdio::null());
    if args[0] == "create" {
        configure_guest_output(&mut cmd, config.guest_log, logs)?;
    } else {
        cmd.stdout(log).stderr(Stdio::null());
    }
    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "syd-oci {} failed: {status}", args[0]);
            use std::io::Seek;
            read_output.rewind()?;
            let mut output = Vec::new();
            read_output
                .take(OUTPUT_LIMIT + 1)
                .read_to_end(&mut output)?;
            ensure!(
                output.len() as u64 <= OUTPUT_LIMIT,
                "Syd response exceeds its limit"
            );
            return Ok(output);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("syd-oci {} timed out", args[0]);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn configure_guest_output(
    cmd: &mut Command,
    enabled: bool,
    logs: Option<(&mpsc::SyncSender<Event>, &Arc<AtomicU64>)>,
) -> Result<()> {
    // Syd rejects a read-only SYD_LOG_FD with EBADFD (77). During create,
    // fd 2 belongs to the Guest, so it must not carry Syd diagnostics even
    // when Guest logging is enabled. Disable Syd's logger for create only.
    cmd.env("SYD_LOG_FD", "-1");
    if enabled {
        let (logs, dropped) = logs.context("missing Guest log channel")?;
        let (out, stdout) = io::pipe()?;
        let (err, stderr) = io::pipe()?;
        for (pipe, stream) in [(out, LogStream::Stdout), (err, LogStream::Stderr)] {
            let logs = logs.clone();
            let dropped = Arc::clone(dropped);
            std::thread::spawn(move || drain_log(pipe, stream, logs, dropped));
        }
        cmd.stdout(stdout).stderr(stderr);
    } else {
        // Keep Guest output writable while discarding it without a log channel.
        let null = open_discard_device(Path::new("/dev/null"))?;
        cmd.stdout(null.try_clone()?).stderr(null);
    }
    Ok(())
}

fn open_discard_device(path: &Path) -> Result<File> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};

    // Open nonblocking so an unexpected FIFO cannot stall the supervisor.
    let file = fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .context("open Guest output null device")?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.file_type().is_char_device()
            && libc::major(metadata.rdev()) == 1
            && libc::minor(metadata.rdev()) == 3,
        "unexpected Guest output null device"
    );
    Ok(file)
}

fn drain_log(
    mut pipe: io::PipeReader,
    stream: LogStream,
    logs: mpsc::SyncSender<Event>,
    dropped: Arc<AtomicU64>,
) {
    let mut buffer = [0; LOG_CHUNK];
    while let Ok(count) = pipe.read(&mut buffer) {
        if count == 0 {
            break;
        }
        let event = Event::Log {
            stream,
            message: String::from_utf8_lossy(&buffer[..count]).into_owned(),
        };
        match logs.try_send(event) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => {
                dropped.fetch_add(1, Ordering::Relaxed);
            }
            Err(mpsc::TrySendError::Disconnected(_)) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_never_uses_guest_stderr_for_syd_diagnostics() {
        let (tx, _rx) = mpsc::sync_channel(LOG_QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        for enabled in [false, true] {
            let mut cmd = Command::new("/bin/sh");
            cmd.env("SYD_LOG_FD", "2");
            let logs = enabled.then_some((&tx, &dropped));
            configure_guest_output(&mut cmd, enabled, logs).unwrap();
            assert_eq!(
                cmd.get_envs()
                    .find(|(key, _)| *key == "SYD_LOG_FD")
                    .and_then(|(_, value)| value),
                Some(std::ffi::OsStr::new("-1"))
            );
        }
    }

    #[test]
    fn ungranted_output_is_discarded() {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};

        let (tx, rx) = mpsc::sync_channel(LOG_QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c")
            .arg("printf guest-output; printf guest-error >&2; IFS= read -r ready")
            .stdin(Stdio::piped());
        configure_guest_output(&mut cmd, false, Some((&tx, &dropped))).unwrap();
        let mut child = cmd.spawn().unwrap();
        for fd in [1, 2] {
            let root = format!("/proc/{}/", child.id());
            let metadata = fs::metadata(format!("{root}fd/{fd}")).unwrap();
            assert!(metadata.file_type().is_char_device());
            assert_eq!(
                (libc::major(metadata.rdev()), libc::minor(metadata.rdev())),
                (1, 3)
            );
            let info = fs::read_to_string(format!("{root}fdinfo/{fd}")).unwrap();
            let flags = info
                .lines()
                .find_map(|line| line.strip_prefix("flags:"))
                .unwrap();
            let flags = i32::from_str_radix(flags.trim(), 8).unwrap();
            assert_eq!(flags & libc::O_ACCMODE, libc::O_WRONLY);
        }
        child.stdin.take().unwrap().write_all(b"done\n").unwrap();
        assert!(child.wait().unwrap().success());
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn output_device_must_be_writable_linux_null() {
        use std::os::fd::AsRawFd;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;
        use std::os::unix::net::UnixListener;

        let null = open_discard_device(Path::new("/dev/null")).unwrap();
        // F_GETFL only reads the flags of this live descriptor.
        let flags = unsafe { libc::fcntl(null.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(flags & libc::O_ACCMODE, libc::O_WRONLY);

        let temp = tempfile::tempdir().unwrap();
        let regular = temp.path().join("regular");
        fs::write(&regular, b"unchanged").unwrap();
        assert!(open_discard_device(&regular).is_err());
        assert_eq!(fs::read(&regular).unwrap(), b"unchanged");

        let link = temp.path().join("link");
        symlink("/dev/null", &link).unwrap();
        assert!(open_discard_device(&link).is_err());
        assert!(open_discard_device(Path::new("/dev/zero")).is_err());

        let socket = temp.path().join("socket");
        let _listener = UnixListener::bind(&socket).unwrap();
        assert!(open_discard_device(&socket).is_err());

        let fifo = temp.path().join("fifo");
        let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // The temporary directory is private and the pathname contains no NUL.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(open_discard_device(&fifo).is_err());
    }

    #[test]
    fn granted_output_is_forwarded_with_its_stream() {
        let (tx, rx) = mpsc::sync_channel(LOG_QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg("printf out; printf err >&2");
        configure_guest_output(&mut cmd, true, Some((&tx, &dropped))).unwrap();
        assert!(cmd.status().unwrap().success());
        let mut out = false;
        let mut err = false;
        for _ in 0..2 {
            match rx.recv_timeout(Duration::from_secs(2)).unwrap() {
                Event::Log {
                    stream: LogStream::Stdout,
                    message,
                } => out = message == "out",
                Event::Log {
                    stream: LogStream::Stderr,
                    message,
                } => err = message == "err",
                _ => panic!("unexpected supervisor event"),
            }
        }
        assert!(out && err);
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
    }
}
