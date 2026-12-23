//! Administrator-admitted immutable OCI archives on Linux.
//!
//! The trusted receipt binds two different digests: SHA-256 over the entire
//! signed ZIP, and the kernel's SHA-256 fs-verity file digest. Neither value
//! comes from ZIP metadata. Only admission may create such a binding.

use super::{
    OciArchive, OciLimits, PackError, invalid, require,
    resources::{LocalPackage, ResourceLimits},
};
use ed25519_dalek::VerifyingKey;
use rustix::{
    fs::{Mode, OFlags, open, openat},
    ioctl::{self, Updater, opcode},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

/// Host setting for the Agent and its VM workload unit. Never sourced from
/// the Guest manifest or an application parameter.
pub fn directory() -> Option<PathBuf> {
    std::env::var_os("ACTR_LOCAL_VERITY_DIR").map(PathBuf::from)
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Receipt {
    version: u8,
    filename: String,
    bytes: u64,
    archive_sha256: String,
    fsverity_sha256: String,
}

// linux/fsverity.h: the request size covers the 4-byte header only.
// The flexible array is backed by the trailing bytes of this allocation.
#[repr(C)]
struct Measurement {
    algorithm: u16,
    size: u16,
    value: [u8; 32],
}

fn measure(file: &File) -> Result<[u8; 32], PackError> {
    const MEASURE: ioctl::Opcode = opcode::read_write::<[u16; 2]>(b'f', 134);
    let mut result = Measurement {
        algorithm: 0,
        size: 32,
        value: [0; 32],
    };
    // SAFETY: FS_IOC_MEASURE_VERITY reads the initialized header and
    // writes at most size bytes to the contiguous digest buffer.
    unsafe { ioctl::ioctl(file, Updater::<MEASURE, _>::new(&mut result)) }
        .map_err(|err| invalid(format!("cannot measure OCI fs-verity file: {err}")))?;
    require(
        result.algorithm == 1 && result.size == 32,
        "expected SHA-256 fs-verity",
    )?;
    Ok(result.value)
}

fn trusted(file: &File, dir: bool) -> Result<(), PackError> {
    let m = file.metadata()?;
    require(
        m.uid() == 0
            && if dir {
                m.is_dir() && m.mode() & 0o022 == 0
            } else {
                m.is_file() && m.nlink() == 1 && m.mode() & 0o222 == 0
            },
        "expected operator-owned OCI cache directory or read-only single-link file",
    )
}

fn open_directory(path: &Path) -> Result<File, PackError> {
    let mut parts = path.components();
    require(
        parts.next() == Some(Component::RootDir),
        "OCI cache directory must be absolute",
    )?;
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let mut dir = File::from(open("/", flags, Mode::empty()).map_err(io::Error::from)?);
    trusted(&dir, true)?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(invalid("invalid cache directory component"));
        };
        dir = File::from(openat(&dir, name, flags, Mode::empty()).map_err(io::Error::from)?);
        trusted(&dir, true)?;
    }
    Ok(dir)
}

fn open_file(parent: &File, name: &str) -> Result<File, PackError> {
    require(
        !name.is_empty()
            && name != "."
            && name != ".."
            && !name.contains('/')
            && !name.contains('\0'),
        "invalid OCI cache filename",
    )?;
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW;
    let file = File::from(openat(parent, name, flags, Mode::empty()).map_err(io::Error::from)?);
    trusted(&file, false)?;
    Ok(file)
}

