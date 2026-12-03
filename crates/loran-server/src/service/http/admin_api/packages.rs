//! Loran's authenticated Publisher release workflow and public artifact downloads.

use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

use actr_pack::{PackError, compute_key_id, oci::OciLimits, release::ReleaseCandidate};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path as RoutePath, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use ed25519_dalek::VerifyingKey;
use issuer::signer_client_wrapper::{SignerClientWrapper, create_signer_client};
use loran_publisher_registry::{
    PublisherRegistryManager, manager::PackageSigningKey, model::PublisherStatus,
};
use platform::{config::LoranConfig, storage::db::get_database};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use tokio::{io::AsyncWriteExt, sync::Semaphore, task::spawn_blocking};
use tokio_util::io::ReaderStream;

use super::AdminApiState;

const LIMITS: OciLimits = OciLimits {
    archive_bytes: 512 * 1024 * 1024,
    unpacked_layer_bytes: 2 * 1024 * 1024 * 1024,
};
const RELEASES_PATH: &str = "/actr/packages/releases";

pub(in crate::service::http) struct PackageCatalog {
    directory: PathBuf,
    origin: String,
    release_signers: BTreeMap<String, u32>,
    signer: Option<SignerClientWrapper>,
    processing: Semaphore,
}

fn package_directory(config: &LoranConfig) -> PathBuf {
    config.sqlite_path.join("managed-packages")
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
            directory: package_directory(config),
            origin,
            release_signers,
            signer,
            processing: Semaphore::new(1),
        }))
    }

    fn view(&self, release: Release) -> ReleaseView {
        let href = release
            .published_sha256
            .as_ref()
            .map(|digest| format!("{}{RELEASES_PATH}/{digest}", self.origin));
        let signing_available =
            self.signer.is_some() && self.release_signers.contains_key(&release.publisher);
        ReleaseView {
            release,
            href,
            signing_available,
        }
    }
}

#[derive(Serialize, sqlx::FromRow)]
struct Release {
    id: i64,
    actor_type: String,
    publisher: String,
    runtime: String,
    candidate_sha256: String,
    candidate_size: i64,
    status: String,
    published_sha256: Option<String>,
    published_size: Option<i64>,
    signing_key_id: Option<String>,
}

#[derive(Serialize)]
struct ReleaseView {
    #[serde(flatten)]
    release: Release,
    href: Option<String>,
    signing_available: bool,
}

type ApiError = (StatusCode, Json<serde_json::Value>);

fn error(status: StatusCode, message: impl Into<String>) -> ApiError {
    (status, Json(json!({ "error": message.into() })))
}

fn internal(cause: impl std::fmt::Display) -> ApiError {
    tracing::error!(%cause, "Publisher release operation failed");
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "Package release service is unavailable.",
    )
}

fn bad_package(cause: PackError) -> ApiError {
    if matches!(cause, PackError::IoError(_)) {
        return internal(cause);
    }
    error(StatusCode::BAD_REQUEST, cause.to_string())
}

fn missing() -> ApiError {
    error(StatusCode::NOT_FOUND, "Package not found.")
}

fn catalog(state: &AdminApiState) -> Result<&PackageCatalog, ApiError> {
    state.package_catalog.as_deref().ok_or_else(|| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Package management is unavailable.",
        )
    })
}

async fn find(id: i64) -> Result<Release, ApiError> {
    sqlx::query_as("SELECT * FROM publisher_release WHERE id = ? AND status != 'withdrawn'")
        .bind(id)
        .fetch_optional(get_database().get_pool())
        .await
        .map_err(internal)?
        .ok_or_else(missing)
}

async fn list(State(state): State<Arc<AdminApiState>>) -> Result<Json<Vec<ReleaseView>>, ApiError> {
    let catalog = catalog(&state)?;
    let releases = sqlx::query_as(
        "SELECT * FROM publisher_release WHERE status != 'withdrawn' ORDER BY id DESC",
    )
    .fetch_all(get_database().get_pool())
    .await
    .map_err(internal)?;
    Ok(Json(
        releases
            .into_iter()
            .map(|release| catalog.view(release))
            .collect(),
    ))
}

fn candidate_path(directory: &Path, digest: &str) -> PathBuf {
    directory.join(format!("candidate-{digest}.actr"))
}

fn published_path(directory: &Path, digest: &str) -> PathBuf {
    directory.join(format!("published-{digest}.actr"))
}

