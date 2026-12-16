use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, ensure};
use asp_protocol::{Action, Deployment, Phase, Task, WorkloadHealth, WorkloadObservation};
use tokio::time::{Instant, sleep, timeout};
use uuid::Uuid;

use crate::{
    Config, Journal, RuntimeDeployment, command, journal_path, private_write, read_actr_id,
    runtime_deployment,
};

const LAUNCHCTL: &str = "/bin/launchctl";
const START_TIMEOUT: Duration =
    Duration::from_secs(super::PACKAGE_DOWNLOAD_TIMEOUT.as_secs() + 180);
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
const SAMPLE_INTERVAL: Duration = Duration::from_secs(5);
const MAX_DISK_FAILURES: u32 = 3;

pub(super) fn validate_state(state: &Path) -> Result<()> {
    let metadata =
        fs::symlink_metadata(state).context("create the private Agent state directory")?;
    ensure!(
        metadata.is_dir() && metadata.permissions().mode() & 0o077 == 0,
        "macOS Agent state must be a private directory"
    );
    // SAFETY: geteuid has no preconditions.
    ensure!(
        metadata.uid() == unsafe { libc::geteuid() },
        "macOS Agent must own its state directory"
    );
    ensure!(
        state.is_absolute(),
        "macOS Agent state must be an absolute path"
    );
    Ok(())
}

fn domain() -> String {
    // SAFETY: geteuid has no preconditions.
    format!("gui/{}", unsafe { libc::geteuid() })
}

pub(super) async fn validate_domain() -> Result<()> {
    command(Path::new(LAUNCHCTL), &["print", &domain()], None)
        .await
        .context("macOS Agent requires an active graphical login session")?;
    Ok(())
}

fn label(id: Uuid) -> String {
    format!("com.actrium.asp.workload.{id}")
}

