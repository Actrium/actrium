//! Receive a manifest and its declared files into a private, temporary directory.

use std::{
    collections::BTreeMap,
    path::{Component, Path},
};

use actr_pack::{
    ActorPackageManifest, DEFAULT_MAX_VERIFIED_ENTRY_BYTES, ValidatedActorIdentity,
    oci::CONTAINER_PROFILE, release::validate_signing_payloads,
};
use actr_protocol::ActrType;
use axum::{
    extract::{Multipart, multipart::Field},
    http::StatusCode,
};
use loran_packages::{PACKAGE_TRANSFER_IDLE_TIMEOUT, PACKAGE_TRANSFER_TIMEOUT};
use sha2::{Digest, Sha256};
use tokio::{io::AsyncWriteExt, task::spawn_blocking, time::timeout};

use super::{ApiError, bad_package, error, internal};

const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const MAX_PAYLOAD_BYTES: u64 = 512 * 1024 * 1024;
const MAX_UNPACKED_LAYER_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub(super) const MAX_REQUEST_BYTES: usize = MAX_PAYLOAD_BYTES as usize + 4 * MAX_MANIFEST_BYTES;

pub(super) struct Candidate {
    pub(super) manifest: ActorPackageManifest,
    pub(super) document: Vec<u8>,
}

fn timed_out() -> ApiError {
    error(StatusCode::REQUEST_TIMEOUT, "Package upload timed out.")
}

fn invalid(message: impl Into<String>) -> ApiError {
    error(StatusCode::BAD_REQUEST, message)
}

fn too_large() -> ApiError {
    error(
        StatusCode::PAYLOAD_TOO_LARGE,
        "Signing upload exceeds its byte limit.",
    )
}

async fn next_field(multipart: &mut Multipart) -> Result<Option<Field<'_>>, ApiError> {
    timeout(PACKAGE_TRANSFER_IDLE_TIMEOUT, multipart.next_field())
        .await
        .map_err(|_| timed_out())?
        .map_err(|cause| error(cause.status(), "Invalid or interrupted signing upload."))
}

async fn next_chunk(field: &mut Field<'_>) -> Result<Option<axum::body::Bytes>, ApiError> {
    timeout(PACKAGE_TRANSFER_IDLE_TIMEOUT, field.chunk())
        .await
        .map_err(|_| timed_out())?
        .map_err(|cause| error(cause.status(), "Invalid or interrupted signing upload."))
}

async fn read_text_part(mut field: Field<'_>) -> Result<Vec<u8>, ApiError> {
    let mut document = Vec::new();
    while let Some(bytes) = next_chunk(&mut field).await? {
        if document.len().saturating_add(bytes.len()) > MAX_MANIFEST_BYTES {
            return Err(too_large());
        }
        document.extend_from_slice(&bytes);
    }
    Ok(document)
}

pub(super) async fn read_upload(
    multipart: Multipart,
    staging_parent: &Path,
) -> Result<Candidate, ApiError> {
    let (candidate, staging) =
        timeout(PACKAGE_TRANSFER_TIMEOUT, receive(multipart, staging_parent))
            .await
            .map_err(|_| timed_out())??;
    spawn_blocking(move || {
        validate_signing_payloads(
            &candidate.manifest,
            staging.path(),
            MAX_UNPACKED_LAYER_BYTES,
        )?;
        Ok(candidate)
    })
    .await
    .map_err(internal)?
    .map_err(bad_package)
}

