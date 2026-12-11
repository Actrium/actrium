use std::cell::{Cell, RefCell};

use asp_protocol::Report;

use super::*;

const ACTOR: &str = "1.test@example.com";

#[derive(Default)]
struct TestJobs {
    status: Cell<Option<JobStatus>>,
    bootouts: Cell<usize>,
    unloading_until: Cell<Option<Instant>>,
    ready_on_bootstrap: bool,
    bootstraps: RefCell<Vec<PathBuf>>,
}

impl JobControl for TestJobs {
    async fn status(&self, _: Uuid) -> Result<JobStatus> {
        if self
            .unloading_until
            .get()
            .is_some_and(|until| Instant::now() < until)
        {
            return Ok(JobStatus::Loaded);
        }
        Ok(self.status.get().unwrap_or(JobStatus::Missing))
    }

    async fn bootout(&self, _: Uuid) -> Result<()> {
        self.bootouts.set(self.bootouts.get() + 1);
        self.status.set(None);
        self.unloading_until
            .set(Some(Instant::now() + Duration::from_millis(300)));
        Ok(())
    }

    async fn bootstrap(&self, path: &Path) -> Result<()> {
        self.bootstraps.borrow_mut().push(path.to_owned());
        fs::metadata(path)?;
        if self.ready_on_bootstrap {
            assert!(
                self.unloading_until
                    .get()
                    .is_some_and(|until| Instant::now() >= until)
            );
            let ready = path.parent().unwrap().join("runtime/ready-actor");
            assert!(!ready.exists());
            fs::write(ready, ACTOR)?;
            self.status
                .set(Some(JobStatus::Running(std::process::id() as libc::pid_t)));
        }
        Ok(())
    }
}

fn config(state: &Path) -> Config {
    let mut config: Config =
        toml::from_str(include_str!("../../deploy/agent-macos.example.toml")).unwrap();
    config.state = state.to_owned();
    config.ca_certificate = state.join("ca.pem");
    fs::write(&config.ca_certificate, b"test").unwrap();
    fs::create_dir(state.join("journal")).unwrap();
    config
}

fn task() -> Task {
    serde_json::from_value(serde_json::json!({
        "service_id": Uuid::new_v4(), "operation_id": Uuid::new_v4(), "pool_id": Uuid::new_v4(),
        "revision": 2, "action": "restart",
        "deployment": {
            "realm": "test@example.com", "issuer": "https://issuer.example",
            "signaling": "wss://sig.example", "ice_urls": [], "open_join": true,
            "profile_sequence": 1, "service_href": "https://pub.example/s.actr",
            "cpu_millis": 1000, "memory_bytes": 1024, "storage_bytes": 1024,
            "package": {
                "name": "acme/s@1", "profile": "actr.component/1",
                "service": {"sha256": "a".repeat(64), "actor_type": "acme/s@1",
                            "public_key": "", "key_id": ""}
            }
        }
    }))
    .unwrap()
}

fn write_journal(config: &Config, task: &Task, phase: Option<Phase>) {
    let journal = Journal {
        revision: task.revision,
        report: phase.map(|phase| Report {
            operation_id: task.operation_id,
            service_id: task.service_id,
            revision: task.revision,
            phase,
            actr_id: (phase == Phase::Succeeded).then(|| ACTOR.to_owned()),
            detail: String::new(),
        }),
    };
    fs::write(
        journal_path(&config.state, task.service_id),
        serde_json::to_vec(&journal).unwrap(),
    )
    .unwrap();
}

fn stage_service(config: &Config, task: &Task) -> PathBuf {
    let dir = service_dir(config, task.service_id);
    fs::create_dir_all(dir.join("runtime")).unwrap();
    fs::write(
        dir.join("deployment.json"),
        serde_json::to_vec(&runtime_deployment(config, task)).unwrap(),
    )
    .unwrap();
    fs::write(
        dir.join("launchd.plist"),
        plist(config, task.service_id).unwrap(),
    )
    .unwrap();
    fs::write(dir.join("runtime/ready-actor"), ACTOR).unwrap();
    dir
}

#[tokio::test(start_paused = true)]
async fn replayed_restart_reuses_the_ready_process_before_report_commit() {
    let state = tempfile::tempdir().unwrap();
    let config = config(state.path());
    let task = task();
    stage_service(&config, &task);
    write_journal(&config, &task, None);
    let jobs = TestJobs::default();
    jobs.status
        .set(Some(JobStatus::Running(std::process::id() as libc::pid_t)));
    restore_with(&jobs, &config).await.unwrap();
    let actor = execute_with(&jobs, &config, &task).await.unwrap();
    assert_eq!(actor.as_deref(), Some(ACTOR));
    assert_eq!(jobs.bootouts.get(), 0);
    assert!(jobs.bootstraps.borrow().is_empty());
}

