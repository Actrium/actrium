//! Authenticated Publisher signing requests and downloads of existing releases.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
};

use actr_pack::{PackError, compute_key_id, oci::delta::valid_digest};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Multipart, Path as RoutePath, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use ed25519_dalek::{Signature, VerifyingKey};
use issuer::signer_client_wrapper::{SignerClientWrapper, create_signer_client};
use loran_publisher_registry::{
    PublisherRegistryManager, manager::PackageSigningKey, model::PublisherStatus,
};
use platform::{config::LoranConfig, storage::db::get_database};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio_util::io::ReaderStream;

use super::{
    AdminApiState,
    package_upload::{PackageUploads, PublishedPackage},
};

mod archive;
mod review;
mod template;
mod upload;

const RELEASES_PATH: &str = "/actr/packages/releases";

pub(in crate::service::http) struct PackageCatalog {
    pub(super) staging_parent: PathBuf,
    origin: String,
    release_signers: BTreeMap<String, u32>,
    signer: Option<SignerClientWrapper>,
}

impl PackageCatalog {
    pub(in crate::service::http) async fn configured(
        config: &LoranConfig,
    ) -> anyhow::Result<Option<Self>> {
        if config.bind.http.is_none() {
            return Ok(None);
        }
        let (origin, _) = crate::service::http::authority::advertised(config)?;
        let release_signers = config
            .services
            .packages
            .as_ref()
            .map(|packages| packages.release_signers.clone())
            .unwrap_or_default();
        let signer_config = config
            .services
            .issuer
            .as_ref()
            .and_then(|issuer| issuer.get_signer_client_config(config));
        let signer = match signer_config {
            Some(signer_config) if !release_signers.is_empty() => {
                Some(create_signer_client(&signer_config, &config.loran_shared_key).await?)
            }
            _ => None,
        };
        Ok(Some(Self {
            staging_parent: config.sqlite_path.clone(),
            origin,
            release_signers,
            signer,
        }))
    }

    fn view(&self, release: Release, uploads: Option<&PackageUploads>) -> ReleaseView {
        let signing_available = release.has_signature
            || (self.signer.is_some() && self.release_signers.contains_key(&release.publisher));
        let package_href = release.package_sha256.as_ref().map(|_| {
            format!(
                "/admin/api/publisher-signing-requests/{}/package.actr",
                release.id
            )
        });
        let published_href = release.package_sha256.as_deref().map(|digest| {
            uploads
                .map(|store| store.artifact_href(digest))
                .unwrap_or_else(|| format!("{}{RELEASES_PATH}/{digest}", self.origin))
        });
        ReleaseView {
            release,
            signing_available,
            package_href,
            published_href,
        }
    }

    fn archive_directory(&self) -> PathBuf {
        self.staging_parent.join("publisher-downloads")
    }
}

#[derive(Serialize, sqlx::FromRow)]
struct Release {
    id: i64,
    actr_type: String,
    publisher: String,
    runtime: String,
    manifest_sha256: String,
    signing_key_id: String,
    status: String,
    package_sha256: Option<String>,
    #[serde(skip)]
    has_signature: bool,
}

#[derive(Serialize)]
struct ReleaseView {
    #[serde(flatten)]
    release: Release,
    signing_available: bool,
    package_href: Option<String>,
    published_href: Option<String>,
}

#[derive(sqlx::FromRow)]
struct SigningRequest {
    actr_type: String,
    changes: String,
    approved_sha256: Option<String>,
    publisher: String,
    manifest: Vec<u8>,
    manifest_sha256: String,
    signing_key_id: String,
    approved: bool,
    signature: Option<Vec<u8>>,
    staged_sha256: Option<String>,
}

const RELEASE_PROJECTION: &str = "SELECT r.id, actr_type, publisher, runtime, manifest_sha256,
    signing_key_id, package_sha256, signature IS NOT NULL AS has_signature, CASE
        WHEN signature IS NOT NULL AND staged_sha256 IS NULL THEN 'signed'
        WHEN approved AND (signature IS NOT NULL OR v.approved_sha256 IS NOT NULL) THEN 'approved'
        ELSE 'pending_review'
    END AS status
    FROM publisher_signing_request r
    LEFT JOIN publisher_signing_artifact a ON a.request_id = r.id
    LEFT JOIN publisher_signing_review v ON v.request_id = r.id";