async fn receive(
    mut multipart: Multipart,
    staging_parent: &Path,
) -> Result<(Candidate, tempfile::TempDir), ApiError> {
    let manifest_field = next_field(&mut multipart)
        .await?
        .filter(|field| field.name() == Some("manifest.toml"))
        .ok_or_else(|| invalid("The first upload part must be manifest.toml."))?;
    let document = read_text_part(manifest_field).await?;
    let source =
        std::str::from_utf8(&document).map_err(|_| invalid("manifest.toml must use UTF-8."))?;
    let manifest = ActorPackageManifest::from_toml(source).map_err(bad_package)?;
    ValidatedActorIdentity::from_actor_type(ActrType {
        publisher: manifest.actor.publisher.clone(),
        name: manifest.actor.name.clone(),
        version: manifest.actor.version.clone(),
    })
    .map_err(|cause| invalid(cause.to_string()))?;
    let valid_key_id = manifest
        .signature
        .key_id
        .strip_prefix("actr-pub-")
        .is_some_and(|digest| {
            digest.len() == 16
                && digest
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        });
    if !valid_key_id {
        return Err(invalid(
            "manifest.toml must identify a Publisher package-signing key.",
        ));
    }

    let mut remaining = BTreeMap::new();
    let mut size = 0u64;
    let limit = if manifest.workload.profile == CONTAINER_PROFILE {
        MAX_PAYLOAD_BYTES
    } else {
        DEFAULT_MAX_VERIFIED_ENTRY_BYTES as u64
    };
    for entry in &manifest.files {
        if !Path::new(&entry.path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(invalid(format!("Invalid payload path: {}.", entry.path)));
        }
        size = size
            .checked_add(entry.size)
            .filter(|size| *size <= limit)
            .ok_or_else(too_large)?;
        remaining.insert(entry.path.as_str(), entry);
    }

    let staging = tempfile::Builder::new()
        .prefix(".publisher-upload-")
        .tempdir_in(staging_parent)
        .map_err(internal)?;
    while let Some(path_field) = next_field(&mut multipart).await? {
        if path_field.name() != Some("path") {
            return Err(invalid(
                "Each payload needs a path part followed by a file part.",
            ));
        }
        let path = read_text_part(path_field).await?;
        let name =
            std::str::from_utf8(&path).map_err(|_| invalid("Payload paths must use UTF-8."))?;
        let entry = remaining
            .remove(name)
            .ok_or_else(|| invalid(format!("Unexpected or duplicate payload: {name}.")))?;
        let mut field = next_field(&mut multipart)
            .await?
            .filter(|field| field.name() == Some("file"))
            .ok_or_else(|| invalid(format!("Missing file part for {name}.")))?;
        let target = staging.path().join(&entry.path);
        tokio::fs::create_dir_all(target.parent().expect("staging path has a parent"))
            .await
            .map_err(internal)?;
        let mut file = tokio::fs::File::create_new(target)
            .await
            .map_err(internal)?;
        let mut received = 0u64;
        let mut hash = Sha256::new();
        while let Some(bytes) = next_chunk(&mut field).await? {
            received += bytes.len() as u64;
            if received > entry.size {
                return Err(invalid(format!(
                    "Payload size does not match manifest.toml: {}.",
                    entry.path
                )));
            }
            hash.update(&bytes);
            file.write_all(&bytes).await.map_err(internal)?;
        }
        file.flush().await.map_err(internal)?;
        if received != entry.size
            || !hex::encode(hash.finalize()).eq_ignore_ascii_case(&entry.sha256)
        {
            return Err(invalid(format!(
                "Payload size or SHA-256 does not match manifest.toml: {}.",
                entry.path
            )));
        }
    }
    if let Some(path) = remaining.keys().next() {
        return Err(invalid(format!("Missing payload: {path}.")));
    }
    Ok((Candidate { manifest, document }, staging))
}

#[cfg(test)]
mod tests {
    use std::{fs, io};

    use axum::{body::Body, extract::FromRequest, http::Request};
    use futures::StreamExt;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn idle_upload_returns_408_and_removes_staging_directory() {
        let manifest = r#"
format = "actr-package/2"
[actor]
publisher = "publisher.example"
name = "echo-front"
version = "1.0.0"
[workload]
profile = "keel.guest/1"
entry = "guest.js"
[workload.keel]
runtime = "js"
guest-api = "keel.guest/1"
[host]
profile = "actr.host/1"
api = "^1.0.0"
[signature]
algorithm = "ed25519"
key-id = "actr-pub-0123456789abcdef"
[[files]]
path = "guest.js"
role = "workload"
media-type = "text/javascript"
size = 3
sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
"#;
        let prefix = format!(
            "--signing\r\nContent-Disposition: form-data; name=\"manifest.toml\"\r\n\r\n{manifest}\r\n\
             --signing\r\nContent-Disposition: form-data; name=\"path\"\r\n\r\nguest.js\r\n\
             --signing\r\nContent-Disposition: form-data; name=\"file\"\r\n\r\na"
        );
        let chunks =
            futures::stream::iter([Ok::<_, io::Error>(prefix)]).chain(futures::stream::pending());
        let request = Request::post("/")
            .header("content-type", "multipart/form-data; boundary=signing")
            .body(Body::from_stream(chunks))
            .unwrap();
        let multipart = Multipart::from_request(request, &()).await.unwrap();
        let parent = tempfile::tempdir().unwrap();
        let parent_path = parent.path().to_owned();
        let upload = tokio::spawn(async move { read_upload(multipart, &parent_path).await });
        for _ in 0..100 {
            if fs::read_dir(parent.path()).unwrap().next().is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(fs::read_dir(parent.path()).unwrap().next().is_some());
        assert!(!upload.is_finished());

        tokio::time::advance(PACKAGE_TRANSFER_IDLE_TIMEOUT).await;
        let Err((status, _)) = upload.await.unwrap() else {
            panic!("the idle transfer accepted an unfinished upload");
        };
        assert_eq!(status, StatusCode::REQUEST_TIMEOUT);
        assert!(fs::read_dir(parent.path()).unwrap().next().is_none());
    }
}