async fn upload(
    State(state): State<Arc<AdminApiState>>,
    request: Request,
) -> Result<Json<ReleaseView>, ApiError> {
    use futures::StreamExt;

    let catalog = catalog(&state)?;
    let _permit = catalog.processing.try_acquire().map_err(|_| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Another package is being processed. Try again.",
        )
    })?;
    let directory = catalog.directory.clone();
    tokio::fs::create_dir_all(&directory)
        .await
        .map_err(internal)?;
    let temp = NamedTempFile::new_in(&directory).map_err(internal)?;
    let mut file = tokio::fs::File::from_std(temp.reopen().map_err(internal)?);
    let mut body = request.into_body().into_data_stream();
    let mut received = 0u64;
    let mut hash = Sha256::new();
    while let Some(chunk) = body.next().await {
        let chunk =
            chunk.map_err(|_| error(StatusCode::BAD_REQUEST, "Package upload was interrupted."))?;
        received += chunk.len() as u64;
        if received > LIMITS.archive_bytes {
            return Err(error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Package exceeds 512 MiB.",
            ));
        }
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(internal)?;
    }
    file.sync_all().await.map_err(internal)?;
    drop(file);
    let sha256 = hex::encode(hash.finalize());
    let (temp, actor_type, publisher, runtime) = spawn_blocking(move || {
        let candidate = ReleaseCandidate::inspect(temp.reopen()?, LIMITS, &directory)?;
        let manifest = candidate.manifest();
        Ok::<_, PackError>((
            temp,
            manifest.actor_type(),
            manifest.actor.publisher.clone(),
            manifest.workload.profile.clone(),
        ))
    })
    .await
    .map_err(internal)?
    .map_err(bad_package)?;

    let pool = get_database().get_pool();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(internal)?;
    let release: Release = sqlx::query_as(
        "INSERT INTO publisher_release (actor_type, publisher, runtime, candidate_sha256, candidate_size, status)
         VALUES (?, ?, ?, ?, ?, 'pending_review')
         ON CONFLICT(candidate_sha256) DO UPDATE SET candidate_sha256 = excluded.candidate_sha256
         RETURNING *",
    )
    .bind(actor_type)
    .bind(publisher)
    .bind(runtime)
    .bind(&sha256)
    .bind(received as i64)
    .fetch_one(&mut *tx).await.map_err(internal)?;
    if release.status == "withdrawn" {
        return Err(error(
            StatusCode::CONFLICT,
            "This release was withdrawn. Upload a new version.",
        ));
    }
    // Restoring the same content also makes an interrupted upload safe to retry.
    temp.persist(candidate_path(&catalog.directory, &sha256))
        .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    Ok(Json(catalog.view(release)))
}

async fn approve(
    State(state): State<Arc<AdminApiState>>,
    RoutePath(id): RoutePath<i64>,
) -> Result<Json<ReleaseView>, ApiError> {
    let catalog = catalog(&state)?;
    sqlx::query("UPDATE publisher_release SET status = 'approved' WHERE id = ? AND status = 'pending_review'")
        .bind(id).execute(get_database().get_pool()).await.map_err(internal)?;
    Ok(Json(catalog.view(find(id).await?)))
}

async fn trusted_signing_key(
    publisher: &str,
    key_id: u32,
    signer: &SignerClientWrapper,
) -> Result<(String, VerifyingKey), ApiError> {
    let public = signer.get_verifying_key(key_id).await.map_err(internal)?;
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

fn hash_file(file: &mut File) -> io::Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let size = io::copy(&mut file.take(LIMITS.archive_bytes + 1), &mut hasher)?;
    Ok((hex::encode(hasher.finalize()), size))
}

async fn publish(
    State(state): State<Arc<AdminApiState>>,
    RoutePath(id): RoutePath<i64>,
) -> Result<Json<ReleaseView>, ApiError> {
    let catalog = catalog(&state)?;
    let _permit = catalog.processing.try_acquire().map_err(|_| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Another package is being processed. Try again.",
        )
    })?;
    let release = find(id).await?;
    if release.status == "published" {
        return Ok(Json(catalog.view(release)));
    }
    if release.status != "approved" {
        return Err(error(
            StatusCode::CONFLICT,
            "Approve the release before signing it.",
        ));
    }
    let (Some(signer), Some(&key_id)) = (
        &catalog.signer,
        catalog.release_signers.get(&release.publisher),
    ) else {
        return Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Configure a package-signing key for this Publisher.",
        ));
    };
    let (key_name, key) = trusted_signing_key(&release.publisher, key_id, signer).await?;
    let directory = catalog.directory.clone();
    let candidate_sha256 = release.candidate_sha256.clone();
    let (candidate, manifest) = spawn_blocking(move || {
        let path = candidate_path(&directory, &candidate_sha256);
        let mut file = File::open(path)?;
        let (digest, _) = hash_file(&mut file)?;
        if digest != candidate_sha256 {
            return Err(PackError::InvalidPackage(
                "The reviewed candidate has changed.".into(),
            ));
        }
        let candidate = ReleaseCandidate::inspect(file, LIMITS, &directory)?;
        let manifest = candidate.signing_manifest(&key)?;
        Ok((candidate, manifest))
    })
    .await
    .map_err(internal)?
    .map_err(bad_package)?;
    let signature = signer
        .sign(key_id, manifest.as_bytes())
        .await
        .map_err(internal)?;
    let directory = catalog.directory.clone();
    let (temp, sha256, size) = spawn_blocking(move || {
        let mut temp = NamedTempFile::new_in(directory)?;
        candidate.write_signed(temp.as_file_mut(), &key, &signature)?;
        temp.as_file().sync_all()?;
        let (digest, size) = hash_file(&mut temp.reopen()?)?;
        if size > LIMITS.archive_bytes {
            return Err(PackError::InvalidPackage(
                "Signed package exceeds 512 MiB.".into(),
            ));
        }
        Ok::<_, PackError>((temp, digest, size))
    })
    .await
    .map_err(internal)?
    .map_err(bad_package)?;
    if trusted_signing_key(&release.publisher, key_id, signer)
        .await?
        .0
        != key_name
    {
        return Err(error(
            StatusCode::CONFLICT,
            "The Publisher key changed while signing. Try again.",
        ));
    }

    let mut tx = get_database()
        .get_pool()
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(internal)?;
    let result = sqlx::query_as::<_, Release>(
        "UPDATE publisher_release SET status = 'published', published_sha256 = ?, published_size = ?, signing_key_id = ?
         WHERE id = ? AND status = 'approved' RETURNING *",
    ).bind(&sha256).bind(size as i64).bind(key_name).bind(id)
        .fetch_optional(&mut *tx).await;
    match result {
        Ok(Some(release)) => {
            temp.persist(published_path(&catalog.directory, &sha256))
                .map_err(internal)?;
            tx.commit().await.map_err(internal)?;
            Ok(Json(catalog.view(release)))
        }
        Ok(None) => {
            tx.rollback().await.map_err(internal)?;
            Ok(Json(catalog.view(find(id).await?)))
        }
        Err(cause)
            if cause
                .as_database_error()
                .is_some_and(|err| err.is_unique_violation()) =>
        {
            Err(error(
                StatusCode::CONFLICT,
                "This package version was already published. Use a new version.",
            ))
        }
        Err(cause) => Err(internal(cause)),
    }
}

