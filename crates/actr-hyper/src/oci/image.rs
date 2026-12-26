//! Isolated OCI unpack, image admission, and cache leases.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use actr_config::OciRuntimeConfig;
use actr_pack::oci::VerifiedOciPackage;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use tokio::process::Command;

use super::runtime::{private_dir, validate_cgroup, volume_limits};
use super::supervisor::wait_empty;

pub(super) const UNPACK_PREFIX: &str = "actr-unpack-";
pub(super) const IMAGE_STAGE_PREFIX: &str = "actr-stage-";

pub(super) struct ImageLease {
    pub rootfs: PathBuf,
    pub lock_path: PathBuf,
    _lock: File,
}

struct StagedImage {
    // Remove the temporary files before releasing either lock, even if the
    // caller stops waiting for the blocking task.
    stage: ImageStage,
    _build_lock: File,
    lease_lock: File,
}

struct ImageStage(PathBuf);

impl Drop for ImageStage {
    fn drop(&mut self) {
        if let Err(error) = remove_image_tree(&self.0)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(path = %self.0.display(), %error, "OCI image stage requires reconciliation");
        }
    }
}

pub(super) async fn prepare(
    config: &OciRuntimeConfig,
    package: &Arc<VerifiedOciPackage>,
) -> Result<ImageLease> {
    let image_dir = private_dir(&config.image_dir)?;
    volume_limits(
        &image_dir,
        config.max_unpack_bytes,
        config.max_unpack_inodes,
    )?;
    let uid = unsafe { libc::geteuid() };
    let gid = unsafe { libc::getegid() };
    let workload = package
        .manifest()
        .workload
        .oci
        .as_ref()
        .context("missing OCI metadata")?;
    let mut key = Sha256::new();
    key.update(b"actr-oci-rootfs-v1\0");
    let gpu = package
        .manifest()
        .host
        .required_capabilities
        .iter()
        .any(|c| c == actr_pack::oci::GPU_CUDA);
    if gpu {
        key.update(b"standard-cuda-v1");
    }
    key.update(workload.digest.as_bytes());
    key.update(uid.to_le_bytes());
    key.update(gid.to_le_bytes());
    key.update(config.max_unpack_bytes.to_le_bytes());
    key.update(config.max_unpack_inodes.to_le_bytes());
    for executable in [&config.umoci, &config.bubblewrap] {
        let mut file = File::open(executable)?;
        io::copy(&mut file, &mut key)?;
    }
    let name = format!("{:x}", key.finalize());
    let lock_path = image_dir.join(format!("{name}.lock"));
    let lock = open_lock(&lock_path)?;
    let build_lock = open_lock(&image_dir.join(format!("{name}.build.lock")))?;
    let rootfs = image_dir.join(&name);
    let (lock, build_lock) = tokio::task::spawn_blocking(move || {
        lock.lock_shared()?;
        build_lock.lock()?;
        Ok::<_, io::Error>((lock, build_lock))
    })
    .await??;
    let lock = if !rootfs.exists() {
        tracing::debug!(digest = %workload.digest, "loading OCI image tar into the rootfs cache");
        let package = Arc::clone(package);
        let stage_prefix = format!("{IMAGE_STAGE_PREFIX}{name}-");
        let staged = tokio::task::spawn_blocking(move || {
            let stage = ImageStage(
                tempfile::Builder::new()
                    .prefix(&stage_prefix)
                    .tempdir_in(image_dir)?
                    .keep(),
            );
            let layout = stage.0.join("image");
            package.extract_image_layout(&layout)?;
            let index_file = layout.join("index.json");
            let mut index: serde_json::Value = serde_json::from_slice(&fs::read(&index_file)?)?;
            index["manifests"][0]["annotations"] =
                serde_json::json!({"org.opencontainers.image.ref.name": "actr-verified"});
            fs::write(index_file, serde_json::to_vec(&index)?)?;
            Ok::<_, anyhow::Error>(StagedImage {
                stage,
                _build_lock: build_lock,
                lease_lock: lock,
            })
        })
        .await??;
        let stage = &staged.stage.0;
        let layout = stage.join("image");
        let output = stage.join("output");
        fs::create_dir(&output)?;
        let limits = UnpackCgroup::new(
            &private_dir(&config.state_dir)?,
            &validate_cgroup(&config.cgroup_parent)?,
        )?;
        let diagnostic = stage.join("unpack.stderr");
        let mut cmd = unpack_command(&config.bubblewrap, &config.umoci);
        cmd.arg("--ro-bind")
            .arg(&layout)
            .arg("/image")
            .arg("--bind")
            .arg(&output)
            .arg("/stage")
            .args(["--dev", "/dev", "--proc", "/proc", "--chdir", "/stage"])
            .args([
                "/umoci",
                "raw",
                "unpack",
                "--rootless",
                "--image",
                "/image:actr-verified",
                "/stage/rootfs",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(&diagnostic)?);
        limits.constrain(&mut cmd)?;
        let status = crate::timer::timeout(
            crate::timer::ids::OCI_IMAGE_UNPACK,
            Duration::from_secs(60 * 60),
            cmd.status(),
        )
        .await
        .context("OCI image extraction timed out");
        let cleanup = limits.finish().await;
        let status = status??;
        cleanup?;
        if !status.success() {
            let mut detail = Vec::new();
            File::open(diagnostic)?
                .take(2048)
                .read_to_end(&mut detail)?;
            anyhow::bail!(
                "isolated umoci unpack failed: {status}: {}",
                String::from_utf8_lossy(&detail).trim()
            );
        }
        let prepared = output.join("rootfs");
        for path in ["proc", "dev", "tmp", "run/actr", "data"] {
            ensure_directory(&prepared, path)?;
        }
        if gpu {
            for path in ["usr", "opt", "etc", "run/driver"] {
                ensure_directory(&prepared, path)?;
            }
        }
        check_entry(&prepared, &workload.args[0])?;
        fs::rename(&prepared, &rootfs)?;
        staged.lease_lock
    } else {
        tracing::debug!(digest = %workload.digest, "reusing cached OCI rootfs");
        lock
    };
    check_entry(&rootfs, &workload.args[0])?;

    Ok(ImageLease {
        rootfs,
        lock_path,
        _lock: lock,
    })
}

pub(super) fn remove_image_tree(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            make_image_dirs_removable(path)?;
            fs::remove_dir_all(path)
        }
        result => result,
    }
}

