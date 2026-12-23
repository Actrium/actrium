//! Fixed, host-provisioned Linux VM layout. No path or device comes from a Guest.
use std::io::{self, Error};

pub const ROOT: &str = "/data/actr/standard-cuda";
pub const DEVICES: &[&str] = &["nvidia0", "nvidiactl", "nvidia-uvm", "nvidia-uvm-tools"];

pub fn release(digest: &str) -> io::Result<std::path::PathBuf> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(Error::other("expected a canonical CUDA package digest"));
    }
    Ok(std::path::Path::new(ROOT).join(digest))
}

#[cfg(any(target_os = "linux", test))]
fn idle_device(info: &str, clients: &str) -> io::Result<(String, u64)> {
    let fields: Vec<_> = info.trim().split(',').map(str::trim).collect();
    let [minor, name, total, used] = fields.as_slice() else {
        return Err(Error::other("expected one dedicated NVIDIA device"));
    };
    let mib = total
        .parse::<u64>()
        .map_err(|_| Error::other("invalid GPU capacity"))?;
    if *minor != "0"
        || name.is_empty()
        || name.len() > 96
        || name.chars().any(char::is_control)
        || mib == 0
        || used.parse::<u64>().map_or(true, |m| m > 256)
        || !clients.trim().is_empty()
    {
        return Err(Error::other(
            "standard CUDA requires an idle dedicated GPU 0",
        ));
    }
    Ok((name.to_string(), mib))
}

#[cfg(target_os = "linux")]
fn trusted(path: &std::path::Path, directory: bool) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    for p in path.ancestors() {
        let m = std::fs::symlink_metadata(p)?;
        if m.uid() != 0
            || m.mode() & 0o022 != 0
            || if p == path && !directory {
                !m.is_file()
            } else {
                !m.is_dir()
            }
        {
            return Err(Error::other(format!(
                "untrusted standard CUDA asset {}",
                p.display()
            )));
        }
    }
    Ok(())
}

/// The operator authorizes an exact release by installing its verified tree.
/// One pool and one exclusive GPU per VM. Hold the returned file until cleanup.
#[cfg(target_os = "linux")]
pub fn acquire(digest: &str) -> io::Result<(std::fs::File, String, u64)> {
    use std::{fs, os::unix::fs::FileTypeExt, path::Path, process::Command};
    let dir = release(digest)?;
    for sub in ["runtime/usr", "runtime/opt", "runtime/etc", "data/model"] {
        trusted(&dir.join(sub), true)?;
    }
    trusted(&dir.join("approved"), false)?;
    if fs::read_to_string(dir.join("approved"))?.trim() != digest {
        return Err(Error::other("standard CUDA package not provisioned"));
    }
    let lock = Path::new(ROOT).join("gpu0.lock");
    trusted(&lock, false)?;
    trusted(&Path::new(ROOT).join("driver"), true)?;
    let lease = fs::File::open(lock)?;
    lease
        .try_lock()
        .map_err(|_| Error::other("GPU is already leased"))?;
    for dev in DEVICES {
        if !fs::symlink_metadata(Path::new("/dev").join(dev))?
            .file_type()
            .is_char_device()
        {
            return Err(Error::other("missing GPU character device"));
        }
    }
    let query = |arg: &str| -> io::Result<String> {
        let out = Command::new("/usr/bin/timeout")
            .env_clear()
            .args([
                "-k",
                "1",
                "5",
                "/usr/bin/nvidia-smi",
                arg,
                "--format=csv,noheader,nounits",
            ])
            .output()?;
        if !out.status.success() {
            return Err(Error::other("cannot check GPU occupancy"));
        }
        String::from_utf8(out.stdout).map_err(Error::other)
    };
    let (name, mib) = idle_device(
        &query("--query-gpu=index,name,memory.total,memory.used")?,
        &query("--query-compute-apps=pid")?,
    )?;
    Ok((lease, name, mib))
}

#[cfg(not(target_os = "linux"))]
pub fn acquire(_: &str) -> io::Result<(std::fs::File, String, u64)> {
    Err(Error::other("ordinary CUDA requires Linux"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_shared_or_ambiguous_assignment() {
        let idle = "0, NVIDIA H20, 97871, 73";
        assert_eq!(idle_device(idle, "").unwrap(), ("NVIDIA H20".into(), 97871));
        for info in [
            "0, H20, 97871, 300",
            "1, H20, 97871, 0",
            "0, H20, 123, N/A",
            "0,H20,123,0\n1,H20,123,0",
        ] {
            assert!(idle_device(info, "").is_err());
        }
        assert!(idle_device(idle, "45").is_err());
        assert!(release("../wrong").is_err());
        assert!(release(&"A".repeat(64)).is_err());
        assert!(release(&"a".repeat(64)).is_ok());
    }
}
