use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, ensure};
use asp_protocol::{Action, Task, WorkloadHealth, WorkloadObservation};
use uuid::Uuid;

use crate::{Config, RuntimeDeployment, command, private_write, read_actr_id, runtime_deployment};

const LAUNCHCTL: &str = "/bin/launchctl";
const START_TIMEOUT: Duration = Duration::from_secs(180);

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

async fn job_status(id: Uuid) -> Result<Option<bool>> {
    let target = format!("{}/{}", domain(), label(id));
    let output = tokio::process::Command::new(LAUNCHCTL)
        .args(["print", &target])
        .output()
        .await?;
    if !output.status.success() {
        return Ok(None);
    }
    let output = String::from_utf8(output.stdout)?;
    Ok(Some(output.lines().any(|line| {
        line.trim()
            .strip_prefix("pid = ")
            .and_then(|pid| pid.parse::<u32>().ok())
            .is_some_and(|pid| pid > 0)
    })))
}

async fn job_running(id: Uuid) -> Result<bool> {
    Ok(job_status(id).await?.unwrap_or(false))
}

async fn remove_job(id: Uuid) -> Result<()> {
    let target = format!("{}/{}", domain(), label(id));
    let exists = job_status(id).await?.is_some();
    if exists {
        command(Path::new(LAUNCHCTL), &["bootout", &target], None).await?;
    }
    Ok(())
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

pub(super) async fn execute(config: &Config, task: &Task) -> Result<Option<String>> {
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
            let previous = fs::read(directory.join("deployment.json"))
                .ok()
                .and_then(|bytes| {
                    serde_json::from_slice::<RuntimeDeployment<asp_protocol::Deployment>>(&bytes)
                        .ok()
                });
            let same_operation = previous.is_some_and(|previous| {
                previous.workload_revision == Some(task.revision)
                    && previous.operation_id == Some(task.operation_id)
            });
            if task.action == Action::Restart
                || !same_operation
                || !job_running(task.service_id).await?
            {
                remove_job(task.service_id).await?;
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
                let ready = directory.join("runtime/ready-actor");
                if ready.exists() {
                    fs::remove_file(ready)?;
                }
                let path = directory.join("launchd.plist");
                private_write(&path, plist(config, task.service_id)?.as_bytes())?;
                private_write(&directory.join("desired-running"), b"running\n")?;
                let path = path.to_str().context("launchd plist path must be UTF-8")?;
                command(Path::new(LAUNCHCTL), &["bootstrap", &domain(), path], None).await?;
            }
            let deadline = tokio::time::Instant::now() + START_TIMEOUT;
            loop {
                if job_running(task.service_id).await? {
                    if let Ok(actor) = read_actr_id(&directory.join("runtime/ready-actor")) {
                        ensure!(
                            job_running(task.service_id).await?,
                            "Workload exited while reading readiness"
                        );
                        return Ok(Some(actor));
                    }
                }
                if tokio::time::Instant::now() >= deadline {
                    remove_job(task.service_id).await?;
                    return Err(anyhow!("macOS Workload readiness timed out"));
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
        Action::Stop | Action::Delete => {
            match fs::remove_file(directory.join("desired-running")) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            remove_job(task.service_id).await?;
            if task.action == Action::Delete && directory.exists() {
                fs::remove_dir_all(&directory)?;
                fs::File::open(directory.parent().context("missing Service parent")?)?
                    .sync_all()?;
            }
            Ok(None)
        }
    }
}

pub(super) async fn restore(config: &Config) -> Result<()> {
    let services = config.state.join("services");
    let entries = match fs::read_dir(services) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let Ok(id) = entry.file_name().to_string_lossy().parse::<Uuid>() else {
            continue;
        };
        let directory = entry.path();
        if !directory.join("desired-running").is_file() || job_status(id).await?.is_some() {
            continue;
        }
        match fs::remove_file(directory.join("runtime/ready-actor")) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let path = directory.join("launchd.plist");
        let path = path.to_str().context("launchd plist path must be UTF-8")?;
        command(Path::new(LAUNCHCTL), &["bootstrap", &domain(), path], None).await?;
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
        let Ok(bytes) = fs::read(entry.path().join("deployment.json")) else {
            continue;
        };
        let Ok(deployment) =
            serde_json::from_slice::<RuntimeDeployment<asp_protocol::Deployment>>(&bytes)
        else {
            continue;
        };
        let Some(revision) = deployment.workload_revision else {
            continue;
        };
        let running = job_running(id).await?;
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

pub(super) async fn monitor(root: u32, state: PathBuf, limits: (u64, u64, u64)) -> Result<()> {
    let (cpu_millis, memory_bytes, storage_bytes) = limits;
    let mut previous: Option<(tokio::time::Instant, f64)> = None;
    loop {
        let output = command(
            Path::new("/bin/ps"),
            &["-axo", "pid=,ppid=,rss=,time="],
            None,
        )
        .await?;
        let (rss, cpu) = process_tree(&String::from_utf8(output)?, root)?;
        ensure!(
            rss <= memory_bytes,
            "macOS Workload exceeded its memory budget"
        );
        let path = state
            .to_str()
            .context("Workload state path must be UTF-8")?;
        let disk = command(Path::new("/usr/bin/du"), &["-sk", path], None).await?;
        let kib: u64 = String::from_utf8(disk)?
            .split_whitespace()
            .next()
            .context("missing disk usage")?
            .parse()?;
        ensure!(
            kib.saturating_mul(1024) <= storage_bytes,
            "macOS Workload exceeded its storage budget"
        );
        let now = tokio::time::Instant::now();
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
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_only_the_managed_process_tree() {
        let sample = "10 1 100 0:02.50\n11 10 200 1:03.25\n12 11 300 0:00.50\n13 1 999 0:09.00\n";
        let (rss, cpu) = process_tree(sample, 10).unwrap();
        assert_eq!(rss, 600 * 1024);
        assert_eq!(cpu, 66.25);
        assert!(process_tree(sample, 99).is_err());
    }

    #[tokio::test]
    async fn stops_when_memory_or_storage_budget_is_exceeded() {
        let state = tempfile::tempdir().unwrap();
        fs::write(state.path().join("data"), vec![1_u8; 16384]).unwrap();
        let mut child = tokio::process::Command::new("/bin/sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let memory = monitor(pid, state.path().to_owned(), (100_000, 1, u64::MAX))
            .await
            .unwrap_err();
        assert!(memory.to_string().contains("memory budget"));
        let disk = monitor(pid, state.path().to_owned(), (100_000, u64::MAX, 1))
            .await
            .unwrap_err();
        assert!(disk.to_string().contains("storage budget"));
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn detects_cpu_budget_exceeded() {
        let state = tempfile::tempdir().unwrap();
        let mut child = tokio::process::Command::new("/usr/bin/yes")
            .stdout(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let result = monitor(
            child.id().unwrap(),
            state.path().to_owned(),
            (1, u64::MAX, u64::MAX),
        )
        .await;
        child.kill().await.unwrap();
        assert!(result.unwrap_err().to_string().contains("CPU budget"));
    }

    #[tokio::test]
    async fn starts_and_removes_a_user_launchd_job() {
        if validate_domain().await.is_err() {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let path = directory.path().join("job.plist");
        fs::write(&path, format!(r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{}</string>
<key>ProgramArguments</key><array><string>/bin/sleep</string><string>30</string></array>
<key>RunAtLoad</key><true/>
</dict></plist>"#, label(id))).unwrap();
        command(
            Path::new(LAUNCHCTL),
            &["bootstrap", &domain(), path.to_str().unwrap()],
            None,
        )
        .await
        .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !job_running(id).await.unwrap() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let running = job_running(id).await.unwrap();
        remove_job(id).await.unwrap();
        assert!(running);
        assert!(!job_running(id).await.unwrap());
    }
}
