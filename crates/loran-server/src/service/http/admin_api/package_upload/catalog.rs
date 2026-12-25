use std::{
    fs::{self, File},
    io,
    path::Path,
};

use actr_pack::{
    ActrPackageManifest, PackError,
    oci::delta::{Store, valid_digest},
    read_actr_package_file_manifest,
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub(super) struct Entry {
    pub(super) actr_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) display_name: Option<String>,
    pub(super) runtime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) signing_key_id: Option<String>,
    /// Set only when this archive was published together with a release-key profile.
    #[serde(default)]
    pub(super) has_profile: bool,
}

impl Entry {
    pub(super) fn from_manifest(manifest: &ActrPackageManifest, size: u64) -> Self {
        Self {
            actr_type: manifest.actr_type(),
            display_name: manifest.display_name().map(str::to_owned),
            runtime: manifest.workload.profile.clone(),
            size: Some(size),
            signing_key_id: Some(manifest.signature.key_id.clone()),
            has_profile: false,
        }
    }
}

pub(super) fn register(directory: &Path, digest: &str, entry: &Entry) -> io::Result<()> {
    let directory = directory.join("catalog");
    fs::create_dir_all(&directory)?;
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    serde_json::to_writer(&mut file, entry)?;
    file.as_file().sync_all()?;
    file.persist(directory.join(format!("{digest}.json")))
        .map_err(|error| error.error)?;
    Ok(())
}

pub(super) fn list(directory: &Path, store: &Store) -> io::Result<Vec<(String, Entry)>> {
    let indexes = match fs::read_dir(store.indexes_dir()) {
        Ok(indexes) => indexes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut entries = Vec::new();
    for file in indexes {
        let file = file?;
        let name = file.file_name();
        let Some(digest) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".json"))
            .filter(|digest| valid_digest(digest))
        else {
            continue;
        };
        if !file.file_type()?.is_file() {
            continue;
        }
        // The published transport index is installed only after all blobs are
        // committed. A catalog entry alone never makes a package selectable.
        match read_entry(directory, store, digest) {
            Ok(entry) => entries.push((digest.to_owned(), entry)),
            Err(error) => {
                tracing::warn!(%digest, %error, "Could not read published package metadata")
            }
        }
    }
    Ok(entries)
}

fn read_entry(directory: &Path, store: &Store, digest: &str) -> Result<Entry, PackError> {
    let path = directory.join("catalog").join(format!("{digest}.json"));
    match File::open(path) {
        Ok(file) => {
            let entry: Entry = serde_json::from_reader(file).map_err(io::Error::from)?;
            if entry.size.is_some() && entry.signing_key_id.is_some() {
                return Ok(entry);
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    // Packages already in a Store have verified transport indexes but may
    // predate the catalog or lack size/key metadata. Read their metadata once,
    // using the existing blob directly when it holds the entire archive.
    let index = store.index(digest)?;
    let file = match index.segments.as_slice() {
        [segment] if segment.sha256 == digest => store.open_blob(segment)?,
        _ => store.assemble_file(&index)?,
    };
    let entry = Entry::from_manifest(&read_actr_package_file_manifest(&file)?, index.archive_size);
    if let Err(error) = register(directory, digest, &entry) {
        tracing::warn!(%digest, %error, "Could not cache published package metadata");
    }
    Ok(entry)
}