async fn remove(
    State(state): State<Arc<AdminApiState>>,
    RoutePath(id): RoutePath<i64>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let catalog = catalog(&state)?;
    let mut tx = get_database()
        .get_pool()
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(internal)?;
    let removed: Option<(String, String)> = sqlx::query_as(
        "UPDATE publisher_release SET status = 'withdrawn'
         WHERE id = ? AND status = 'published'
         AND NOT EXISTS (SELECT 1 FROM realm_package_digest WHERE sha256 = published_sha256)
         AND NOT EXISTS (
             SELECT 1 FROM application_template template, json_each(template.selection, '$.packages') package
             WHERE json_extract(package.value, '$.sha256') = published_sha256
         )
         RETURNING candidate_sha256, published_sha256",
    ).bind(id).fetch_optional(&mut *tx).await.map_err(internal)?;
    let Some((candidate, published)) = removed else {
        return Err(error(
            StatusCode::CONFLICT,
            "Only published packages without App or template references can be deleted.",
        ));
    };
    tx.commit().await.map_err(internal)?;
    for path in [
        candidate_path(&catalog.directory, &candidate),
        published_path(&catalog.directory, &published),
    ] {
        if let Err(cause) = tokio::fs::remove_file(path).await
            && cause.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%cause, id, "Could not remove withdrawn package file");
        }
    }
    Ok(Json(json!({"success": true})))
}

async fn download(path: PathBuf, size: i64) -> Result<Response, ApiError> {
    let file = tokio::fs::File::open(path).await.map_err(internal)?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (header::CONTENT_LENGTH, size.to_string()),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"package.actr\"".to_owned(),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        ],
        Body::from_stream(ReaderStream::new(file)),
    )
        .into_response())
}

async fn download_candidate(
    State(state): State<Arc<AdminApiState>>,
    RoutePath(id): RoutePath<i64>,
) -> Result<Response, ApiError> {
    let catalog = catalog(&state)?;
    let release = find(id).await?;
    download(
        candidate_path(&catalog.directory, &release.candidate_sha256),
        release.candidate_size,
    )
    .await
}

async fn download_published(
    State(directory): State<PathBuf>,
    RoutePath(digest): RoutePath<String>,
) -> Result<Response, ApiError> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(missing());
    }
    let size: i64 = sqlx::query_scalar("SELECT published_size FROM publisher_release WHERE published_sha256 = ? AND status = 'published'")
        .bind(&digest).fetch_optional(get_database().get_pool()).await.map_err(internal)?
        .ok_or_else(missing)?;
    download(published_path(&directory, &digest), size).await
}

pub(in crate::service::http) fn distribution_router(config: &LoranConfig) -> Router {
    Router::new()
        .route("/actr/packages/releases/{digest}", get(download_published))
        .with_state(package_directory(config))
}

pub(super) fn routes() -> Router<Arc<AdminApiState>> {
    Router::new()
        .route("/admin/api/publisher-releases", get(list).post(upload))
        .route("/admin/api/publisher-releases/{id}", delete(remove))
        .route(
            "/admin/api/publisher-releases/{id}/candidate",
            get(download_candidate),
        )
        .route("/admin/api/publisher-releases/{id}/approve", post(approve))
        .route("/admin/api/publisher-releases/{id}/publish", post(publish))
}