pub(super) type ApiError = (StatusCode, Json<serde_json::Value>);

fn error(status: StatusCode, message: impl Into<String>) -> ApiError {
    (status, Json(json!({ "error": message.into() })))
}

fn internal(cause: impl std::fmt::Display) -> ApiError {
    tracing::error!(%cause, "Publisher signing operation failed");
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "Publisher signing service is unavailable.",
    )
}

fn bad_package(cause: PackError) -> ApiError {
    if matches!(cause, PackError::IoError(_)) {
        return internal(cause);
    }
    error(StatusCode::BAD_REQUEST, cause.to_string())
}

fn missing() -> ApiError {
    error(StatusCode::NOT_FOUND, "Publisher release not found.")
}

fn catalog(state: &AdminApiState) -> Result<&PackageCatalog, ApiError> {
    state.package_catalog.as_deref().ok_or_else(|| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Publisher signing is unavailable.",
        )
    })
}

fn package_store(state: &AdminApiState) -> Result<&Arc<PackageUploads>, ApiError> {
    state.package_uploads.as_ref().ok_or_else(|| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Configure a package store before publishing.",
        )
    })
}

async fn find(id: i64) -> Result<Release, ApiError> {
    let mut query = sqlx::QueryBuilder::new(RELEASE_PROJECTION);
    query.push(" WHERE r.id = ").push_bind(id);
    query
        .build_query_as()
        .fetch_optional(get_database().get_pool())
        .await
        .map_err(internal)?
        .ok_or_else(missing)
}

