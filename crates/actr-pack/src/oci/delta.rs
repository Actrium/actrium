//! A transport index for the exact bytes of a signed OCI archive.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{CONTAINER_PROFILE, OciLimits, VerifiedOciPackage, archive, invalid, layout, require};
use crate::{
    ActrPackageManifest, PackError, actr_package::read_actr_package_manifest,
    read_actr_package_file_manifest,
};

pub const MAX_INDEX_BYTES: u64 = 1024 * 1024;
pub const MAX_SEGMENTS: usize = 4096;
pub use crate::MAX_ARCHIVE_BYTES;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub offset: u64,
    pub length: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Index {
    pub version: u8,
    pub archive_sha256: String,
    pub archive_size: u64,
    pub segments: Vec<Segment>,
}

pub fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Index {
    pub fn parse(bytes: &[u8], expected: &str) -> Result<Self, PackError> {
        require(
            bytes.len() as u64 <= MAX_INDEX_BYTES,
            "delta index exceeds its size limit",
        )?;
        let index: Self = serde_json::from_slice(bytes)
            .map_err(|error| invalid(format!("invalid delta index: {error}")))?;
        index.validate(expected)?;
        Ok(index)
    }

    pub fn validate(&self, expected: &str) -> Result<(), PackError> {
        require(
            self.version == 1
                && valid_digest(expected)
                && self.archive_sha256 == expected
                && (1..=MAX_ARCHIVE_BYTES).contains(&self.archive_size)
                && (1..=MAX_SEGMENTS).contains(&self.segments.len()),
            "invalid delta index identity or size",
        )?;
        let mut next = 0_u64;
        for segment in &self.segments {
            require(
                segment.offset == next && segment.length != 0 && valid_digest(&segment.sha256),
                "invalid delta segment",
            )?;
            next = next
                .checked_add(segment.length)
                .ok_or_else(|| invalid("delta segment overflow"))?;
            require(
                next <= self.archive_size,
                "delta segment exceeds archive size",
            )?;
        }
        require(
            next == self.archive_size,
            "delta index does not cover the archive",
        )
    }

    pub fn from_oci(file: &mut File) -> Result<Self, PackError> {
        let archive_size = file.metadata()?.len();
        require(
            (1..=MAX_ARCHIVE_BYTES).contains(&archive_size),
            "OCI archive exceeds delta size limit",
        )?;
        let mut layers = layers(file)?;
        layers.sort_unstable_by_key(|segment| segment.offset);
        let mut archive_hash = Sha256::new();
        let mut segments = Vec::new();
        let mut offset = 0_u64;
        for blob in layers {
            require(blob.offset >= offset, "overlapping OCI package ranges")?;
            if offset < blob.offset {
                segments.push(hash_segment(
                    file,
                    offset,
                    blob.offset - offset,
                    &mut archive_hash,
                )?);
            }
            let segment = hash_segment(file, blob.offset, blob.length, &mut archive_hash)?;
            require(segment.sha256 == blob.sha256, "OCI payload digest mismatch")?;
            offset = blob
                .offset
                .checked_add(blob.length)
                .ok_or_else(|| invalid("OCI blob range overflow"))?;
            segments.push(segment);
        }
        if offset < archive_size {
            segments.push(hash_segment(
                file,
                offset,
                archive_size - offset,
                &mut archive_hash,
            )?);
        }
        let archive_sha256 = hex::encode(archive_hash.finalize());
        let index = Self {
            version: 1,
            archive_sha256,
            archive_size,
            segments,
        };
        index.validate(&index.archive_sha256)?;
        Ok(index)
    }

    /// Index any hosted package. Containers expose OCI layers and large resources.
    pub fn from_package(file: &mut File) -> Result<Self, PackError> {
        let size = file.metadata()?.len();
        require(
            (1..=MAX_ARCHIVE_BYTES).contains(&size),
            "package size must be between 1 byte and 128 GiB",
        )?;
        let manifest = read_actr_package_file_manifest(file)?;
        if manifest.workload.profile == CONTAINER_PROFILE {
            return Self::from_oci(file);
        }
        let mut hash = Sha256::new();
        let segment = hash_segment(file, 0, size, &mut hash)?;
        Ok(Self {
            version: 1,
            archive_sha256: segment.sha256.clone(),
            archive_size: size,
            segments: vec![segment],
        })
    }
}

