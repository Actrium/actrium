//! File-backed byte views for consumers that require contiguous input.
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

use crate::MAX_ARCHIVE_BYTES;

/// Slice consumers also have to fit the address space of this process.
pub fn addressable_limit() -> usize {
    usize::try_from(MAX_ARCHIVE_BYTES)
        .unwrap_or(usize::MAX)
        .min(isize::MAX as usize)
}

pub enum Snapshot {
    Memory(Vec<u8>),
    File(memmap2::Mmap),
}

impl AsRef<[u8]> for Snapshot {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Memory(v) => v,
            Self::File(map) => map,
        }
    }
}

impl std::ops::Deref for Snapshot {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.as_ref()
    }
}

impl Snapshot {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        Self::capture(file, metadata.len())
    }

    /// Never map the caller's mutable path. Pin an anonymous file owned
    /// exclusively by this process and reject a changing length.
    pub fn capture(reader: impl Read, size: u64) -> io::Result<Self> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "file exceeds the package limit or changed size",
            )
        };
        if size > addressable_limit() as u64 {
            return Err(invalid());
        }
        let mut reader = reader.take(size + 1);
        if size <= 64 * 1024 {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes)?;
            if bytes.len() as u64 != size {
                return Err(invalid());
            }
            return Ok(Self::Memory(bytes));
        }
        let mut file = tempfile::tempfile()?;
        if io::copy(&mut reader, &mut file)? != size {
            return Err(invalid());
        }
        // SAFETY: the temporary file has no shared path or other handles. All
        // writes have finished, and the only writable handle is dropped here.
        let map = unsafe { memmap2::Mmap::map(&file)? };
        Ok(Self::File(map))
    }
}

/// Validate executable contents without allocating the archive or its entry.
#[cfg(feature = "profile-validation")]
pub fn validate_workload(
    file: &File,
    manifest: &crate::ActrPackageManifest,
) -> Result<(), crate::PackError> {
    crate::profiles::validate_workload(manifest, |path| {
        if path != manifest.workload.entry {
            return manifest
                .read_declared_file_from(file, path, crate::DEFAULT_MAX_VERIFIED_ENTRY_BYTES)
                .map(Snapshot::Memory);
        }
        let mut zip = crate::oci::open_zip(file)?;
        let entry = zip.by_name(path)?;
        Ok(Snapshot::capture(entry, manifest.workload_file()?.size)?)
    })
}

/// Inspect non-OCI payloads by streaming ZIP entries from a bounded file.
pub fn inspect(file: File) -> Result<crate::InspectedActrPackage, crate::PackError> {
    let limit = addressable_limit();
    if file.metadata()?.len() > limit as u64 {
        return Err(crate::PackError::InvalidPackage(
            "package exceeds archive limit".into(),
        ));
    }
    crate::actr_package::inspect_actr_package_archive(
        &mut crate::oci::open_zip(file)?,
        limit,
        limit,
    )
}

