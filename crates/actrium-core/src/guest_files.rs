use crate::GuestLocalStorage;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

const MAX_FILE: u64 = 256 * 1024 * 1024;
const MAX_ORIGIN: u64 = 1024 * 1024 * 1024;
const STALE: Duration = Duration::from_secs(3600);
#[derive(Debug, thiserror::Error)]
pub enum GuestFileError {
    #[error("Invalid file or transfer")]
    Invalid,
    #[error("Guest file storage quota exceeded")]
    QuotaExceeded,
    #[error("Guest file operation failed: {0}")]
    Io(#[from] io::Error),
}
use GuestFileError as Error;
type Result<T> = std::result::Result<T, Error>;

const CHUNK: usize = 256 * 1024;

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Request {
    Write {
        transfer: u64,
        offset: u64,
        base64: String,
    },
    Finish {
        transfer: u64,
        offset: u64,
        name: String,
        r#type: String,
    },
    Abort {
        transfer: u64,
    },
    Get {
        file_id: Uuid,
    },
    Remove {
        file_id: Uuid,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    file_id: Uuid,
    name: String,
    size: u64,
    r#type: String,
}

fn digest(value: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(value.as_bytes()))
}

fn directory(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && path.symlink_metadata()?.is_dir() => {
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

fn regular(path: &Path) -> Result<fs::Metadata> {
    let info = path.symlink_metadata()?;
    if !info.is_file() {
        return Err(Error::Invalid);
    }
    Ok(info)
}

fn valid_name(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 255
        || name.ends_with([' ', '.'])
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !matches!(
            stem.as_bytes(),
            [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
        )
}

pub(crate) struct Usage {
    origin: PathBuf,
    token: Uuid,
    bytes: u64,
}

struct Files<'a> {
    tmp: PathBuf,
    files: PathBuf,
    lock: File,
    usage: &'a std::sync::Mutex<Option<Usage>>,
}

impl GuestLocalStorage {
    // Only the verified profile location is shared with key-value storage.
    fn files(&self, origin: &str) -> Result<Files<'_>> {
        if origin.is_empty() || !self.profile_directory()?.is_absolute() {
            return Err(Error::Invalid);
        }
        let base = self.profile_directory()?.join("GuestStorage");
        directory(&base)?;
        let root = base.join(digest(origin));
        directory(&root)?;
        let lock_path = root.join("lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        let lock = match options.create_new(true).open(&lock_path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                regular(&lock_path)?;
                options.create_new(false).open(&lock_path)?
            }
            Err(e) => return Err(e.into()),
        };
        lock.lock()?;
        let tmp = root.join("tmp");
        let files = root.join("files");
        directory(&tmp)?;
        directory(&files)?;
        Ok(Files {
            tmp,
            files,
            lock,
            usage: &self.file_usage,
        })
    }

    /// Native-only resolution. The path never crosses the Guest boundary.
    pub fn stored_file_path(&self, origin: String, file_id: String) -> Result<String> {
        let id = Uuid::parse_str(&file_id).map_err(|_| Error::Invalid)?;
        let files = self.files(&origin)?;
        let (_, path) = files.resolve(id)?;
        path.into_os_string()
            .into_string()
            .map_err(|_| Error::Invalid)
    }

    pub fn file_operation(
        &self,
        origin: String,
        document: String,
        request: String,
    ) -> Result<String> {
        if document.is_empty() || request.len() > 360_000 {
            return Err(Error::Invalid);
        }
        let op = serde_json::from_str(&request).map_err(|_| Error::Invalid)?;
        let files = self.files(&origin)?;
        Ok(files.apply(op, &digest(&document))?.to_string())
    }
}

impl Files<'_> {
    fn apply(&self, op: Request, document: &str) -> Result<Value> {
        let pending = |transfer: u64| self.tmp.join(format!("{document}-{transfer}"));
        if matches!(
            op,
            Request::Abort { .. } | Request::Remove { .. } | Request::Finish { .. }
        ) {
            self.lock.set_len(0)?;
        }
        match op {
            Request::Write {
                transfer,
                offset,
                base64,
            } => {
                let bytes = STANDARD.decode(base64).map_err(|_| Error::Invalid)?;
                if transfer == 0 || bytes.is_empty() || bytes.len() > CHUNK {
                    return Err(Error::Invalid);
                }
                self.write(&pending(transfer), offset, &bytes)?;
            }
            Request::Finish {
                transfer,
                offset,
                name,
                r#type,
            } => {
                if transfer == 0
                    || !valid_name(&name)
                    || r#type.len() > 255
                    || r#type.chars().any(char::is_control)
                {
                    return Err(Error::Invalid);
                }
                let meta = Metadata {
                    file_id: Uuid::new_v4(),
                    name,
                    size: offset,
                    r#type,
                };
                return self.finish(&pending(transfer), meta);
            }
            Request::Abort { transfer } => discard(&pending(transfer))?,
            Request::Get { file_id } => {
                return serde_json::to_value(self.resolve(file_id)?.0).map_err(|_| Error::Invalid);
            }
            Request::Remove { file_id } => discard(&self.files.join(file_id.to_string()))?,
        }
        Ok(Value::Null)
    }