/// Find reusable ranges without reading payloads. Callers must check the bytes
/// against the digest before accepting any candidate from a previous archive.
pub fn layers(file: &mut File) -> Result<Vec<Segment>, PackError> {
    let archive_size = file.metadata()?.len();
    require(
        (1..=MAX_ARCHIVE_BYTES).contains(&archive_size),
        "OCI archive exceeds delta size limit",
    )?;
    let (start, length, mut resources) = {
        let mut zip = archive::open_zip(&mut *file)?;
        let (manifest, _) = read_actr_package_manifest(&mut zip)?;
        require(
            manifest.workload.profile == CONTAINER_PROFILE,
            "delta indexes require an OCI package",
        )?;
        // Keep small files in the surrounding ranges. Isolating every config
        // file would turn a single request into many tiny header/body pairs.
        let mut resources = Vec::new();
        for resource in manifest
            .files
            .iter()
            .filter(|e| e.role == "resource" && e.size >= 1 << 20)
        {
            let entry = zip.by_name(&resource.path)?;
            let offset = entry
                .data_start()
                .ok_or_else(|| invalid("missing resource offset"))?;
            require(
                entry.is_file()
                    && !entry.encrypted()
                    && entry.compression() == zip::CompressionMethod::Stored
                    && entry.compressed_size() == resource.size
                    && entry.size() == resource.size
                    && offset
                        .checked_add(resource.size)
                        .is_some_and(|end| end <= archive_size),
                "invalid stored resource range",
            )?;
            resources.push(Segment {
                offset,
                length: resource.size,
                sha256: resource.sha256.to_ascii_lowercase(),
            });
        }
        let entry = zip.by_name(&manifest.workload.entry)?;
        require(
            entry.compression() == zip::CompressionMethod::Stored
                && entry.compressed_size() == entry.size(),
            "OCI image tar must be stored without ZIP compression",
        )?;
        (
            entry
                .data_start()
                .ok_or_else(|| invalid("missing OCI image byte offset"))?,
            entry.size(),
            resources,
        )
    };
    require(
        start
            .checked_add(length)
            .is_some_and(|end| end <= archive_size),
        "OCI image exceeds archive size",
    )?;
    let view = Window::new(file, start, length)?;
    let mut ranges: Vec<_> = layout::blob_ranges(view, length)?
        .into_iter()
        .map(|(offset, length, sha256)| Segment {
            offset: start + offset,
            length,
            sha256,
        })
        .collect();
    // Each isolated payload adds at most two segments, including the gap
    // before it. Preserve the existing OCI layout when nearing the index cap.
    let budget = ((MAX_SEGMENTS - 1) / 2).saturating_sub(ranges.len());
    if resources.len() > budget {
        resources.sort_by_key(|s| std::cmp::Reverse(s.length));
        resources.truncate(budget);
    }
    ranges.extend(resources);
    Ok(ranges)
}

fn hash_segment(
    file: &mut File,
    offset: u64,
    length: u64,
    archive: &mut Sha256,
) -> Result<Segment, PackError> {
    file.seek(SeekFrom::Start(offset))?;
    let mut hash = Sha256::new();
    let mut remaining = length;
    let mut buffer = [0; 64 * 1024];
    while remaining != 0 {
        let len = remaining.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..len])?;
        hash.update(&buffer[..len]);
        archive.update(&buffer[..len]);
        remaining -= len as u64;
    }
    Ok(Segment {
        offset,
        length,
        sha256: hex::encode(hash.finalize()),
    })
}

struct Window<'a> {
    file: &'a mut File,
    start: u64,
    len: u64,
    position: u64,
}

impl<'a> Window<'a> {
    fn new(file: &'a mut File, start: u64, len: u64) -> io::Result<Self> {
        file.seek(SeekFrom::Start(start))?;
        Ok(Self {
            file,
            start,
            len,
            position: 0,
        })
    }
}

impl Read for Window<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let length = (self.len - self.position).min(buffer.len() as u64) as usize;
        let read = self.file.read(&mut buffer[..length])?;
        self.position += read as u64;
        Ok(read)
    }
}

impl Seek for Window<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let offset = match position {
            SeekFrom::Start(offset) => i128::from(offset),
            SeekFrom::End(offset) => i128::from(self.len) + i128::from(offset),
            SeekFrom::Current(offset) => i128::from(self.position) + i128::from(offset),
        };
        if !(0..=i128::from(self.len)).contains(&offset) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek outside OCI image",
            ));
        }
        self.file
            .seek(SeekFrom::Start(self.start + offset as u64))?;
        self.position = offset as u64;
        Ok(self.position)
    }
}