fn service_dir(config: &Config, id: Uuid) -> PathBuf {
    config.state.join("services").join(id.to_string())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum JobStatus {
    Missing,
    Loaded,
    Running(libc::pid_t),
}

trait JobControl {
    async fn status(&self, id: Uuid) -> Result<JobStatus>;
    async fn bootout(&self, id: Uuid) -> Result<()>;
    async fn bootstrap(&self, path: &Path) -> Result<()>;
}

struct Launchd;

impl JobControl for Launchd {
    async fn status(&self, id: Uuid) -> Result<JobStatus> {
        let target = format!("{}/{}", domain(), label(id));
        let output = timeout(
            Duration::from_secs(5),
            tokio::process::Command::new(LAUNCHCTL)
                .args(["print", &target])
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        // launchctl returns 113 for an unknown service. Other errors do not
        // establish that it is safe to replace or delete the workload.
        if output.status.code() == Some(113) {
            return Ok(JobStatus::Missing);
        }
        ensure!(
            output.status.success(),
            "launchctl print failed ({})",
            output.status
        );
        let output = String::from_utf8(output.stdout)?;
        Ok(output
            .lines()
            .find_map(|line| line.trim().strip_prefix("pid = "))
            .and_then(|pid| pid.parse::<libc::pid_t>().ok())
            .filter(|pid| *pid > 0)
            .map_or(JobStatus::Loaded, JobStatus::Running))
    }

    async fn bootout(&self, id: Uuid) -> Result<()> {
        let target = format!("{}/{}", domain(), label(id));
        command(Path::new(LAUNCHCTL), &["bootout", &target], None).await?;
        Ok(())
    }

    async fn bootstrap(&self, path: &Path) -> Result<()> {
        let path = path.to_str().context("launchd plist path must be UTF-8")?;
        command(Path::new(LAUNCHCTL), &["bootstrap", &domain(), path], None).await?;
        Ok(())
    }
}

fn process_exited(status: JobStatus) -> Result<bool> {
    let JobStatus::Running(pid) = status else {
        return Ok(true);
    };
    // SAFETY: signal zero only checks whether this positive PID still exists.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return Ok(false);
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        return Ok(true);
    }
    Err(error.into())
}

async fn remove_job(jobs: &impl JobControl, id: Uuid) -> Result<()> {
    let status = jobs.status(id).await?;
    if status == JobStatus::Missing {
        return Ok(());
    }
    // bootout can return while the old supervisor is still shutting down.
    timeout(STOP_TIMEOUT, async {
        jobs.bootout(id).await?;
        while !process_exited(status)? || jobs.status(id).await? != JobStatus::Missing {
            sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    })
    .await
    .context("timed out waiting for macOS Workload to stop")?
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn plist(config: &Config, id: Uuid) -> Result<String> {
    let directory = service_dir(config, id);
    let executable = std::env::current_exe()?;
    let deployment = directory.join("deployment.json");
    let state = directory.join("runtime");
    let args = [
        executable.as_path(),
        Path::new("workload"),
        Path::new("--deployment"),
        deployment.as_path(),
        Path::new("--state"),
        state.as_path(),
        Path::new("--actr"),
        config.macos_actr.as_path(),
        Path::new("--monitor-resources"),
    ];
    let arguments = args
        .iter()
        .map(|path| {
            let value = path.to_str().context("launchd arguments must be UTF-8")?;
            Ok(format!("<string>{}</string>", escape_xml(value)))
        })
        .collect::<Result<Vec<_>>>()?
        .join("\n");
    let log = directory.join("runtime/workload.log");
    let log = escape_xml(log.to_str().context("launchd log path must be UTF-8")?);
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{}</string>
<key>ProgramArguments</key><array>{arguments}</array>
<key>RunAtLoad</key><true/>
<key>StandardOutPath</key><string>{log}</string>
<key>StandardErrorPath</key><string>{log}</string>
</dict></plist>
"#,
        label(id)
    ))
}

fn read_deployment(directory: &Path) -> Result<RuntimeDeployment<Deployment>> {
    Ok(serde_json::from_slice(&fs::read(
        directory.join("deployment.json"),
    )?)?)
}

async fn bootstrap(jobs: &impl JobControl, directory: &Path) -> Result<()> {
    match fs::remove_file(directory.join("runtime/ready-actor")) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    jobs.bootstrap(&directory.join("launchd.plist")).await
}

pub(super) async fn execute(config: &Config, task: &Task) -> Result<Option<String>> {
    execute_with(&Launchd, config, task).await
}

async fn execute_with(
    jobs: &impl JobControl,
    config: &Config,
    task: &Task,
) -> Result<Option<String>> {
    let directory = service_dir(config, task.service_id);
    match task.action {
        Action::Start | Action::Restart => {
            ensure!(
                task.deployment.package.profile == "actr.component/1",
                "macOS supports only WASM Components"
            );
            ensure!(
                task.deployment.cpu_millis > 0
                    && task.deployment.memory_bytes > 0
                    && task.deployment.storage_bytes > 0,
                "resource budgets must be positive"
            );
            let same_operation = read_deployment(&directory).is_ok_and(|previous| {
                previous.workload_revision == Some(task.revision)
                    && previous.operation_id == Some(task.operation_id)
            });
            // A redelivered Restart may already have replaced the old process.
            if !same_operation
                || !matches!(jobs.status(task.service_id).await?, JobStatus::Running(_))
            {
                remove_job(jobs, task.service_id).await?;
                fs::create_dir_all(directory.join("runtime"))?;
                fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
                private_write(
                    &directory.join("deployment.json"),
                    &serde_json::to_vec(&runtime_deployment(config, task))?,
                )?;
                let realm = task
                    .realm_client
                    .as_ref()
                    .map(serde_json::to_vec)
                    .transpose()?;
                private_write(
                    &directory.join("realm-client.json"),
                    realm.as_deref().unwrap_or_default(),
                )?;
                private_write(
                    &directory.join("asp-ca.pem"),
                    &fs::read(&config.ca_certificate)?,
                )?;
                let path = directory.join("launchd.plist");
                private_write(&path, plist(config, task.service_id)?.as_bytes())?;
                bootstrap(jobs, &directory).await?;
            }
            let deadline = Instant::now() + START_TIMEOUT;
            loop {
                if let JobStatus::Running(pid) = jobs.status(task.service_id).await? {
                    if let Ok(actor) = read_actr_id(&directory.join("runtime/ready-actor")) {
                        ensure!(
                            jobs.status(task.service_id).await? == JobStatus::Running(pid),
                            "Workload changed while reading readiness"
                        );
                        return Ok(Some(actor));
                    }
                }
                if Instant::now() >= deadline {
                    remove_job(jobs, task.service_id).await?;
                    return Err(anyhow!("macOS Workload readiness timed out"));
                }
                sleep(Duration::from_millis(500)).await;
            }
        }
        Action::Stop | Action::Delete => {
            remove_job(jobs, task.service_id).await?;
            if task.action == Action::Delete && directory.exists() {
                fs::remove_dir_all(&directory)?;
                fs::File::open(directory.parent().context("missing Service parent")?)?
                    .sync_all()?;
            }
            Ok(None)
        }
    }
}

async fn restore_service(jobs: &impl JobControl, config: &Config, id: Uuid) -> Result<()> {
    // Only a committed Start or Restart has a successful report with an ActrId.
    // Pending operations are redelivered by Loran, including after a crash.
    let journal: Journal = serde_json::from_slice(&fs::read(journal_path(&config.state, id))?)?;
    let Some(report) = journal.report else {
        return Ok(());
    };
    if report.phase != Phase::Succeeded || report.actr_id.is_none() {
        return Ok(());
    }
    let directory = service_dir(config, id);
    let deployment = read_deployment(&directory)?;
    ensure!(
        report.service_id == id
            && report.revision == journal.revision
            && deployment.workload_revision == Some(report.revision)
            && deployment.operation_id == Some(report.operation_id),
        "macOS Workload deployment does not match its journal"
    );
    if jobs.status(id).await? == JobStatus::Missing {
        bootstrap(jobs, &directory).await?;
    }
    Ok(())
}

pub(super) async fn restore(config: &Config) -> Result<()> {
    restore_with(&Launchd, config).await
}

async fn restore_with(jobs: &impl JobControl, config: &Config) -> Result<()> {
    let services = config.state.join("services");
    let entries = match fs::read_dir(services) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tracing::warn!(%error, "could not read macOS Workload entry");
                continue;
            }
        };
        let Ok(id) = entry.file_name().to_string_lossy().parse::<Uuid>() else {
            continue;
        };
        if let Err(error) = restore_service(jobs, config, id).await {
            tracing::warn!(service_id = %id, %error, "could not restore macOS Workload");
        }
    }
    Ok(())
}

