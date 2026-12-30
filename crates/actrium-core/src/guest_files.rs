use crate::GuestLocalStorage;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use uuid::Uuid;

const MAX_FILE: u64 = 256 * 1024 * 1024;
const MAX_ORIGIN: u64 = 1024 * 1024 * 1024;
const TEXT_STAGE: &str = ".text-";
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

#[cfg(any(target_os = "macos", windows))]
mod text;
#[cfg(windows)]
mod windows_commit;

#[cfg(any(target_os = "macos", windows))]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum InsertAt {
    Start,
    End,
    #[serde(untagged)]
    After(std::num::NonZeroUsize),
}

#[cfg(any(target_os = "macos", windows))]
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields, rename_all_fields = "camelCase")]
enum EditTarget {
    Match {
        old_string: String,
        #[serde(default)]
        replace_all: bool,
    },
    Insert {
        insert_at: InsertAt,
    },
}

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Request {
    #[cfg(any(target_os = "macos", windows))]
    WriteText {
        file_id: Option<Uuid>,
        name: Option<String>,
        content: String,
    },
    #[cfg(any(target_os = "macos", windows))]
    EditText {
        file_id: Uuid,
        new_string: String,
        #[serde(flatten)]
        target: EditTarget,
    },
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

impl Metadata {
    fn new(name: String, size: u64, r#type: String) -> Result<Self> {
        if !valid_name(&name) || r#type.len() > 255 || r#type.chars().any(char::is_control) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            file_id: Uuid::new_v4(),
            name,
            size,
            r#type,
        })
    }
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

pub(crate) type UsageCache = Mutex<HashMap<PathBuf, Usage>>;

pub(crate) struct Usage {
    token: Uuid,
    bytes: u64,
}

struct Files<'a> {
    tmp: PathBuf,
    files: PathBuf,
    lock: File,
    usage: &'a UsageCache,
}

fn regular_file_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options
}