    fn resolve(&self, id: Uuid) -> Result<(Metadata, PathBuf)> {
        let dir = self.files.join(id.to_string());
        let info = dir.join("metadata.json");
        if !dir.symlink_metadata()?.is_dir() || regular(&info)?.len() > 4096 {
            return Err(Error::Invalid);
        }
        let meta: Metadata =
            serde_json::from_slice(&fs::read(info)?).map_err(|_| Error::Invalid)?;
        let content = dir.join("content");
        if meta.file_id != id || !valid_name(&meta.name) || !content.symlink_metadata()?.is_dir() {
            return Err(Error::Invalid);
        }
        let path = content.join(&meta.name);
        if regular(&path)?.len() != meta.size {
            return Err(Error::Invalid);
        }
        Ok((meta, path))
    }

    fn used(&self, starting: bool) -> Result<u64> {
        #[cfg(test)]
        SCANS.with(|count| count.set(count.get() + 1));
        let mut total = 0;
        for item in fs::read_dir(&self.files)? {
            let entry = item?;
            let kind = entry.file_type()?;
            if kind.is_file() {
                continue;
            }
            if !kind.is_dir() {
                return Err(Error::Invalid);
            }
            let content = entry.path().join("content");
            if !content.symlink_metadata()?.is_dir() {
                return Err(Error::Invalid);
            }
            for file in fs::read_dir(content)? {
                total += regular(&file?.path())?.len();
            }
        }
        for entry in fs::read_dir(&self.tmp)? {
            let dir = entry?.path();
            let info = dir.symlink_metadata()?;
            if info.is_file() {
                continue;
            }
            if !info.is_dir() {
                return Err(Error::Invalid);
            }
            // The origin lock covers finish. An incomplete publish cannot still be active.
            let part = dir.join("part");
            if !part.try_exists()? || dir.join("content").try_exists()? {
                discard(&dir)?;
                continue;
            }
            let part = regular(&part)?;
            if starting && part.modified()?.elapsed().is_ok_and(|age| age > STALE) {
                discard(&dir)?;
                continue;
            }
            total += part.len();
        }
        Ok(total)
    }

    // The lock file holds only a generation token. A new writer replaces it
    // before changing the origin, so another process cannot reuse a stale sum.
    fn usage_before_write(&self, starting: bool, previous: Option<Usage>) -> Result<Usage> {
        let mut lock = &self.lock;
        lock.rewind()?;
        if !starting
            && let Some(usage) = previous
            && usage.origin == self.files
        {
            let mut token = [0; 16];
            if lock.read(&mut token)? == token.len() && token == *usage.token.as_bytes() {
                return Ok(usage);
            }
            lock.rewind()?;
        }
        lock.set_len(0)?;
        let bytes = self.used(starting)?;
        let token = Uuid::new_v4();
        lock.write_all(token.as_bytes())?;
        Ok(Usage {
            origin: self.files.clone(),
            token,
            bytes,
        })
    }

    fn write(&self, dir: &Path, offset: u64, bytes: &[u8]) -> Result<()> {
        let len = bytes.len() as u64;
        if offset > MAX_FILE - len {
            return Err(Error::QuotaExceeded);
        }
        // Take the entry before writing so even a partial I/O failure forces a recount.
        let mut cache = self
            .usage
            .lock()
            .map_err(|_| io::Error::other("Guest file usage lock poisoned"))?;
        let mut usage = self.usage_before_write(offset == 0, cache.take())?;
        if usage.bytes > MAX_ORIGIN - len {
            return Err(Error::QuotaExceeded);
        }
        let part = dir.join("part");
        if offset == 0 {
            fs::create_dir(dir)?;
            let mut file = File::create_new(part)?;
            file.write_all(bytes)?;
        } else {
            if !dir.symlink_metadata()?.is_dir() || regular(&part)?.len() != offset {
                return Err(Error::Invalid);
            }
            OpenOptions::new()
                .append(true)
                .open(part)?
                .write_all(bytes)?;
        }
        usage.bytes += len;
        *cache = Some(usage);
        Ok(())
    }

