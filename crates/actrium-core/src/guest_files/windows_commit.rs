use super::{Error, Metadata, Result, regular};
use serde_json::Value;
use std::{fs, io, path::Path};

// Windows cannot exchange nonempty directories. Under the origin lock, publish
// the new bytes by a single same-volume file rename. Only the length can change
// in metadata, so the content length identifies the committed version on reopen.
pub(super) fn publish(stage: &Path, target: &Path, name: &str, result: &mut Value) -> Result<()> {
    let pending = target.join("metadata.pending");
    fs::rename(stage.join("metadata.json"), &pending)?;
    let content = Path::new("content").join(name);
    if let Err(error) = fs::rename(stage.join(&content), target.join(&content)) {
        fs::remove_file(&pending).map_err(|cleanup| {
            io::Error::other(format!(
                "File replacement failed ({error}) and cleanup failed: {cleanup}"
            ))
        })?;
        return Err(error.into());
    }
    // The content is already committed. Retry the metadata rename on resolution.
    if let Err(error) = fs::rename(pending, target.join("metadata.json")) {
        result["cleanupWarning"] = error.to_string().into();
    }
    Ok(())
}

pub(super) fn recover(dir: &Path, current: Metadata, size: u64) -> Result<Metadata> {
    let pending = dir.join("metadata.pending");
    if !pending.try_exists()? {
        return Ok(current);
    }
    if regular(&pending)?.len() > 4096 {
        return Err(Error::Invalid);
    }
    if current.size == size {
        fs::remove_file(pending)?;
        return Ok(current);
    }
    let next: Metadata =
        serde_json::from_slice(&fs::read(&pending)?).map_err(|_| Error::Invalid)?;
    if next.file_id != current.file_id
        || next.name != current.name
        || next.r#type != current.r#type
        || next.size != size
        || size > super::MAX_FILE
    {
        return Err(Error::Invalid);
    }
    fs::rename(pending, dir.join("metadata.json"))?;
    Ok(next)
}