/// Borrow the exact stored executable from a previously verified immutable
/// snapshot. No second allocation proportional to the native library size.
pub fn stored_workload<'a>(
    bytes: &'a [u8],
    manifest: &crate::ActrPackageManifest,
) -> Result<&'a [u8], crate::PackError> {
    let invalid = || crate::PackError::InvalidPackage("invalid stored executable range".into());
    let mut zip = crate::oci::open_zip(io::Cursor::new(bytes))?;
    let file = zip.by_name(&manifest.workload.entry)?;
    if file.compression() != zip::CompressionMethod::Stored
        || file.compressed_size() != file.size()
        || file.size() != manifest.workload_file()?.size
    {
        return Err(invalid());
    }
    let start = file.data_start().ok_or_else(invalid)?;
    let end = start.checked_add(file.size()).ok_or_else(invalid)?;
    let range = usize::try_from(start).map_err(|_| invalid())?
        ..usize::try_from(end).map_err(|_| invalid())?;
    bytes.get(range).ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        MAX_UNPACKED_BYTES,
        oci::{
            OciLimits,
            delta::{Index, Segment},
        },
    };
    use std::io::{Seek, SeekFrom, Write};

    #[test]
    fn budgets_cover_large_contiguous_segments_without_truncation() {
        let limits = OciLimits::default();
        assert_eq!(limits.archive_bytes, 128_u64 << 30);
        assert_eq!(limits.unpacked_layer_bytes, 256_u64 << 30);
        assert_eq!(limits.unpacked_layer_bytes, MAX_UNPACKED_BYTES);
        let hash = "a".repeat(64);
        for size in [
            100_000_000_000,
            100 << 30,
            MAX_ARCHIVE_BYTES,
            MAX_ARCHIVE_BYTES + 1,
        ] {
            let mut index = Index {
                version: 1,
                archive_sha256: hash.clone(),
                archive_size: size,
                segments: vec![
                    Segment {
                        offset: 0,
                        length: size - 1,
                        sha256: hash.clone(),
                    },
                    Segment {
                        offset: size - 1,
                        length: 1,
                        sha256: hash.clone(),
                    },
                ],
            };
            let wire = serde_json::to_vec(&index).unwrap();
            assert_eq!(
                Index::parse(&wire, &hash).is_ok(),
                size <= MAX_ARCHIVE_BYTES
            );
            index.segments[1].length = u64::MAX;
            assert!(index.validate(&hash).is_err());
        }
    }

    #[test]
    fn large_snapshots_are_private_and_over_limit_is_rejected_before_reading() {
        struct NeverRead;
        impl Read for NeverRead {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                panic!("read over-limit input")
            }
        }
        assert!(Snapshot::capture(NeverRead, MAX_ARCHIVE_BYTES + 1).is_err());
        let mut f = tempfile::NamedTempFile::new().unwrap();
        io::copy(&mut io::repeat(42).take(1024 * 1024), &mut f).unwrap();
        let view = Snapshot::open(f.path()).unwrap();
        assert!(matches!(view, Snapshot::File(_)));
        f.as_file().set_len(0).unwrap();
        assert_eq!(view[1024 * 1024 - 1], 42);
        assert!(Snapshot::capture(io::empty(), 22).is_err());
    }

    #[test]
    fn file_backed_pack_keeps_resource_hashes_and_small_archive_compatibility() {
        use crate::{ActrPackOptions, ActrPackageManifest, PackageFileEntry};
        let mut manifest =
            ActrPackageManifest::from_toml(include_str!("../tests/fixtures/registration-v2.toml"))
                .unwrap();
        manifest.workload.profile = "actr.native/1".into();
        let entry = manifest.workload.entry.clone();
        manifest.files.push(PackageFileEntry {
            path: "assets/data".into(),
            role: "resource".into(),
            media_type: "application/octet-stream".into(),
            size: 0,
            sha256: "0".repeat(64),
        });
        let size = 256 * 1024;
        let options = ActrPackOptions {
            manifest,
            payloads: [
                (entry, Snapshot::Memory(b"native".to_vec())),
                (
                    "assets/data".into(),
                    Snapshot::capture(io::repeat(7).take(size), size).unwrap(),
                ),
            ]
            .into(),
            signing_key: ed25519_dalek::SigningKey::from_bytes(&[55; 32]),
        };
        let mut file = tempfile::tempfile().unwrap();
        crate::actr_package::pack_to(&options, &mut file).unwrap();
        let key = options.signing_key.verifying_key();
        let verified = crate::verify_actr_package_file(&file, &key, addressable_limit()).unwrap();
        let len = file.metadata().unwrap().len();
        file.rewind().unwrap();
        let bytes = Snapshot::capture(file.try_clone().unwrap(), len).unwrap();
        let second = crate::verify_actr_package(&bytes, &key).unwrap();
        assert_eq!(second.manifest_raw, verified.manifest_raw);
        assert_eq!(
            stored_workload(&bytes, &verified.manifest).unwrap(),
            b"native"
        );
        let pos = crate::oci::open_zip(&file)
            .unwrap()
            .by_name("assets/data")
            .unwrap()
            .data_start()
            .unwrap();
        file.seek(SeekFrom::Start(pos)).unwrap();
        file.write_all(b"x").unwrap();
        assert!(crate::verify_actr_package_file(&file, &key, addressable_limit()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn sparse_zip64_directory_above_100_gb_is_read_without_scanning_the_hole() {
        let mut file = tempfile::tempfile().unwrap();
        file.seek(SeekFrom::Start(100_000_000_000)).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file(
                "after",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored)
                    .large_file(true),
            )
            .unwrap();
        writer.write_all(b"small").unwrap();
        let mut zip = crate::oci::open_zip(writer.finish().unwrap()).unwrap();
        assert!(zip.central_directory_start() > 100_000_000_000);
        let mut text = String::new();
        zip.by_name("after")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "small");
    }
}