fn make_image_dirs_removable(path: &Path) -> io::Result<()> {
    // O_PATH opens even a mode-000 directory. Use the descriptor for chmod
    // and traversal so a symlink in the image cannot redirect either.
    let dir = File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    let dir_path = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    let mode = dir.metadata()?.permissions().mode();
    if mode & 0o700 != 0o700 {
        fs::set_permissions(&dir_path, fs::Permissions::from_mode(mode | 0o700))?;
    }
    for entry in fs::read_dir(dir_path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            make_image_dirs_removable(&entry.path())?;
        }
    }
    Ok(())
}

fn open_lock(path: &Path) -> io::Result<File> {
    File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
}

fn check_entry(rootfs: &Path, entry: &str) -> Result<()> {
    let path = rootfs.join(entry.strip_prefix('/').context("OCI executable path")?);
    for ancestor in path
        .ancestors()
        .take_while(|candidate| *candidate != rootfs)
    {
        let metadata = fs::symlink_metadata(ancestor)?;
        ensure!(!metadata.is_symlink(), "OCI entry contains a symbolic link");
    }
    let metadata = fs::symlink_metadata(&path)?;
    ensure!(
        metadata.is_file() && metadata.mode() & 0o111 != 0,
        "OCI entry is not executable"
    );
    let mut file = File::open(&path)?;
    let mut elf = [0; 64];
    file.read_exact(&mut elf)?;
    // ELF e_machine values: EM_AARCH64 and EM_X86_64.
    let machine: u16 = if cfg!(target_arch = "aarch64") {
        183
    } else {
        62
    };
    ensure!(
        &elf[..6] == b"\x7fELF\x02\x01"
            && elf[16..18] == [3, 0]
            && elf[18..20] == machine.to_le_bytes(),
        "OCI Guest must be a static PIE for the native Linux architecture"
    );
    let program_offset = u64::from_le_bytes(elf[32..40].try_into().unwrap());
    let header_size = u16::from_le_bytes(elf[54..56].try_into().unwrap());
    let count = u16::from_le_bytes(elf[56..58].try_into().unwrap());
    ensure!(
        (1..=128).contains(&count) && header_size == 56,
        "invalid OCI ELF program table"
    );
    file.seek(SeekFrom::Start(program_offset))?;
    for _ in 0..count {
        let mut header = [0; 56];
        file.read_exact(&mut header)?;
        ensure!(
            header[..4] != [3, 0, 0, 0],
            "OCI Guest requires a static executable"
        );
    }
    Ok(())
}