async fn list(State(state): State<Arc<AdminApiState>>) -> Result<Json<Vec<ReleaseView>>, ApiError> {
    let catalog = catalog(&state)?;
    let mut query = sqlx::QueryBuilder::new(RELEASE_PROJECTION);
    let releases = query
        .push(" ORDER BY r.id DESC")
        .build_query_as()
        .fetch_all(get_database().get_pool())
        .await
        .map_err(internal)?;
    Ok(Json(
        releases
            .into_iter()
            .map(|release| catalog.view(release, state.package_uploads.as_deref()))
            .collect(),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    publisher: Option<String>,
}

#[derive(Serialize)]
struct ReleaseSigner {
    publisher: String,
    signing_key_id: String,
}

impl PackageCatalog {
    // The Admin API grants the authenticated administrator access to this AFP's
    // configured release signers only. Registry trust alone never grants signing.
    async fn release_signer(&self, publisher: &str) -> Result<ReleaseSigner, ApiError> {
        let key_id = self.release_signers.get(publisher).ok_or_else(|| {
            error(
                StatusCode::FORBIDDEN,
                "This AFP cannot sign for the selected Publisher.",
            )
        })?;
        let signer = self.signer.as_ref().ok_or_else(|| {
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Publisher signing is unavailable.",
            )
        })?;
        let (signing_key_id, _) = trusted_signing_key(publisher, *key_id, signer).await?;
        Ok(ReleaseSigner {
            publisher: publisher.to_owned(),
            signing_key_id,
        })
    }

    async fn eligible_signers(&self) -> Result<Vec<ReleaseSigner>, ApiError> {
        let mut signers = Vec::new();
        for publisher in self.release_signers.keys() {
            match self.release_signer(publisher).await {
                Ok(signer) => signers.push(signer),
                Err((StatusCode::CONFLICT, _)) => continue,
                Err(cause) => return Err(cause),
            }
        }
        Ok(signers)
    }

    async fn select_signer(&self, selected: Option<&str>) -> Result<ReleaseSigner, ApiError> {
        if let Some(name) = selected {
            return self.release_signer(name).await;
        }
        let mut eligible = self.eligible_signers().await?;
        match eligible.len() {
            0 => Err(error(
                StatusCode::CONFLICT,
                "No active Publisher release signer is available.",
            )),
            1 => Ok(eligible.remove(0)),
            _ => Err(upload::invalid("Select a Publisher for this release.")),
        }
    }
}

async fn signers(
    State(state): State<Arc<AdminApiState>>,
) -> Result<Json<Vec<ReleaseSigner>>, ApiError> {
    Ok(Json(catalog(&state)?.eligible_signers().await?))
}

async fn submit(
    State(state): State<Arc<AdminApiState>>,
    Query(selection): Query<Selection>,
    multipart: Multipart,
) -> Result<Json<ReleaseView>, ApiError> {
    let catalog = catalog(&state)?;
    let (input, payloads) = upload::read_upload(multipart, &catalog.staging_parent).await?;
    let signer = catalog
        .select_signer(selection.publisher.as_deref().or(input.publisher()?))
        .await?;
    let (candidate, changes, payloads) = tokio::task::spawn_blocking(move || {
        let (candidate, changes) = input.resolve(&signer, payloads.path())?;
        Ok::<_, ApiError>((candidate, changes, payloads))
    })
    .await
    .map_err(internal)??;
    let digest = hex::encode(Sha256::digest(&candidate.document));
    let (candidate, snapshot) =
        archive::stage(catalog.archive_directory(), candidate, payloads).await?;
    let manifest = candidate.manifest;
    let mut tx = get_database().get_pool().begin().await.map_err(internal)?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO publisher_signing_request
         (actr_type, publisher, runtime, manifest_sha256, manifest, signing_key_id)
         VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(manifest_sha256) DO UPDATE SET manifest_sha256 = excluded.manifest_sha256
         RETURNING id",
    )
    .bind(manifest.actr_type())
    .bind(manifest.actr.publisher)
    .bind(manifest.workload.profile)
    .bind(digest)
    .bind(candidate.document)
    .bind(manifest.signature.key_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(internal)?;
    sqlx::query(
        "INSERT INTO publisher_signing_artifact (request_id, staged_sha256) VALUES (?, ?)
         ON CONFLICT(request_id) DO UPDATE SET staged_sha256 = excluded.staged_sha256
         WHERE publisher_signing_artifact.package_sha256 IS NULL",
    )
    .bind(id)
    .bind(&snapshot)
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    sqlx::query(
        "INSERT INTO publisher_signing_review (request_id, changes) VALUES (?, ?)
         ON CONFLICT(request_id) DO NOTHING",
    )
    .bind(id)
    .bind(serde_json::to_string(&changes).map_err(internal)?)
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    tx.commit().await.map_err(internal)?;

    let release = find(id).await?;
    let release = if release.package_sha256.is_some() {
        remove_staged(&catalog.archive_directory(), &snapshot).await;
        release
    } else if release.has_signature {
        complete_package(catalog, &state, id).await?
    } else {
        release
    };
    Ok(Json(
        catalog.view(release, state.package_uploads.as_deref()),
    ))
}

async fn check_manifest(document: Bytes) -> Result<Json<Vec<String>>, ApiError> {
    let input = upload::inventory(document.to_vec())?;
    Ok(Json(
        input.files.into_iter().map(|file| file.path).collect(),
    ))
}

async fn trusted_signing_key(
    publisher: &str,
    key_id: u32,
    signer: &SignerClientWrapper,
) -> Result<(String, VerifyingKey), ApiError> {
    let public = signer
        .active_signing_key(key_id)
        .await
        .map_err(|cause| match cause {
            signer::SignerError::KeyNotFound(_) | signer::SignerError::KeyRetired(_) => error(
                StatusCode::CONFLICT,
                "The release signer is missing or retired.",
            ),
            other => internal(other),
        })?;
    let id = compute_key_id(&public);
    let manager = PublisherRegistryManager::new(get_database().get_pool().clone());
    let trusted = match manager.package_signing_key(publisher, &id).await {
        Ok(PackageSigningKey::Trusted(info)) => info,
        _ => {
            return Err(error(
                StatusCode::CONFLICT,
                "The configured signing key must be registered for this Publisher.",
            ));
        }
    };
    let record = manager.get_status(trusted.id).await.map_err(internal)?;
    if record.status != PublisherStatus::Active
        || (record.key_id != id && record.next_key_id.as_deref() != Some(&id))
        || trusted.certificate.expires_at <= chrono::Utc::now().timestamp()
        || trusted.public_key != BASE64.encode(public)
    {
        return Err(error(
            StatusCode::CONFLICT,
            "The Publisher needs an active package-signing key.",
        ));
    }
    Ok((id, VerifyingKey::from_bytes(&public).map_err(internal)?))
}

async fn sign(
    State(state): State<Arc<AdminApiState>>,
    RoutePath(id): RoutePath<i64>,
) -> Result<Json<ReleaseView>, ApiError> {
    let catalog = catalog(&state)?;
    let release = match complete_package(catalog, &state, id).await {
        Ok(release) => release,
        Err(cause) => {
            // A restored file or reactivated key must not silently resurrect
            // the approval. Do not discard a reserved signature on a retry.
            if matches!(cause.0, StatusCode::CONFLICT | StatusCode::FORBIDDEN) {
                sqlx::query(
                    "UPDATE publisher_signing_request SET approved = 0
                             WHERE id = ? AND approved = 1 AND signature IS NULL",
                )
                .bind(id)
                .execute(get_database().get_pool())
                .await
                .map_err(internal)?;
            }
            return Err(cause);
        }
    };
    Ok(Json(
        catalog.view(release, state.package_uploads.as_deref()),
    ))
}

async fn ready_or_reupload(id: i64) -> Result<Release, ApiError> {
    let release = find(id).await?;
    if release.package_sha256.is_some() {
        return Ok(release);
    }
    Err(error(
        StatusCode::CONFLICT,
        "Upload the matching signing files to prepare this package.",
    ))
}

async fn remove_staged(directory: &Path, sha256: &str) {
    if let Err(cause) = tokio::fs::remove_file(archive::staged_path(directory, sha256)).await
        && cause.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%cause, "Could not remove the packaged signing snapshot");
    }
}