#[derive(Clone, Debug)]
pub struct Store(PathBuf);

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self(root.into())
    }

    pub fn blob_path(&self, digest: &str) -> Result<PathBuf, PackError> {
        require(valid_digest(digest), "invalid delta blob digest")?;
        Ok(self.blobs_dir().join(digest))
    }

    pub fn blobs_dir(&self) -> PathBuf {
        self.0.join("blobs/sha256")
    }

    fn index_path(&self, digest: &str) -> Result<PathBuf, PackError> {
        require(valid_digest(digest), "invalid delta archive digest")?;
        Ok(self.indexes_dir().join(format!("{digest}.json")))
    }

    pub fn indexes_dir(&self) -> PathBuf {
        self.0.join("indexes")
    }

    pub fn index(&self, digest: &str) -> Result<Index, PackError> {
        let file = File::open(self.index_path(digest)?)?;
        let mut bytes = Vec::new();
        file.take(MAX_INDEX_BYTES + 1).read_to_end(&mut bytes)?;
        Index::parse(&bytes, digest)
    }

    pub fn publish(&self, index: &Index) -> Result<(), PackError> {
        self.publish_staged(index, &self.indexes_dir())
    }

    /// Publish using a temporary file in a caller-managed directory on the same filesystem.
    pub fn publish_staged(&self, index: &Index, staging: &Path) -> Result<(), PackError> {
        index.validate(&index.archive_sha256)?;
        let path = self.index_path(&index.archive_sha256)?;
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        fs::create_dir_all(staging)?;
        let mut temp = tempfile::NamedTempFile::new_in(staging)?;
        serde_json::to_writer(&mut temp, index).map_err(|error| invalid(error.to_string()))?;
        require(
            temp.as_file().metadata()?.len() <= MAX_INDEX_BYTES,
            "delta index exceeds its size limit",
        )?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    /// Copy one exact segment into the store. A failed checksum leaves no cache entry.
    pub fn cache_segment(&self, segment: &Segment, source: impl Read) -> Result<(), PackError> {
        self.cache_segment_staged(segment, source, &self.blobs_dir())
    }

    /// Cache using a temporary file in a caller-managed directory on the same filesystem.
    pub fn cache_segment_staged(
        &self,
        segment: &Segment,
        source: impl Read,
        staging: &Path,
    ) -> Result<(), PackError> {
        let path = self.blob_path(&segment.sha256)?;
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        fs::create_dir_all(staging)?;
        let mut file = tempfile::NamedTempFile::new_in(staging)?;
        copy_verified(segment, source, &mut file)?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    pub fn open_blob(&self, segment: &Segment) -> Result<File, PackError> {
        let file = File::open(self.blob_path(&segment.sha256)?)?;
        let metadata = file.metadata()?;
        require(
            metadata.is_file() && metadata.len() == segment.length,
            "delta blob size mismatch",
        )?;
        Ok(file)
    }

    pub fn assemble(&self, index: &Index, output: impl Write) -> Result<(), PackError> {
        Self::assemble_from(index, output, |segment| self.open_blob(segment))
    }

    /// Assemble and verify a published archive in a temporary file.
    pub fn assemble_file(&self, index: &Index) -> Result<File, PackError> {
        let mut file = tempfile::tempfile()?;
        self.assemble(index, &mut file)?;
        file.rewind()?;
        Ok(file)
    }

    /// Verify and assemble an archive from the caller's eligible segment sources.
    pub fn assemble_from(
        index: &Index,
        mut output: impl Write,
        mut open_blob: impl FnMut(&Segment) -> Result<File, PackError>,
    ) -> Result<(), PackError> {
        index.validate(&index.archive_sha256)?;
        let mut hash = Sha256::new();
        let mut output = HashedWriter {
            output: &mut output,
            hash: &mut hash,
        };
        for segment in &index.segments {
            copy_verified(segment, open_blob(segment)?, &mut output)?;
        }
        require(
            hex::encode(hash.finalize()) == index.archive_sha256,
            "assembled archive SHA-256 mismatch",
        )
    }

    /// Verify an archive directly from segment files in one sequential read pass
    /// without writing an assembled temporary copy to disk.
    pub fn verify_segmented(
        index: &Index,
        open_blob: impl FnMut(&Segment) -> Result<File, PackError>,
    ) -> Result<VerifiedSegmentedArchive, PackError> {
        VerifiedSegmentedArchive::open_and_verify(index, open_blob)
    }
}

/// A segment authenticated in a single sequential pass over its backing file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedSegment {
    pub offset: u64,
    pub length: u64,
    pub sha256: String,
    pub crc32: u32,
}