    // Publish the file and metadata together with a same-volume rename.
    fn finish(&self, dir: &Path, meta: Metadata) -> Result<Value> {
        let part = dir.join("part");
        if meta.size == 0 {
            self.write(dir, 0, &[])?;
        }
        if !dir.symlink_metadata()?.is_dir() || regular(&part)?.len() != meta.size {
            return Err(Error::Invalid);
        }
        let content = dir.join("content");
        fs::create_dir(&content)?;
        let value = serde_json::to_value(&meta).map_err(|_| Error::Invalid)?;
        File::create_new(dir.join("metadata.json"))?.write_all(value.to_string().as_bytes())?;
        fs::rename(&part, content.join(&meta.name))?;
        fs::rename(dir, self.files.join(meta.file_id.to_string()))?;
        Ok(value)
    }
}

fn discard(path: &Path) -> Result<()> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => Ok(result?),
    }
}

#[cfg(test)]
thread_local! {
    static SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_dangling_lock_symlink_cannot_redirect_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let db = GuestLocalStorage::new(dir.path().join("db").display().to_string());
        let files = db.files("one").unwrap();
        let lock = files.tmp.with_file_name("lock");
        drop(files);
        fs::remove_file(&lock).unwrap();
        let outside = dir.path().join("outside");
        std::os::unix::fs::symlink(&outside, lock).unwrap();
        assert!(db.files("one").is_err());
        assert!(!outside.exists());
    }

    #[test]
    fn continuation_chunks_reuse_the_origin_scan() {
        let dir = tempfile::tempdir().unwrap();
        let db = GuestLocalStorage::new(dir.path().join("db").display().to_string());
        let files = db.files("one").unwrap();
        for _ in 0..100 {
            let path = files.files.join(Uuid::new_v4().to_string()).join("content");
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("data"), b"x").unwrap();
        }
        drop(files);
        SCANS.set(0);
        for offset in 0..16 {
            let files = db.files("one").unwrap();
            files
                .write(&files.tmp.join("upload"), offset, b"x")
                .unwrap();
        }
        assert_eq!(SCANS.get(), 1);
    }

    #[test]
    fn another_writer_invalidates_the_last_byte_and_abort_releases_it() {
        let dir = tempfile::tempdir().unwrap();
        let open = || GuestLocalStorage::new(dir.path().join("db").display().to_string());
        let a = open();
        let b = open();
        let files = a.files("one").unwrap();
        for i in 0..4 {
            let path = files.files.join(i.to_string()).join("content");
            fs::create_dir_all(&path).unwrap();
            File::create(path.join("data"))
                .unwrap()
                .set_len(MAX_FILE - if i == 0 { 3 } else { 0 })
                .unwrap();
        }
        drop(files);
        let write = |db: &GuestLocalStorage, name: &str, offset| {
            let files = db.files("one").unwrap();
            files.write(&files.tmp.join(format!("{name}-1")), offset, b"x")
        };
        write(&a, "a", 0).unwrap();
        write(&b, "b", 0).unwrap();
        write(&a, "a", 1).unwrap();
        assert!(matches!(write(&b, "b", 1), Err(Error::QuotaExceeded)));
        // Refill the last byte so abort must invalidate a live cached total.
        a.files("one")
            .unwrap()
            .apply(Request::Abort { transfer: 1 }, "a")
            .unwrap();
        write(&a, "a", 0).unwrap();
        write(&a, "a", 1).unwrap();
        b.files("one")
            .unwrap()
            .apply(Request::Abort { transfer: 1 }, "b")
            .unwrap();
        write(&a, "a", 2).unwrap();
    }

    #[test]
    fn stray_files_are_ignored_without_following_links() {
        let dir = tempfile::tempdir().unwrap();
        let db = GuestLocalStorage::new(dir.path().join("db").display().to_string());
        let files = db.files("one").unwrap();
        let source = files.tmp.join("upload");
        files.write(&source, 0, b"abc").unwrap();
        let id = Uuid::new_v4();
        files
            .finish(
                &source,
                Metadata {
                    file_id: id,
                    name: "test".into(),
                    size: 3,
                    r#type: String::new(),
                },
            )
            .unwrap();
        for root in [&files.files, &files.tmp] {
            let path = root.join(".DS_Store");
            fs::write(&path, b"metadata").unwrap();
            files.write(&source, 0, b"x").unwrap();
            discard(&source).unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"metadata");
            assert_eq!(fs::read(files.resolve(id).unwrap().1).unwrap(), b"abc");
            #[cfg(unix)]
            {
                fs::remove_file(&path).unwrap();
                std::os::unix::fs::symlink(dir.path(), &path).unwrap();
                assert!(matches!(files.write(&source, 0, b"x"), Err(Error::Invalid)));
                fs::remove_file(path).unwrap();
            }
        }
    }
}