pub(super) async fn observe(config: &Config) -> Result<Vec<WorkloadObservation>> {
    let mut observations = Vec::new();
    let services = config.state.join("services");
    let entries = match fs::read_dir(services) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(observations),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let Ok(id) = entry.file_name().to_string_lossy().parse::<Uuid>() else {
            continue;
        };
        let Ok(deployment) = read_deployment(&entry.path()) else {
            continue;
        };
        let Some(revision) = deployment.workload_revision else {
            continue;
        };
        let running = match Launchd.status(id).await {
            Ok(status) => matches!(status, JobStatus::Running(_)),
            Err(error) => {
                tracing::warn!(service_id = %id, %error, "could not observe macOS Workload");
                continue;
            }
        };
        let ready = running && read_actr_id(&entry.path().join("runtime/ready-actor")).is_ok();
        observations.push(WorkloadObservation {
            service_id: id,
            revision,
            health: if ready {
                WorkloadHealth::Ready
            } else {
                WorkloadHealth::NotReady
            },
            reason: if ready {
                None
            } else {
                Some("macOS Workload is not ready".into())
            },
        });
    }
    Ok(observations)
}

#[derive(Clone, Copy)]
struct Sample {
    parent: u32,
    rss_kib: u64,
    cpu_seconds: f64,
}