async fn complete_package(
    catalog: &PackageCatalog,
    state: &AdminApiState,
    id: i64,
) -> Result<Release, ApiError> {
    let release = find(id).await?;
    if release.package_sha256.is_some() {
        return Ok(release);
    }
    let store = package_store(state)?;
    let pool = get_database().get_pool();
    let request = review::load(id).await?;
    if !request.approved {
        return Err(error(
            StatusCode::CONFLICT,
            "Approve the release before signing it.",
        ));
    }
    let Some(staged_sha256) = request.staged_sha256.as_deref() else {
        return ready_or_reupload(id).await;
    };
    request.check_approval()?;
    if request.signature.is_none() && review::conflict(state, &request.actr_type, id).await? {
        return Err(review::version_conflict());
    }
    request.check_signer(catalog).await?;
    let directory = catalog.archive_directory();
    let Some(package) = archive::prepare(
        directory.clone(),
        staged_sha256.to_owned(),
        request.manifest_sha256.clone(),
    )
    .await?
    else {
        return ready_or_reupload(id).await;
    };
    let signature = match &request.signature {
        Some(bytes) => <[u8; 64]>::try_from(bytes.as_slice()).map_err(internal)?,
        None => sign_manifest(catalog, &request).await?,
    };
    let (file, index) = archive::finish(directory.clone(), package, signature).await?;

    // Reserve the signed version before publishing it. Keep the snapshot
    // until publication succeeds so a retry can reuse the same signature.
    let result = sqlx::query(
        "UPDATE publisher_signing_request SET signature = COALESCE(signature, ?)
         WHERE id = ? AND approved = 1 AND (signature IS NULL OR signature = ?)
         AND manifest_sha256 = ? AND signing_key_id = ? AND publisher = ?
         AND EXISTS (SELECT 1 FROM publisher_signing_artifact
                     WHERE request_id = ? AND staged_sha256 = ?)",
    )
    .bind(signature.as_slice())
    .bind(id)
    .bind(signature.as_slice())
    .bind(&request.manifest_sha256)
    .bind(&request.signing_key_id)
    .bind(&request.publisher)
    .bind(id)
    .bind(staged_sha256)
    .execute(pool)
    .await;
    let updated = match result {
        Ok(updated) => updated,
        Err(cause) => {
            if cause
                .as_database_error()
                .is_some_and(|err| err.is_unique_violation())
            {
                return Err(error(
                    StatusCode::CONFLICT,
                    "A manifest for this package version is already signed.",
                ));
            }
            return Err(internal(cause));
        }
    };
    if updated.rows_affected() == 0 {
        return ready_or_reupload(id).await;
    }
    let package_digest = index.archive_sha256.clone();
    let package_size = index.archive_size;
    store.publish_signed(catalog, file, index).await?;

    let stored = sqlx::query(
        "UPDATE publisher_signing_artifact
         SET staged_sha256 = NULL, package_sha256 = ?, package_size = ?
         WHERE request_id = ? AND staged_sha256 = ? AND package_sha256 IS NULL",
    )
    .bind(package_digest)
    .bind(package_size as i64)
    .bind(id)
    .bind(staged_sha256)
    .execute(pool)
    .await
    .map_err(internal)?;
    if stored.rows_affected() == 0 {
        return ready_or_reupload(id).await;
    }
    remove_staged(&directory, staged_sha256).await;
    find(id).await
}