fn ensure_directory(root: &Path, relative: &str) -> Result<()> {
    let mut current = root.to_path_buf();
    ensure!(fs::symlink_metadata(root)?.is_dir(), "invalid OCI rootfs");
    for component in Path::new(relative).components() {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => ensure!(metadata.is_dir(), "OCI mount point must be a directory"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&current)?;
                fs::set_permissions(&current, fs::Permissions::from_mode(0o755))?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

struct UnpackCgroup {
    path: PathBuf,
    record: PathBuf,
    _owner: File,
    cleaned: bool,
}

impl UnpackCgroup {
    fn new(state: &Path, parent: &Path) -> Result<Self> {
        let name = format!("{UNPACK_PREFIX}{}", uuid::Uuid::new_v4().simple());
        let path = parent.join(&name);
        let record = state.join(format!("{name}.lock"));
        let mut owner = tempfile::NamedTempFile::new_in(state)?;
        owner.write_all(parent.as_os_str().as_bytes())?;
        owner.as_file().lock()?;
        let owner = owner.persist_noclobber(&record)?;
        if let Err(error) = fs::create_dir(&path) {
            let _ = fs::remove_file(&record);
            return Err(error.into());
        }
        let group = Self {
            path,
            record,
            _owner: owner,
            cleaned: false,
        };
        for (file, value) in [
            ("memory.max", "536870912"),
            ("pids.max", "32"),
            ("cpu.max", "100000 100000"),
        ] {
            fs::write(group.path.join(file), value)?;
        }
        Ok(group)
    }

    fn constrain(&self, command: &mut Command) -> Result<()> {
        let cgroup = File::options()
            .write(true)
            .open(self.path.join("cgroup.procs"))?;
        // Run the child in the bounded cgroup before its first exec. The
        // pre-exec closure does one async-signal-safe write on a preopened fd.
        unsafe {
            command.pre_exec(move || {
                let result = libc::write(cgroup.as_raw_fd(), b"0".as_ptr().cast(), 1);
                if result == 1 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            });
        }
        Ok(())
    }
    async fn finish(self) -> Result<()> {
        tokio::task::spawn_blocking(move || {
            let mut group = self;
            cleanup_unpack_cgroup(&group.path)?;
            fs::remove_file(&group.record)?;
            group.cleaned = true;
            Ok(())
        })
        .await?
    }
}

impl Drop for UnpackCgroup {
    fn drop(&mut self) {
        if !self.cleaned {
            // Cancellation cannot await. Keep the record for GC and stop
            // the unpacker's process group before releasing ownership.
            if let Err(error) = fs::write(self.path.join("cgroup.kill"), "1") {
                if error.kind() != io::ErrorKind::NotFound {
                    tracing::warn!(%error, "OCI unpack cgroup requires reconciliation");
                }
            }
        }
    }
}

pub(super) fn cleanup_unpack_cgroup(path: &Path) -> Result<()> {
    match fs::write(path.join("cgroup.kill"), "1") {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    ensure!(
        wait_empty(path, Duration::from_secs(5))?,
        "OCI unpack cgroup remains populated"
    );
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

// Use the same executable, namespace flags and library mounts for host
// diagnostics as for a real extraction. Do not mount any package or data.
fn unpack_command(bubblewrap: &Path, umoci: &Path) -> Command {
    let mut cmd = Command::new(bubblewrap);
    cmd.env_clear()
        .kill_on_drop(true)
        .args([
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
        ])
        .args([
            "--ro-bind",
            "/usr/lib",
            "/usr/lib",
            "--symlink",
            "usr/lib",
            "/lib",
        ]);
    #[cfg(target_arch = "x86_64")]
    cmd.args([
        "--ro-bind",
        "/usr/lib64",
        "/usr/lib64",
        "--symlink",
        "usr/lib64",
        "/lib64",
    ]);
    cmd.arg("--ro-bind").arg(umoci).arg("/umoci");
    cmd
}

pub(super) async fn probe_unpack(config: &OciRuntimeConfig) -> Result<()> {
    let mut cmd = unpack_command(&config.bubblewrap, &config.umoci);
    cmd.args(["--dev", "/dev", "--proc", "/proc", "/umoci", "--version"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    let status = crate::timer::timeout(
        crate::timer::ids::OCI_RUNTIME_VERSION,
        Duration::from_secs(5),
        cmd.status(),
    )
    .await
    .context("OCI unpack namespace probe timed out")?
    .context("could not launch bubblewrap for OCI image unpack")?;
    ensure!(
        status.success(),
        "OCI unpack probe failed ({status}): check bubblewrap, umoci and user namespace policy"
    );
    Ok(())
}

#[cfg(test)]
mod probe_tests {
    use super::*;
    #[test]
    fn unpack_command_preserves_namespace_isolation() {
        let cmd = unpack_command(Path::new("/bin/bwrap"), Path::new("/bin/umoci"));
        let args: Vec<_> = cmd.as_std().get_args().collect();
        assert!(
            args.starts_with(
                &[
                    "--unshare-all",
                    "--die-with-parent",
                    "--new-session",
                    "--clearenv"
                ]
                .map(std::ffi::OsStr::new)
            )
        );
        assert!(args.ends_with(&["--ro-bind", "/bin/umoci", "/umoci"].map(std::ffi::OsStr::new)));
    }
}
