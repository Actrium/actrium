use crate::GuestLocalStorage;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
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

struct Files {
    tmp: PathBuf,
    files: PathBuf,
    _lock: File,
}

impl GuestLocalStorage {
    // Only the verified profile location is shared with key-value storage.
    fn files(&self, origin: &str) -> Result<Files> {
        if origin.is_empty() || !self.profile_directory()?.is_absolute() {
            return Err(Error::Invalid);
        }
        let base = self.profile_directory()?.join("GuestStorage");
        directory(&base)?;
        let root = base.join(digest(origin));
        directory(&root)?;
        let lock_path = root.join("lock");
        if lock_path.try_exists()? {
            regular(&lock_path)?;
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock.lock()?;
        let tmp = root.join("tmp");
        let files = root.join("files");
        directory(&tmp)?;
        directory(&files)?;
        Ok(Files {
            tmp,
            files,
            _lock: lock,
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

impl Files {
    fn apply(&self, op: Request, document: &str) -> Result<Value> {
        let pending = |transfer: u64| self.tmp.join(format!("{document}-{transfer}"));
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
        let mut total = 0;
        for item in fs::read_dir(&self.files)? {
            let entry = item?;
            if !entry.file_type()?.is_dir() {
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

    fn write(&self, dir: &Path, offset: u64, bytes: &[u8]) -> Result<()> {
        let len = bytes.len() as u64;
        if offset > MAX_FILE - len || self.used(offset == 0)? > MAX_ORIGIN - len {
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