async fn sign_manifest(
    catalog: &PackageCatalog,
    request: &SigningRequest,
) -> Result<[u8; 64], ApiError> {
    sign_release_bytes(
        catalog,
        &request.publisher,
        &request.signing_key_id,
        &request.manifest,
    )
    .await
}

impl PackageCatalog {
    pub(super) fn signs(&self, publisher: &str) -> bool {
        self.release_signers.contains_key(publisher)
    }
}

/// Only sign a verified TOML manifest or a server-constructed v1 JSON package profile.
/// Recheck the exact key on both sides of the RPC, including across a rotation.
pub(super) async fn sign_release_bytes(
    catalog: &PackageCatalog,
    publisher: &str,
    expected_key_id: &str,
    message: &[u8],
) -> Result<[u8; 64], ApiError> {
    let (Some(signer), Some(&key_id)) = (&catalog.signer, catalog.release_signers.get(publisher))
    else {
        return Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Configure a package-signing key for this Publisher.",
        ));
    };
    let (key_name, key) = trusted_signing_key(publisher, key_id, signer).await?;
    if key_name != expected_key_id {
        return Err(error(
            StatusCode::CONFLICT,
            "manifest.toml must identify the configured Publisher signing key.",
        ));
    }
    let signature = signer.sign(key_id, message).await.map_err(internal)?;
    let signature = Signature::from_slice(&signature).map_err(internal)?;
    key.verify_strict(message, &signature).map_err(internal)?;
    if trusted_signing_key(publisher, key_id, signer).await?.0 != key_name {
        return Err(error(
            StatusCode::CONFLICT,
            "The Publisher key changed while signing. Try again.",
        ));
    }

    Ok(signature.to_bytes())
}

fn attachment(filename: &str, content_type: &'static str, body: Body) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        ],
        body,
    )
        .into_response()
}

async fn download_manifest(RoutePath(id): RoutePath<i64>) -> Result<Response, ApiError> {
    let bytes: Vec<u8> =
        sqlx::query_scalar("SELECT manifest FROM publisher_signing_request WHERE id = ?")
            .bind(id)
            .fetch_optional(get_database().get_pool())
            .await
            .map_err(internal)?
            .ok_or_else(missing)?;
    Ok(attachment(
        "manifest.toml",
        "application/toml",
        Body::from(bytes),
    ))
}

async fn download_signature(RoutePath(id): RoutePath<i64>) -> Result<Response, ApiError> {
    let bytes: Vec<u8> = sqlx::query_scalar(
        "SELECT signature FROM publisher_signing_request r
         LEFT JOIN publisher_signing_artifact a ON a.request_id = r.id
         WHERE r.id = ? AND signature IS NOT NULL AND staged_sha256 IS NULL",
    )
    .bind(id)
    .fetch_optional(get_database().get_pool())
    .await
    .map_err(internal)?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "Publisher signature is unavailable."))?;
    Ok(attachment(
        "manifest.sig",
        "application/octet-stream",
        Body::from(bytes),
    ))
}

fn package_filename(actr_type: &str) -> String {
    if let Some((program, version)) = actr_type.rsplit_once('@')
        && let Some((_, name)) = program.rsplit_once('/')
        && [name, version].iter().all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-._+".contains(&byte))
        })
    {
        return format!("{name}-{version}.actr");
    }
    "package.actr".to_owned()
}

