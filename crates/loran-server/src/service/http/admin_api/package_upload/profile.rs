//! Release-bound profiles. Reads never sign, regenerate or fetch an untrusted URL.
use std::{fs::File, io, path::PathBuf};

use actr_pack::oci::delta::{Store, valid_digest};
use actr_protocol::app_profile::jcs;
use axum::http::StatusCode;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use loran_asp::package_profile::{document, verify};
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

use super::{
    ApiError, PackageCatalog, PackageUploads, catalog, error, internal, invalid_package,
    registry_key,
};
use crate::service::http::admin_api::packages::sign_release_bytes;

fn missing() -> ApiError {
    error(
        StatusCode::NOT_FOUND,
        "Published Package Profile not found.",
    )
}

impl PackageUploads {
    pub(super) async fn sign_profile(
        &self,
        catalog: &PackageCatalog,
        file: File,
        digest: &str,
    ) -> Result<(), ApiError> {
        let digest_owned = digest.to_owned();
        let (profile, publisher, key_id) = spawn_blocking(move || document(&file, &digest_owned))
            .await
            .map_err(internal)?
            .map_err(invalid_package)?;
        self.sign_profile_document(catalog, profile, publisher, key_id, digest)
            .await
    }

    pub(super) async fn sign_profile_document(
        &self,
        catalog: &PackageCatalog,
        mut profile: Value,
        publisher: String,
        key_id: String,
        digest: &str,
    ) -> Result<(), ApiError> {
        let path = self
            .directory
            .join("package-profiles")
            .join(format!("{digest}.json"));
        let signature =
            sign_release_bytes(catalog, &publisher, &key_id, jcs(&profile).as_bytes()).await?;
        profile["signature"] = json!({
            "algorithm":"ed25519", "key_id": key_id, "value": URL_SAFE_NO_PAD.encode(signature),
        });
        spawn_blocking(move || -> io::Result<()> {
            let parent = path.parent().expect("profile storage directory");
            std::fs::create_dir_all(parent)?;
            let temporary = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer(temporary.as_file(), &profile)?;
            temporary.as_file().sync_all()?;
            temporary.persist(path)?;
            Ok(())
        })
        .await
        .map_err(internal)?
        .map_err(internal)
    }

    pub(in crate::service::http::admin_api) async fn published_profile(
        directory: PathBuf,
        digest: String,
    ) -> Result<Value, ApiError> {
        if !valid_digest(&digest) {
            return Err(missing());
        }
        let (profile, entry, digest) = spawn_blocking(move || {
            // A staged profile can exist before publication or after a failed commit.
            // The transport index is the commit marker. Never assemble the archive on GET.
            let index = Store::new(directory.clone())
                .index(&digest)
                .map_err(|_| missing())?;
            let read = |folder: &str| {
                File::open(directory.join(folder).join(format!("{digest}.json")))
                    .map_err(|_| missing())
            };
            let entry: catalog::Entry =
                serde_json::from_reader(read("catalog")?).map_err(internal)?;
            if !entry.has_profile || entry.size != Some(index.archive_size) {
                return Err(missing());
            }
            let profile: Value =
                serde_json::from_reader(read("package-profiles")?).map_err(internal)?;
            Ok::<_, ApiError>((profile, entry, digest))
        })
        .await
        .map_err(internal)??;
        let (publisher, _) = entry.actr_type.split_once('/').ok_or_else(missing)?;
        let key_id = entry.signing_key_id.as_deref().ok_or_else(missing)?;
        let key = registry_key(publisher, key_id)
            .await
            .map_err(|_| missing())?;
        verify(
            &profile,
            &digest,
            &entry.actr_type,
            &entry.runtime,
            key_id,
            &key,
        )
        .map_err(|_| missing())?;
        Ok(profile)
    }

    pub(in crate::service::http::admin_api) async fn local_profile(
        &self,
        digest: String,
    ) -> Result<Value, ApiError> {
        Self::published_profile(self.directory.clone(), digest).await
    }
}