fn read_receipt(root: &File, name: &str) -> Result<Receipt, PackError> {
    let dir = File::from(
        openat(
            root,
            ".verified",
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .map_err(io::Error::from)?,
    );
    trusted(&dir, true)?;
    let file = open_file(&dir, name)?;
    require(
        file.metadata()?.len() <= 4096,
        "oversized OCI verification receipt",
    )?;
    serde_json::from_reader(file.take(4097))
        .map_err(|_| invalid("invalid OCI verification receipt"))
}

impl Receipt {
    fn validate(&self, name: &str, bytes: u64, measured: [u8; 32]) -> Result<[u8; 32], PackError> {
        require(
            self.version == 1
                && self.filename == name
                && self.bytes == bytes
                && self.fsverity_sha256 == hex::encode(measured),
            "OCI verification receipt mismatch",
        )?;
        let mut digest = [0; 32];
        hex::decode_to_slice(&self.archive_sha256, &mut digest)
            .map_err(|_| invalid("invalid verified archive SHA-256"))?;
        Ok(digest)
    }
}

/// Produce a receipt for an already sealed regular file. The operator must
/// supply the expected digest and key independently of the candidate archive.
/// Verify everything (including large resources) before issuing a receipt.
pub fn admit(
    root: &Path,
    name: &str,
    key: &VerifyingKey,
    expected: [u8; 32],
) -> Result<String, PackError> {
    let source = open_file(&open_directory(root)?, name)?;
    let measurement = measure(&source)?;
    let bytes = source.metadata()?.len();
    let checks = ResourceLimits {
        oci: OciLimits::default(),
        staging_bytes: crate::MAX_ARCHIVE_BYTES,
        resource_bytes: crate::MAX_ARCHIVE_BYTES,
    };
    LocalPackage::verify(
        source.try_clone()?,
        key,
        expected,
        checks,
        &std::env::temp_dir(),
        || Ok(()),
    )?;
    trusted(&source, false)?;
    require(
        measure(&source)? == measurement,
        "OCI cache changed during admission",
    )?;
    serde_json::to_string(&Receipt {
        version: 1,
        filename: name.to_owned(),
        bytes,
        archive_sha256: hex::encode(expected),
        fsverity_sha256: hex::encode(measurement),
    })
    .map_err(|_| invalid("cannot serialize verification receipt"))
}

/// Open a kernel-verified inode from the protected cache. The caller must
/// still select a trusted key, call verify and check the assigned digest.
pub fn open_cached(
    root: &Path,
    name: &str,
    limits: OciLimits,
) -> Result<(OciArchive, u64), PackError> {
    let dir = open_directory(root)?;
    let source = open_file(&dir, name)?;
    let limits = limits.capped();
    let bytes = source.metadata()?.len();
    require(
        (1..=limits.archive_bytes).contains(&bytes),
        "cached OCI package exceeds byte limit",
    )?;
    let receipt = read_receipt(&dir, name)?;
    let digest = receipt.validate(name, bytes, measure(&source)?)?;
    Ok((OciArchive::from_file(source, digest, limits, true)?, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_binds_filename_length_and_both_digests() {
        let mut r = Receipt {
            version: 1,
            filename: "service.actr".into(),
            bytes: 1234,
            archive_sha256: hex::encode([1; 32]),
            fsverity_sha256: hex::encode([2; 32]),
        };
        assert_eq!(r.validate("service.actr", 1234, [2; 32]).unwrap(), [1; 32]);
        assert!(r.validate("different.actr", 1234, [2; 32]).is_err());
        assert!(r.validate("service.actr", 1235, [2; 32]).is_err());
        assert!(r.validate("service.actr", 1234, [1; 32]).is_err());
        r.version = 2;
        assert!(r.validate("service.actr", 1234, [2; 32]).is_err());
        r.version = 1;
        r.archive_sha256.pop();
        assert!(r.validate("service.actr", 1234, [2; 32]).is_err());
    }

    #[test]
    fn reject_unsealed_files_and_unsafe_paths() {
        assert!(open_directory(Path::new("relative")).is_err());
        assert!(open_directory(Path::new("/../")).is_err());
        let d = tempfile::tempdir().unwrap();
        let dir = File::open(d.path()).unwrap();
        let src = d.path().join("normal");
        std::fs::write(&src, b"not a sealed package").unwrap();
        assert!(measure(&File::open(&src).unwrap()).is_err());
        assert!(open_file(&dir, "normal").is_err());
        std::os::unix::fs::symlink(&src, d.path().join("alias")).unwrap();
        for bad in [
            "/etc/passwd",
            "alias",
            "..",
            "../normal",
            ".",
            "nested/file",
            "",
        ] {
            assert!(open_file(&dir, bad).is_err(), "{bad}");
        }
    }

    #[test]
    #[ignore = "requires a root-provisioned Linux fs-verity volume and signed OCI archive"]
    fn admitted_archive_can_be_reopened_without_a_copy() {
        let dir = directory().unwrap();
        let name = std::env::var("ACTR_TEST_VERITY_FILENAME").unwrap();
        let expected = std::env::var("ACTR_TEST_VERITY_SHA256").unwrap();
        let key = std::env::var("ACTR_TEST_VERITY_PUBLIC_HEX").unwrap();
        let key = VerifyingKey::from_bytes(&hex::decode(key).unwrap().try_into().unwrap()).unwrap();
        let (_, bytes) = open_cached(&dir, &name, OciLimits::default()).unwrap();
        let small = OciLimits {
            archive_bytes: bytes - 1,
            ..Default::default()
        };
        assert!(open_cached(&dir, &name, small).is_err());
        let other = ed25519_dalek::SigningKey::from_bytes(&[9; 32]).verifying_key();
        assert!(
            open_cached(&dir, &name, Default::default())
                .unwrap()
                .0
                .verify(&other, None)
                .is_err()
        );
        for _ in 0..2 {
            let (archive, _) = open_cached(&dir, &name, Default::default()).unwrap();
            assert!(archive.admitted);
            let verified = archive.verify(&key, None).unwrap();
            assert_eq!(hex::encode(verified.archive_digest()), expected);
            verified.privacy_contract().unwrap();
        }
    }
}