async fn download_package(
    State(state): State<Arc<AdminApiState>>,
    RoutePath(id): RoutePath<i64>,
) -> Result<Response, ApiError> {
    let catalog = catalog(&state)?;
    let (actr_type, digest, size): (String, String, i64) = sqlx::query_as(
        "SELECT r.actr_type, a.package_sha256, a.package_size
         FROM publisher_signing_request r
         JOIN publisher_signing_artifact a ON a.request_id = r.id
         WHERE r.id = ? AND r.signature IS NOT NULL AND a.package_sha256 IS NOT NULL",
    )
    .bind(id)
    .fetch_optional(get_database().get_pool())
    .await
    .map_err(internal)?
    .ok_or_else(|| {
        error(
            StatusCode::NOT_FOUND,
            "Signed package download is unavailable.",
        )
    })?;
    if !valid_digest(&digest) {
        return Err(internal("Invalid stored package digest."));
    }
    let published = match &state.package_uploads {
        Some(store) => store.open_archive(digest.clone(), size as u64).await?,
        None => None,
    };
    let file = match published {
        Some(file) => tokio::fs::File::from_std(file),
        None => {
            let file =
                tokio::fs::File::open(archive::package_path(&catalog.archive_directory(), &digest))
                    .await
                    .map_err(internal)?;
            if file.metadata().await.map_err(internal)?.len() != size as u64 {
                return Err(internal("Stored package size has changed."));
            }
            file
        }
    };
    let mut response = attachment(
        &package_filename(&actr_type),
        "application/octet-stream",
        Body::from_stream(ReaderStream::new(file)),
    );
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        header::HeaderValue::from_str(&size.to_string()).map_err(internal)?,
    );
    Ok(response)
}

pub(super) async fn list_local_published(
    state: &AdminApiState,
) -> Result<Vec<PublishedPackage>, ApiError> {
    let catalog = catalog(state)?;
    let legacy = sqlx::query_as::<_, (String, String, String)>(
        "SELECT actr_type, runtime, published_sha256 FROM publisher_release
         WHERE status = 'published' AND published_sha256 IS NOT NULL ORDER BY actr_type",
    )
    .fetch_all(get_database().get_pool())
    .await
    .map_err(internal)?;
    let mut packages = BTreeMap::new();
    for (actr_type, runtime, sha256) in legacy {
        let href = format!("{}{RELEASES_PATH}/{sha256}", catalog.origin);
        packages.insert(
            sha256.clone(),
            PublishedPackage {
                actr_type,
                runtime,
                signing_key_id: None,
                profile_href: None,
                sha256,
                href,
                source_id: Some("local".to_owned()),
                source_name: Some("Local".to_owned()),
            },
        );
    }
    if let Some(store) = &state.package_uploads {
        for item in store.list_published().await? {
            packages.insert(item.sha256.clone(), item);
        }
    }
    let mut packages: Vec<_> = packages.into_values().collect();
    packages.sort_by(|a, b| a.actr_type.cmp(&b.actr_type));
    Ok(packages)
}

pub(super) async fn list_published(
    State(state): State<Arc<AdminApiState>>,
) -> Result<Json<Vec<PublishedPackage>>, ApiError> {
    let mut packages = BTreeMap::new();
    if state.package_catalog.is_some() {
        for item in list_local_published(&state).await? {
            packages.insert(item.sha256.clone(), item);
        }
    }
    for item in super::actr_publishers::list_remote_published().await {
        packages.entry(item.sha256.clone()).or_insert(item);
    }
    let mut packages: Vec<_> = packages.into_values().collect();
    packages.sort_by(|a, b| a.actr_type.cmp(&b.actr_type));
    Ok(Json(packages))
}

pub(super) async fn download_published(
    State(directory): State<PathBuf>,
    RoutePath(digest): RoutePath<String>,
) -> Result<Response, ApiError> {
    if !valid_digest(&digest) {
        return Err(missing());
    }
    let size: i64 = sqlx::query_scalar(
        "SELECT published_size FROM publisher_release WHERE published_sha256 = ? AND status = 'published'",
    )
    .bind(&digest)
    .fetch_optional(get_database().get_pool())
    .await
    .map_err(internal)?
    .ok_or_else(missing)?;
    let file = tokio::fs::File::open(directory.join(format!("published-{digest}.actr")))
        .await
        .map_err(internal)?;
    let mut response = attachment(
        "package.actr",
        "application/octet-stream",
        Body::from_stream(ReaderStream::new(file)),
    );
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        header::HeaderValue::from_str(&size.to_string()).map_err(internal)?,
    );
    Ok(response)
}