fn cpu_seconds(value: &str) -> Option<f64> {
    let mut total = 0.0;
    for part in value.split(':') {
        total = total * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(total)
}

fn process_tree(output: &str, root: u32) -> Result<(u64, f64)> {
    let mut processes = BTreeMap::new();
    for line in output.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 4 {
            continue;
        }
        let (Ok(pid), Ok(parent), Ok(rss_kib), Some(cpu_seconds)) = (
            fields[0].parse::<u32>(),
            fields[1].parse::<u32>(),
            fields[2].parse::<u64>(),
            cpu_seconds(fields[3]),
        ) else {
            continue;
        };
        processes.insert(
            pid,
            Sample {
                parent,
                rss_kib,
                cpu_seconds,
            },
        );
    }
    ensure!(processes.contains_key(&root), "managed runtime exited");
    let mut members = BTreeSet::from([root]);
    loop {
        let size = members.len();
        for (pid, sample) in &processes {
            if members.contains(&sample.parent) {
                members.insert(*pid);
            }
        }
        if members.len() == size {
            break;
        }
    }
    Ok(members
        .iter()
        .filter_map(|pid| processes.get(pid))
        .fold((0, 0.0), |(rss, cpu), sample| {
            (rss + sample.rss_kib * 1024, cpu + sample.cpu_seconds)
        }))
}

async fn sample_processes(root: u32) -> Result<(u64, f64)> {
    let output = command(
        Path::new("/bin/ps"),
        &["-axo", "pid=,ppid=,rss=,time="],
        None,
    )
    .await?;
    process_tree(&String::from_utf8(output)?, root)
}

async fn disk_bytes(path: &str) -> Result<u64> {
    let disk = command(Path::new("/usr/bin/du"), &["-sk", path], None).await?;
    let kib: u64 = String::from_utf8(disk)?
        .split_whitespace()
        .next()
        .context("missing disk usage")?
        .parse()?;
    Ok(kib.saturating_mul(1024))
}

pub(super) async fn monitor(root: u32, state: PathBuf, limits: (u64, u64, u64)) -> Result<()> {
    let path = state
        .to_str()
        .context("Workload state path must be UTF-8")?;
    monitor_with(limits, || sample_processes(root), || disk_bytes(path)).await
}

async fn monitor_with(
    limits: (u64, u64, u64),
    mut processes: impl AsyncFnMut() -> Result<(u64, f64)>,
    mut disk: impl AsyncFnMut() -> Result<u64>,
) -> Result<()> {
    let (cpu_millis, memory_bytes, storage_bytes) = limits;
    let mut previous: Option<(Instant, f64)> = None;
    let mut disk_failures = 0;
    loop {
        let (rss, cpu) = processes().await?;
        let now = Instant::now();
        ensure!(
            rss <= memory_bytes,
            "macOS Workload exceeded its memory budget"
        );
        if let Some((then, last_cpu)) = previous {
            let elapsed = now.duration_since(then).as_secs_f64();
            if elapsed > 0.0 {
                ensure!(
                    (cpu - last_cpu).max(0.0) / elapsed * 1000.0 <= cpu_millis as f64,
                    "macOS Workload exceeded its CPU budget"
                );
            }
        }
        previous = Some((now, cpu));

        // Files may disappear during a live directory walk. Retry on the next
        // sample, but never ignore a measured overage or lose monitoring indefinitely.
        match disk().await {
            Ok(bytes) => {
                disk_failures = 0;
                ensure!(
                    bytes <= storage_bytes,
                    "macOS Workload exceeded its storage budget"
                );
            }
            Err(error) => {
                disk_failures += 1;
                if disk_failures >= MAX_DISK_FAILURES {
                    return Err(error).context("repeated macOS Workload disk measurement failures");
                }
                tracing::warn!(%error, disk_failures, "retrying macOS Workload disk measurement");
            }
        }
        sleep(SAMPLE_INTERVAL).await;
    }
}

#[cfg(test)]
mod tests;