#[derive(Clone)]
pub struct SegmentedReader {
    backing: Arc<SegmentedBacking>,
    position: u64,
}

struct SegmentedBacking {
    archive_size: u64,
    segments: Vec<PinnedSegment>,
}

struct PinnedSegment {
    offset: u64,
    length: u64,
    file: Arc<File>,
}

impl Read for SegmentedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.backing.archive_size || buf.is_empty() {
            return Ok(0);
        }
        let idx = self
            .backing
            .segments
            .partition_point(|segment| segment.offset <= self.position)
            .checked_sub(1)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing delta segment"))?;
        let segment = &self.backing.segments[idx];
        let seg_offset = self.position - segment.offset;
        let avail = (segment.length - seg_offset).min(buf.len() as u64) as usize;
        let read = read_file_at(&segment.file, &mut buf[..avail], seg_offset)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated delta segment",
            ));
        }
        self.position += read as u64;
        Ok(read)
    }
}

impl Seek for SegmentedReader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let next = match position {
            SeekFrom::Start(offset) => i128::from(offset),
            SeekFrom::End(offset) => i128::from(self.backing.archive_size) + i128::from(offset),
            SeekFrom::Current(offset) => i128::from(self.position) + i128::from(offset),
        };
        if !(0..=i128::from(self.backing.archive_size)).contains(&next) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek outside segmented archive",
            ));
        }
        self.position = next as u64;
        Ok(self.position)
    }
}

/// Read-only cursor over one pinned segment file without mutating its OS offset.
pub struct BlobSliceReader {
    file: Arc<File>,
    offset: u64,
    length: u64,
}

impl Read for BlobSliceReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.offset >= self.length || buf.is_empty() {
            return Ok(0);
        }
        let avail = (self.length - self.offset).min(buf.len() as u64) as usize;
        let read = read_file_at(&self.file, &mut buf[..avail], self.offset)?;
        self.offset += read as u64;
        Ok(read)
    }
}

/// An archive whose segment digests and whole-archive SHA-256 have been
/// verified directly from pinned segment file descriptors.
pub struct VerifiedSegmentedArchive {
    reader: SegmentedReader,
    segments: Vec<VerifiedSegment>,
    blobs: HashMap<String, Arc<File>>,
    digest: [u8; 32],
}

impl VerifiedSegmentedArchive {
    /// Open every unique segment handle up front, then verify all segment
    /// digests, CRC32s, and the whole-archive SHA-256 in a single read pass.
    pub fn open_and_verify(
        index: &Index,
        mut open_blob: impl FnMut(&Segment) -> Result<File, PackError>,
    ) -> Result<Self, PackError> {
        index.validate(&index.archive_sha256)?;
        let mut blobs: HashMap<String, Arc<File>> = HashMap::new();
        for segment in &index.segments {
            if !blobs.contains_key(&segment.sha256) {
                let file = open_blob(segment)?;
                let metadata = file.metadata()?;
                require(
                    metadata.is_file() && metadata.len() == segment.length,
                    "delta blob size mismatch",
                )?;
                blobs.insert(segment.sha256.clone(), Arc::new(file));
            }
        }
        Self::verify_opened(index, blobs)
    }

