//! Release-bound profiles. Reads never sign, regenerate or fetch an untrusted URL.
use std::{fs::File, io, path::PathBuf};

use actr_pack::{
    deployment::{profile_fields, read_verified},
    oci::delta::{Store, valid_digest},
};
use actr_protocol::app_profile::jcs;
use axum::http::StatusCode;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::Signature;
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

use super::{
    ApiError, PackageCatalog, PackageUploads, catalog, error, internal, invalid_package,
    registry_key,
};
use crate::service::http::admin_api::packages::sign_release_bytes;

// The zero byte makes this message disjoint from a valid UTF-8 TOML manifest.
fn profile_message(document: &Value) -> Vec<u8> {
    let mut message = b"actr.package.profile/v2\0".to_vec();
    message.extend_from_slice(jcs(document).as_bytes());
    message
}

fn document(file: &File, digest: &str) -> Result<(Value, String, String), ApiError> {
    let (manifest, privacy, manifest_sha256) = read_verified(file).map_err(invalid_package)?;
    let fields = profile_fields(&manifest, privacy.as_ref().map(|contract| &contract.egress));
    let payload = json!({
        "kind": "actr.package.profile",
        "schema_version": 2,
        "package": {
            "actr_type": manifest.actr_type(), "sha256": digest,
            "workload_profile": manifest.workload.profile
        },
        "manifest_sha256": manifest_sha256,
        "fields": fields,
    });
    Ok((payload, manifest.actr.publisher, manifest.signature.key_id))
}

fn missing() -> ApiError {
    error(
        StatusCode::NOT_FOUND,
        "Published Package Profile not found.",
    )
}

async fn verified(
    mut profile: Value,
    publisher: &str,
    key_id: &str,
    expected: Option<&Value>,
) -> Result<Value, ApiError> {
    let signature = profile
        .as_object_mut()
        .and_then(|obj| obj.remove("signature"))
        .ok_or_else(missing)?;
    if expected.is_some_and(|payload| payload != &profile)
        || profile["kind"] != "actr.package.profile"
        || profile["schema_version"] != 2
        || signature["algorithm"] != "ed25519"
        || signature["key_id"] != key_id
    {
        return Err(missing());
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(signature["value"].as_str().ok_or_else(missing)?)
        .map_err(|_| missing())?;
    let sig = Signature::from_slice(&bytes).map_err(|_| missing())?;
    let key = registry_key(publisher, key_id)
        .await
        .map_err(|_| missing())?;
    key.verify_strict(&profile_message(&profile), &sig)
        .map_err(|_| missing())?;
    profile["signature"] = signature;
    Ok(profile)
}

impl PackageUploads {
    pub(super) async fn sign_profile(
        &self,
        catalog: &PackageCatalog,
        file: File,
        digest: &str,
    ) -> Result<(), ApiError> {
        let path = self
            .directory
            .join("package-profiles")
            .join(format!("{digest}.json"));
        let digest = digest.to_owned();
        let (mut profile, publisher, key_id) = spawn_blocking(move || document(&file, &digest))
            .await
            .map_err(internal)??;
        let signature =
            sign_release_bytes(catalog, &publisher, &key_id, &profile_message(&profile)).await?;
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
        let (profile, entry) = spawn_blocking(move || {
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
            let package = &profile["package"];
            if package["sha256"] != digest
                || package["actr_type"] != entry.actr_type
                || package["workload_profile"] != entry.runtime
            {
                return Err(missing());
            }
            Ok((profile, entry))
        })
        .await
        .map_err(internal)??;
        let (publisher, _) = entry.actr_type.split_once('/').ok_or_else(missing)?;
        verified(
            profile,
            publisher,
            entry.signing_key_id.as_deref().ok_or_else(missing)?,
            None,
        )
        .await
    }

    pub(in crate::service::http::admin_api) async fn package_profile(
        &self,
        asp: &loran_asp::server::Server,
        digest: String,
        publisher_id: Option<uuid::Uuid>,
    ) -> Result<Value, ApiError> {
        let Some(id) = publisher_id else {
            return Self::published_profile(self.directory.clone(), digest).await;
        };
        // Only the registered external publisher may supply its own signed projection.
        // Check it against ASP's verified archive before forwarding it to the Admin UI.
        let (archive, bytes) =
            asp.external_service_profile(&digest, id)
                .await
                .map_err(|cause| {
                    let (status, message) = cause.into_parts();
                    error(status, message)
                })?;
        let (expected, publisher, key_id) = spawn_blocking(move || {
            let file = File::open(archive).map_err(internal)?;
            document(&file, &digest)
        })
        .await
        .map_err(internal)??;
        let profile = serde_json::from_slice(&bytes).map_err(|_| missing())?;
        verified(profile, &publisher, &key_id, Some(&expected)).await
    }
}