#[tokio::test(start_paused = true)]
async fn new_restart_waits_for_the_old_label_before_bootstrap() {
    let state = tempfile::tempdir().unwrap();
    let config = config(state.path());
    let mut task = task();
    stage_service(&config, &task);
    task.operation_id = Uuid::new_v4();
    task.revision += 1;
    let jobs = TestJobs {
        ready_on_bootstrap: true,
        ..Default::default()
    };
    jobs.status.set(Some(JobStatus::Loaded));
    let actor = execute_with(&jobs, &config, &task).await.unwrap();
    assert_eq!(actor.as_deref(), Some(ACTOR));
    assert_eq!(jobs.bootouts.get(), 1);
    assert_eq!(jobs.bootstraps.borrow().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn delete_preserves_state_if_the_supervisor_outlives_bootout() {
    let state = tempfile::tempdir().unwrap();
    let config = config(state.path());
    let mut task = task();
    let dir = stage_service(&config, &task);
    task.action = Action::Delete;
    let jobs = TestJobs::default();
    jobs.status
        .set(Some(JobStatus::Running(std::process::id() as libc::pid_t)));
    let error = execute_with(&jobs, &config, &task).await.unwrap_err();
    assert!(error.to_string().contains("timed out"));
    assert_eq!(jobs.bootouts.get(), 1);
    assert!(dir.exists());
}

#[tokio::test(start_paused = true)]
async fn pending_and_failed_starts_are_not_restored_after_timeout() {
    let state = tempfile::tempdir().unwrap();
    let config = config(state.path());
    let mut task = task();
    task.action = Action::Start;
    let jobs = TestJobs::default();
    write_journal(&config, &task, None);
    let error = execute_with(&jobs, &config, &task).await.unwrap_err();
    assert!(error.to_string().contains("readiness timed out"));
    assert_eq!(jobs.bootstraps.borrow().len(), 1);
    restore_with(&jobs, &config).await.unwrap();
    write_journal(&config, &task, Some(Phase::Failed));
    restore_with(&jobs, &config).await.unwrap();
    assert_eq!(jobs.bootstraps.borrow().len(), 1);
}

#[tokio::test]
async fn restore_isolates_broken_jobs_and_skips_mismatched_deployments() {
    let state = tempfile::tempdir().unwrap();
    let config = config(state.path());
    let broken = task();
    let missing = stage_service(&config, &broken).join("launchd.plist");
    fs::remove_file(&missing).unwrap();
    write_journal(&config, &broken, Some(Phase::Succeeded));
    let mut stale = task();
    stage_service(&config, &stale);
    stale.operation_id = Uuid::new_v4();
    write_journal(&config, &stale, Some(Phase::Succeeded));
    let healthy = task();
    let dir = stage_service(&config, &healthy);
    write_journal(&config, &healthy, Some(Phase::Succeeded));
    let jobs = TestJobs::default();
    restore_with(&jobs, &config).await.unwrap();
    let attempts = jobs.bootstraps.borrow();
    assert_eq!(attempts.len(), 2);
    assert!(attempts.contains(&missing));
    assert!(attempts.contains(&dir.join("launchd.plist")));
    assert!(!dir.join("runtime/ready-actor").exists());
}

#[tokio::test(start_paused = true)]
async fn cpu_interval_excludes_changes_in_disk_scan_latency() {
    // The first scan takes four seconds, so 7.2 CPU seconds over nine seconds
    // is within 1000m. The following five-second sample genuinely exceeds it.
    let mut cpu = [0.0, 7.2, 13.2].into_iter();
    let mut scans = 0;
    let error = monitor_with(
        (1000, 1024, 1024),
        async || Ok((0, cpu.next().unwrap())),
        async || {
            scans += 1;
            if scans == 1 {
                sleep(Duration::from_secs(4)).await;
            }
            Ok(0)
        },
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("CPU budget"));
    assert_eq!(scans, 2);
}

#[tokio::test(start_paused = true)]
async fn disk_scan_retries_reset_after_success_and_do_not_hide_overages() {
    let mut samples = [None, None, Some(10), None, Some(1025)].into_iter();
    let error = monitor_with(
        (1000, 1024, 1024),
        async || Ok((0, 0.0)),
        async || samples.next().unwrap().context("file disappeared"),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("storage budget"));
    assert_eq!(samples.len(), 0);
}

#[tokio::test(start_paused = true)]
async fn persistent_disk_scan_failures_stop_the_workload() {
    let mut attempts = 0;
    let error = monitor_with(
        (1000, 1024, 1024),
        async || Ok((0, 0.0)),
        async || {
            attempts += 1;
            assert!(attempts <= MAX_DISK_FAILURES);
            Err(anyhow!("unreadable directory"))
        },
    )
    .await
    .unwrap_err();
    assert_eq!(attempts, MAX_DISK_FAILURES);
    assert!(error.to_string().contains("disk measurement failures"));
}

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
async fn launchd_label_can_be_reused_immediately_after_a_slow_shutdown() -> Result<()> {
    if validate_domain().await.is_err() {
        return Ok(());
    }
    let directory = tempfile::tempdir()?;
    let id = Uuid::new_v4();
    let path = directory.path().join("job.plist");
    let ready = directory.path().join("ready");
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>Label</key><string>{}</string>
<key>ProgramArguments</key><array>
<string>/bin/sh</string><string>-c</string>
<string>trap 'sleep 1; exit 0' TERM; echo ready &gt; "$1"; sleep 3</string>
<string>test</string><string>{}</string>
</array>
<key>RunAtLoad</key><true/>
</dict></plist>"#,
        label(id),
        escape_xml(ready.to_str().unwrap())
    );
    fs::write(&path, xml)?;
    Launchd.bootstrap(&path).await?;
    let result = async {
        timeout(Duration::from_secs(5), async {
            while !ready.is_file() {
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await?;
        let original = Launchd.status(id).await?;
        ensure!(matches!(original, JobStatus::Running(_)), "job never ran");
        remove_job(&Launchd, id).await?;
        ensure!(process_exited(original)?, "old supervisor is still running");
        Launchd.bootstrap(&path).await
    }
    .await;
    remove_job(&Launchd, id).await?;
    result?;
    assert_eq!(Launchd.status(id).await?, JobStatus::Missing);
    Ok(())
}