#[derive(Clone)]
struct PublicDistribution {
    managed_dir: PathBuf,
    store_dir: Option<PathBuf>,
    inventory_permits: Arc<tokio::sync::Semaphore>,
    download_permits: Arc<tokio::sync::Semaphore>,
    legacy_key_cache: Arc<std::sync::Mutex<HashMap<String, String>>>,
}

struct PermitStream<S> {
    inner: S,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl<S: futures::Stream + Unpin> futures::Stream for PermitStream<S> {
    type Item = S::Item;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::pin::Pin::new(&mut self.inner).poll_next(cx)
    }
}

#[derive(Serialize)]
pub(super) struct PublicRelease {
    #[serde(rename = "type")]
    pub(super) actor_type: String,
    pub(super) sha256: String,
    pub(super) profile: String,
    pub(super) size: u64,
    pub(super) signing_key_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) profile_href: Option<String>,
}

async fn public_inventory(
    State(state): State<PublicDistribution>,
) -> Result<Json<Vec<PublicRelease>>, ApiError> {
    let _permit = state
        .inventory_permits
        .clone()
        .try_acquire_owned()
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "Package inventory is busy. Try again." })),
            )
        })?;
    let mut releases = BTreeMap::new();
    if let Some(store_dir) = &state.store_dir {
        for release in PackageUploads::list_public_releases(store_dir.clone()).await? {
            releases.insert(release.sha256.clone(), release);
        }
    }
    let legacy = sqlx::query_as::<_, (String, String, String, i64)>(
        "SELECT actr_type, runtime, published_sha256, published_size FROM publisher_release
         WHERE status = 'published' AND published_sha256 IS NOT NULL AND published_size > 0
         ORDER BY actr_type",
    )
    .fetch_all(get_database().get_pool())
    .await
    .map_err(internal)?;
    for (actor_type, profile, sha256, size) in legacy {
        if releases.contains_key(&sha256) {
            continue;
        }
        let Ok(size) = u64::try_from(size) else {
            continue;
        };
        if let Some(signing_key_id) = state
            .legacy_key_cache
            .lock()
            .ok()
            .and_then(|cache| cache.get(&sha256).cloned())
        {
            releases.insert(
                sha256.clone(),
                PublicRelease {
                    actor_type,
                    sha256,
                    profile,
                    size,
                    signing_key_id,
                    profile_href: None,
                },
            );
            continue;
        }
        let path = state.managed_dir.join(format!("published-{sha256}.actr"));
        let manifest = tokio::task::spawn_blocking(move || {
            let file = std::fs::File::open(path)?;
            actr_pack::read_actr_package_file_manifest(&file).map_err(std::io::Error::other)
        })
        .await
        .map_err(internal)?;
        let manifest = match manifest {
            Ok(manifest) => manifest,
            Err(error) => {
                tracing::warn!(%sha256, %error, "Skipping unreadable legacy published package");
                continue;
            }
        };
        if manifest.actr_type() == actor_type && manifest.workload.profile == profile {
            if let Ok(mut cache) = state.legacy_key_cache.lock() {
                if cache.len() >= 2048 {
                    cache.clear();
                }
                cache.insert(sha256.clone(), manifest.signature.key_id.clone());
            }
            releases.insert(
                sha256.clone(),
                PublicRelease {
                    actor_type,
                    sha256,
                    profile,
                    size,
                    signing_key_id: manifest.signature.key_id,
                    profile_href: None,
                },
            );
        }
    }
    let mut releases: Vec<_> = releases.into_values().collect();
    releases.sort_by(|a, b| {
        a.actor_type
            .cmp(&b.actor_type)
            .then(a.sha256.cmp(&b.sha256))
    });
    Ok(Json(releases))
}

async fn public_profile(
    State(state): State<PublicDistribution>,
    RoutePath(digest): RoutePath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let directory = state.store_dir.ok_or_else(missing)?;
    let _permit = state.inventory_permits.try_acquire_owned().map_err(|_| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Package profiles are busy.",
        )
    })?;
    PackageUploads::published_profile(directory, digest)
        .await
        .map(Json)
}