fn open_lock(path: &Path) -> Result<File> {
    let lock = regular_file_options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    let info = lock.metadata()?;
    if !info.is_file() {
        return Err(Error::Invalid);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(Error::Invalid);
        }
    }
    lock.lock()?;
    Ok(lock)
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
        let lock = open_lock(&root.join("lock"))?;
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
        if matches!(op, Request::Abort { .. } | Request::Remove { .. }) {
            self.invalidate_usage()?;
        }
        match op {
            #[cfg(any(target_os = "macos", windows))]
            Request::WriteText {
                file_id: None,
                name: Some(name),
                content,
            } => return self.create_text(name, content),
            #[cfg(any(target_os = "macos", windows))]
            change @ (Request::WriteText { .. } | Request::EditText { .. }) => {
                return self.replace_text(change);
            }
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
                if transfer == 0 {
                    return Err(Error::Invalid);
                }
                return self.finish(&pending(transfer), Metadata::new(name, offset, r#type)?);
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
        let size = regular(&path)?.len();
        #[cfg(windows)]
        let meta = windows_commit::recover(&dir, meta, size)?;
        if size != meta.size {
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
            let entry = entry?;
            let dir = entry.path();
            let info = dir.symlink_metadata()?;
            if info.is_file() {
                continue;
            }
            if !info.is_dir() {
                return Err(Error::Invalid);
            }
            // The origin lock covers the entire text mutation. Only uploads can resume.
            let abandoned_text = entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(TEXT_STAGE.as_bytes());
            let part = dir.join("part");
            if abandoned_text || !part.try_exists()? || dir.join("content").try_exists()? {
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

    fn invalidate_usage(&self) -> Result<()> {
        let shared = self.lock.set_len(0);
        self.cache()?.remove(&self.files);
        Ok(shared?)
    }

    fn cache(&self) -> Result<MutexGuard<'_, HashMap<PathBuf, Usage>>> {
        self.usage
            .lock()
            .map_err(|_| io::Error::other("Guest file usage lock poisoned").into())
    }

    // The lock file holds only a generation token. A new writer replaces it
    // before changing the origin, so another process cannot reuse a stale sum.
    fn usage_before_write(&self, starting: bool, previous: Option<Usage>) -> Result<Usage> {
        let mut lock = &self.lock;
        lock.rewind()?;
        if !starting && let Some(usage) = previous {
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
        Ok(Usage { token, bytes })
    }

    fn write(&self, dir: &Path, offset: u64, bytes: &[u8]) -> Result<()> {
        let len = bytes.len() as u64;
        if offset > MAX_FILE - len {
            return Err(Error::QuotaExceeded);
        }
        // Take the entry before writing so even a partial I/O failure forces a recount.
        let previous = self.cache()?.remove(&self.files);
        let mut usage = self.usage_before_write(offset == 0, previous)?;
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
        self.cache()?.insert(self.files.clone(), usage);
        Ok(())
    }

    fn finish(&self, dir: &Path, meta: Metadata) -> Result<Value> {
        let result = self.publish(dir, meta);
        if let Err(error) = &result {
            // A failed publish may leave bytes that the next scan will reclaim.
            self.invalidate_usage().map_err(|cause| {
                io::Error::other(format!(
                    "Publish failed ({error}) and quota invalidation failed: {cause}"
                ))
            })?;
        }
        result
    }

    // Publishing moves bytes from pending to committed without changing the total.
    fn publish(&self, dir: &Path, meta: Metadata) -> Result<Value> {
        let part = dir.join("part");
        if meta.size == 0 {
            self.write(dir, 0, &[])?;
        }
        if !dir.symlink_metadata()?.is_dir() || regular(&part)?.len() != meta.size {
            return Err(Error::Invalid);
        }
        let value = Self::stage(dir, &meta)?;
        fs::rename(dir, self.files.join(meta.file_id.to_string()))?;
        Ok(value)
    }

    fn stage(dir: &Path, meta: &Metadata) -> Result<Value> {
        let content = dir.join("content");
        fs::create_dir(&content)?;
        let value = serde_json::to_value(meta).map_err(|_| Error::Invalid)?;
        File::create_new(dir.join("metadata.json"))?.write_all(value.to_string().as_bytes())?;
        fs::rename(dir.join("part"), content.join(&meta.name))?;
        Ok(value)
    }
}

fn discard(path: &Path) -> Result<()> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => Ok(result?),
    }
}

// This entry point is separate from file_operation. Both paths are supplied
// by the native picker broker, never decoded from a Guest request.
#[cfg(any(target_os = "macos", windows))]
pub fn stage_reference_text(
    source_path: String,
    output_path: String,
    request: String,
    remaining_millis: u64,
) -> Result<u64> {
    let deadline = std::time::Instant::now()
        .checked_add(Duration::from_millis(remaining_millis))
        .ok_or(Error::Invalid)?;
    let policy = text::Policy::Reference(deadline);
    policy.check_deadline()?;
    if request.len() > 360_000 {
        return Err(Error::Invalid);
    }
    let change: Request = serde_json::from_str(&request).map_err(|_| Error::Invalid)?;
    change.target_id()?;
    let mut source = regular_file_options().open(source_path)?;
    let info = source.metadata()?;
    if !info.is_file() {
        return Err(Error::Invalid);
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let path = Path::new(&output_path);
    let mut out = text::Output::new(options.open(path)?, policy, path)?;
    let count = change.transform(&mut source, info.len(), &mut out)?;
    out.finish()?;
    Ok(count.unwrap_or_default() as u64)
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn stage_reference_text(_: String, _: String, _: String, _: u64) -> Result<u64> {
    Err(Error::Invalid)
}

#[cfg(any(target_os = "macos", windows))]
impl Request {
    fn target_id(&self) -> Result<Uuid> {
        match self {
            Self::WriteText {
                file_id: Some(id),
                name: None,
                ..
            }
            | Self::EditText { file_id: id, .. } => Ok(*id),
            _ => Err(Error::Invalid),
        }
    }

    fn transform(
        self,
        source: &mut File,
        size: u64,
        out: &mut text::Output,
    ) -> Result<Option<usize>> {
        match self {
            Self::WriteText { content, .. } if !content.contains('\0') => {
                out.rewrite(source, size, &content)?;
                Ok(None)
            }
            Self::EditText {
                target, new_string, ..
            } if !new_string.contains('\0') => match target {
                EditTarget::Insert { insert_at } if !new_string.is_empty() => {
                    out.insert(source, size, insert_at, &new_string)?;
                    Ok(Some(1))
                }
                EditTarget::Match {
                    old_string,
                    replace_all,
                } if !old_string.is_empty() && old_string != new_string => out
                    .replace(source, size, &old_string, &new_string, replace_all)
                    .map(Some),
                _ => Err(Error::Invalid),
            },
            _ => Err(Error::Invalid),
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
impl Files<'_> {
    fn create_text(&self, name: String, text: String) -> Result<Value> {
        if text.contains('\0') {
            return Err(Error::Invalid);
        }
        let meta = Metadata::new(name, text.len() as u64, "text/plain".into())?;
        let dir = self.tmp.join(format!("{TEXT_STAGE}{}", meta.file_id));
        if !text.is_empty() {
            self.write(&dir, 0, text.as_bytes())?;
        }
        self.finish(&dir, meta)
    }

    fn replace_text(&self, change: Request) -> Result<Value> {
        let id = change.target_id()?;
        let (mut meta, path) = self.resolve(id)?;
        if meta.size > MAX_FILE {
            return Err(Error::QuotaExceeded);
        }
        let mut source = File::open(path)?;
        // Reclaim stale transfers before creating a new stage under the origin lock.
        self.invalidate_usage()?;
        let other = self
            .used(true)?
            .checked_sub(meta.size)
            .ok_or(Error::Invalid)?;
        let limit = MAX_FILE.min(MAX_ORIGIN.checked_sub(other).ok_or(Error::QuotaExceeded)?);
        let target = self.files.join(id.to_string());
        let dir = self.tmp.join(format!("{TEXT_STAGE}{id}"));
        fs::create_dir(&dir)?;
        let commit = || -> Result<Value> {
            let part = dir.join("part");
            let mut out =
                text::Output::new(File::create_new(&part)?, text::Policy::Stored(limit), &part)?;
            let replacements = change.transform(&mut source, meta.size, &mut out)?;
            drop(source);
            meta.size = out.finish()?;
            let mut result = Self::stage(&dir, &meta)?;
            if let Some(count) = replacements {
                result["replacements"] = count.into();
            }
            #[cfg(target_os = "macos")]
            {
                use rustix::fs::{CWD, RenameFlags, renameat_with};
                renameat_with(CWD, &dir, CWD, target, RenameFlags::EXCHANGE)
                    .map_err(io::Error::from)?;
            }
            #[cfg(windows)]
            windows_commit::publish(&dir, &target, &meta.name, &mut result)?;
            Ok(result)
        };
        let mut result = commit();
        // A cleanup failure after publication must not prompt a retry.
        if let Err(cleanup) = discard(&dir) {
            match &mut result {
                Ok(value) => value["cleanupWarning"] = cleanup.to_string().into(),
                Err(error) => {
                    return Err(io::Error::other(format!(
                        "Text edit failed ({error}) and cleanup failed: {cleanup}"
                    ))
                    .into());
                }
            }
        }
        result
    }
}

#[cfg(test)]
thread_local! {
    static SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaved_origins_scan_once_each() {
        let dir = tempfile::tempdir().unwrap();
        let db = GuestLocalStorage::new(dir.path().join("db").display().to_string());
        SCANS.set(0);
        for offset in 0..8 {
            for origin in ["one", "two"] {
                let files = db.files(origin).unwrap();
                files
                    .write(&files.tmp.join("upload"), offset, b"x")
                    .unwrap();
            }
        }
        assert_eq!(SCANS.get(), 2);
    }

    #[test]
    fn publishing_keeps_the_running_total_for_other_transfers() {
        let dir = tempfile::tempdir().unwrap();
        let db = GuestLocalStorage::new(dir.path().join("db").display().to_string());
        SCANS.set(0);
        for offset in 0..8 {
            let files = db.files("one").unwrap();
            files.write(&files.tmp.join("small-1"), 0, b"x").unwrap();
            let finish = Request::Finish {
                transfer: 1,
                offset: 1,
                name: "small".into(),
                r#type: String::new(),
            };
            files.apply(finish, "small").unwrap();
            files.write(&files.tmp.join("large"), offset, b"x").unwrap();
        }
        assert_eq!(SCANS.get(), 9);
    }

    #[cfg(unix)]
    #[test]
    fn lock_open_rejects_a_symlink_swapped_in_after_validation() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("lock");
        let other = dir.path().join("other");
        fs::write(&lock, b"").unwrap();
        regular(&lock).unwrap();
        fs::rename(&lock, &other).unwrap();
        std::os::unix::fs::symlink(&other, &lock).unwrap();
        assert!(open_lock(&lock).is_err());
    }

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

    fn leave_quota(files: &Files<'_>, remaining: u64) {
        for i in 0..4 {
            let path = files.files.join(i.to_string()).join("content");
            fs::create_dir_all(&path).unwrap();
            File::create(path.join("data"))
                .unwrap()
                .set_len(MAX_FILE - if i == 0 { remaining } else { 0 })
                .unwrap();
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn text_growth_cannot_overcommit_another_stores_upload() {
        let dir = tempfile::tempdir().unwrap();
        let open = || GuestLocalStorage::new(dir.path().join("db").display().to_string());
        let writer = open();
        let editor = open();
        let files = writer.files("one").unwrap();
        leave_quota(&files, 5);
        let text = files.create_text("note".into(), "a".into()).unwrap();
        let id = serde_json::from_value(text["fileId"].clone()).unwrap();
        let active = files.tmp.join("upload");
        files.write(&active, 0, b"x").unwrap();
        drop(files);

        editor
            .files("one")
            .unwrap()
            .replace_text(Request::EditText {
                file_id: id,
                new_string: "abcd".into(),
                target: EditTarget::Match {
                    old_string: "a".into(),
                    replace_all: false,
                },
            })
            .unwrap();
        let files = writer.files("one").unwrap();
        assert!(matches!(
            files.write(&active, 1, b"y"),
            Err(Error::QuotaExceeded)
        ));
        assert_eq!(fs::read(active.join("part")).unwrap(), b"x");
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn shrinking_text_releases_space_for_a_continuation() {
        let dir = tempfile::tempdir().unwrap();
        let db = GuestLocalStorage::new(dir.path().join("db").display().to_string());
        let files = db.files("one").unwrap();
        leave_quota(&files, 5);
        let text = files.create_text("note".into(), "abcd".into()).unwrap();
        let id = serde_json::from_value(text["fileId"].clone()).unwrap();
        let active = files.tmp.join("upload");
        files.write(&active, 0, b"x").unwrap();
        files
            .replace_text(Request::WriteText {
                file_id: Some(id),
                name: None,
                content: "a".into(),
            })
            .unwrap();
        files.write(&active, 1, b"xyz").unwrap();
        assert_eq!(fs::read(active.join("part")).unwrap(), b"xxyz");
    }

    #[test]
    fn failed_publish_reclaims_space_for_a_continuation() {
        check_failed_publish(false);
    }

    #[test]
    fn failed_publish_invalidates_another_stores_cached_total() {
        check_failed_publish(true);
    }

    fn check_failed_publish(other_store: bool) {
        let dir = tempfile::tempdir().unwrap();
        let open = || GuestLocalStorage::new(dir.path().join("db").display().to_string());
        let writer = open();
        let other = open();
        let publisher = if other_store { &other } else { &writer };
        let files = writer.files("one").unwrap();
        leave_quota(&files, 5);
        let active = files.tmp.join("a-1");
        let abandoned = files.tmp.join("b-1");
        files.write(&active, 0, b"a").unwrap();
        files.write(&abandoned, 0, b"bbbb").unwrap();
        // Force metadata creation to fail after finish creates content/.
        File::create(abandoned.join("metadata.json")).unwrap();
        drop(files);

        let finish = Request::Finish {
            transfer: 1,
            offset: 4,
            name: "b".into(),
            r#type: String::new(),
        };
        let result = publisher.files("one").unwrap().apply(finish, "b");
        assert!(matches!(result, Err(Error::Io(e)) if e.kind() == io::ErrorKind::AlreadyExists));
        assert!(abandoned.join("content").is_dir());

        let files = writer.files("one").unwrap();
        files.write(&active, 1, b"xyz").unwrap();
        assert!(!abandoned.exists());
        assert_eq!(fs::read(active.join("part")).unwrap(), b"axyz");
        assert!(matches!(
            files.write(&active, 4, b"xx"),
            Err(Error::QuotaExceeded)
        ));
    }

    #[test]
    fn another_writer_invalidates_the_last_byte_and_abort_releases_it() {
        let dir = tempfile::tempdir().unwrap();
        let open = || GuestLocalStorage::new(dir.path().join("db").display().to_string());
        let a = open();
        let b = open();
        let files = a.files("one").unwrap();
        leave_quota(&files, 3);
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