    /// Verify already-opened segment handles in one sequential pass.
    pub fn verify_opened(
        index: &Index,
        blobs: HashMap<String, Arc<File>>,
    ) -> Result<Self, PackError> {
        index.validate(&index.archive_sha256)?;
        let mut archive_hash = Sha256::new();
        let mut pinned = Vec::with_capacity(index.segments.len());
        let mut verified = Vec::with_capacity(index.segments.len());
        let mut buffer = [0u8; 64 * 1024];
        for segment in &index.segments {
            let file = blobs
                .get(&segment.sha256)
                .ok_or_else(|| invalid("missing opened delta blob"))?;
            let metadata = file.metadata()?;
            require(
                metadata.is_file() && metadata.len() == segment.length,
                "delta blob size mismatch",
            )?;
            let mut seg_hash = Sha256::new();
            let mut seg_crc = flate2::Crc::new();
            let mut pos = 0_u64;
            while pos < segment.length {
                let len = (segment.length - pos).min(buffer.len() as u64) as usize;
                let read = read_file_at(file, &mut buffer[..len], pos)?;
                require(read != 0, "delta segment checksum mismatch")?;
                seg_hash.update(&buffer[..read]);
                seg_crc.update(&buffer[..read]);
                archive_hash.update(&buffer[..read]);
                pos += read as u64;
            }
            let mut trailing = [0u8; 1];
            require(
                read_file_at(file, &mut trailing, segment.length)? == 0
                    && hex::encode(seg_hash.finalize()) == segment.sha256,
                "delta segment checksum mismatch",
            )?;
            pinned.push(PinnedSegment {
                offset: segment.offset,
                length: segment.length,
                file: Arc::clone(file),
            });
            verified.push(VerifiedSegment {
                offset: segment.offset,
                length: segment.length,
                sha256: segment.sha256.clone(),
                crc32: seg_crc.sum(),
            });
        }
        let digest: [u8; 32] = archive_hash.finalize().into();
        require(
            hex::encode(digest) == index.archive_sha256,
            "assembled archive SHA-256 mismatch",
        )?;
        let reader = SegmentedReader {
            backing: Arc::new(SegmentedBacking {
                archive_size: index.archive_size,
                segments: pinned,
            }),
            position: 0,
        };
        Ok(Self {
            reader,
            segments: verified,
            blobs,
            digest,
        })
    }

    pub fn reader(&self) -> SegmentedReader {
        self.reader.clone()
    }

    pub fn archive_digest(&self) -> [u8; 32] {
        self.digest
    }

    pub fn manifest(&self) -> Result<ActrPackageManifest, PackError> {
        let mut zip = archive::open_zip(self.reader.clone())?;
        let (manifest, _) = read_actr_package_manifest(&mut zip)?;
        Ok(manifest)
    }

    /// Verify an OCI package directly against the pinned segments without
    /// writing an assembled archive copy or re-hashing pre-verified large
    /// stored resources.
    pub fn verify_oci(
        &self,
        public_key: &VerifyingKey,
        limits: OciLimits,
        staging_parent: Option<&Path>,
    ) -> Result<VerifiedOciPackage, PackError> {
        archive::verify_segmented_oci(
            self.reader.clone(),
            &self.segments,
            self.digest,
            limits,
            public_key,
            staging_parent,
        )
    }

    /// True when `candidate` refers to the exact same file already verified by
    /// this archive (same device, inode, size, and modification timestamp).
    pub fn matches_blob(&self, sha256: &str, candidate: &File) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let Some(verified) = self.blobs.get(sha256) else {
                return false;
            };
            let (Ok(a), Ok(b)) = (verified.metadata(), candidate.metadata()) else {
                return false;
            };
            a.is_file()
                && b.is_file()
                && a.dev() == b.dev()
                && a.ino() == b.ino()
                && a.len() == b.len()
                && a.mtime() == b.mtime()
                && a.mtime_nsec() == b.mtime_nsec()
        }
        #[cfg(not(unix))]
        {
            let _ = (sha256, candidate);
            false
        }
    }

    /// Open a read-only slice over a pinned verified segment file.
    pub fn open_segment_reader(
        &self,
        sha256: &str,
        length: u64,
    ) -> Result<BlobSliceReader, PackError> {
        let file = self
            .blobs
            .get(sha256)
            .ok_or_else(|| invalid("missing verified delta blob"))?;
        Ok(BlobSliceReader {
            file: Arc::clone(file),
            offset: 0,
            length,
        })
    }

    /// Return the single pinned backing file when the entire archive is stored
    /// in one blob.
    pub fn single_blob(&self, sha256: &str) -> Option<&File> {
        (self.segments.len() == 1 && self.segments[0].sha256 == sha256)
            .then(|| self.blobs.get(sha256).map(Arc::as_ref))
            .flatten()
    }
}

#[cfg(unix)]
fn read_file_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buf, offset)
}

#[cfg(windows)]
fn read_file_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(buf, offset)
}

pub fn copy_verified(
    segment: &Segment,
    source: impl Read,
    output: impl Write,
) -> Result<(), PackError> {
    let (digest, size) = archive::hash_and_copy(source, output, segment.length)?;
    require(
        size == segment.length && hex::encode(digest) == segment.sha256,
        "delta segment checksum mismatch",
    )
}

struct HashedWriter<'a, W> {
    output: &'a mut W,
    hash: &'a mut Sha256,
}

impl<W: Write> Write for HashedWriter<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.output.write(bytes)?;
        self.hash.update(&bytes[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}