async fn public_download(
    State(state): State<PublicDistribution>,
    RoutePath(digest): RoutePath<String>,
) -> Result<Response, ApiError> {
    if !valid_digest(&digest) {
        return Err(missing());
    }
    let permit = state
        .download_permits
        .clone()
        .try_acquire_owned()
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "Package downloads are busy. Try again." })),
            )
        })?;
    if let Some(store_dir) = &state.store_dir {
        if let Some((file, size)) =
            PackageUploads::open_public_archive(store_dir.clone(), digest.clone()).await?
        {
            return Ok((
                [
                    (header::CONTENT_TYPE, "application/octet-stream"),
                    (header::CONTENT_LENGTH, &size.to_string()),
                ],
                Body::from_stream(PermitStream {
                    inner: ReaderStream::new(tokio::fs::File::from_std(file)),
                    _permit: permit,
                }),
            )
                .into_response());
        }
    }
    let size: i64 = sqlx::query_scalar(
        "SELECT published_size FROM publisher_release WHERE published_sha256 = ? AND status = 'published'",
    )
    .bind(&digest)
    .fetch_optional(get_database().get_pool())
    .await
    .map_err(internal)?
    .ok_or_else(missing)?;
    let file = tokio::fs::File::open(state.managed_dir.join(format!("published-{digest}.actr")))
        .await
        .map_err(internal)?;
    let mut response = attachment(
        "package.actr",
        "application/octet-stream",
        Body::from_stream(PermitStream {
            inner: ReaderStream::new(file),
            _permit: permit,
        }),
    );
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        header::HeaderValue::from_str(&size.to_string()).map_err(internal)?,
    );
    Ok(response)
}

pub(in crate::service::http) fn distribution_router(config: &LoranConfig) -> Router {
    let managed_dir = config.sqlite_path.join(Path::new("managed-packages"));
    let public = PublicDistribution {
        managed_dir: managed_dir.clone(),
        store_dir: PackageUploads::store_directory(config).ok().flatten(),
        inventory_permits: Arc::new(tokio::sync::Semaphore::new(16)),
        download_permits: Arc::new(tokio::sync::Semaphore::new(16)),
        legacy_key_cache: Arc::new(std::sync::Mutex::new(HashMap::new())),
    };
    Router::new()
        .route("/actr/packages/releases/{digest}", get(download_published))
        .with_state(managed_dir)
        .merge(
            Router::new()
                .route("/actr/publisher/v1/packages", get(public_inventory))
                .route("/actr/publisher/v1/packages/{digest}", get(public_download))
                .route(
                    "/actr/publisher/v1/packages/{digest}/profile",
                    get(public_profile),
                )
                .layer(axum::middleware::map_response(
                    |mut response: Response| async move {
                        response.headers_mut().insert(
                            header::ACCESS_CONTROL_ALLOW_ORIGIN,
                            header::HeaderValue::from_static("*"),
                        );
                        response
                    },
                ))
                .with_state(public),
        )
}

pub(super) fn routes() -> Router<Arc<AdminApiState>> {
    Router::new()
        .route(
            "/admin/api/publisher-signing-requests",
            get(list)
                .post(submit)
                .layer(DefaultBodyLimit::max(upload::max_request_bytes())),
        )
        .route(
            "/admin/api/publisher-signing-requests/signers",
            get(signers),
        )
        .route(
            "/admin/api/publisher-signing-requests/check-manifest",
            post(check_manifest).layer(DefaultBodyLimit::max(upload::MAX_MANIFEST_BYTES)),
        )
        .route(
            "/admin/api/publisher-signing-requests/{id}/manifest",
            get(download_manifest),
        )
        .route(
            "/admin/api/publisher-signing-requests/{id}/review",
            get(review::details),
        )
        .route(
            "/admin/api/publisher-signing-requests/{id}/approve",
            post(review::approve),
        )
        .route(
            "/admin/api/publisher-signing-requests/{id}/sign",
            post(sign),
        )
        .route(
            "/admin/api/publisher-signing-requests/{id}/signature",
            get(download_signature),
        )
        .route(
            "/admin/api/publisher-signing-requests/{id}/package.actr",
            get(download_package),
        )
        .route("/admin/api/published-packages", get(list_published))
}
