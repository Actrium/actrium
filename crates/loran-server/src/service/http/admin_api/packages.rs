//! Authenticated Publisher signing requests and downloads of existing releases.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use actr_pack::{PackError, compute_key_id, oci::delta::valid_digest};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Multipart, Path as RoutePath, State},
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
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio_util::io::ReaderStream;

use super::AdminApiState;

mod upload;

const RELEASES_PATH: &str = "/actr/packages/releases";

pub(in crate::service::http) struct PackageCatalog {
    staging_parent: PathBuf,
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

    fn view(&self, release: Release) -> ReleaseView {
        let signing_available =
            self.signer.is_some() && self.release_signers.contains_key(&release.publisher);
        ReleaseView {
            release,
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
    manifest_sha256: String,
    signing_key_id: String,
    status: String,
}

#[derive(Serialize)]
struct ReleaseView {
    #[serde(flatten)]
    release: Release,
    signing_available: bool,
}

#[derive(sqlx::FromRow)]
struct SigningRequest {
    publisher: String,
    manifest: Vec<u8>,
    manifest_sha256: String,
    signing_key_id: String,
    approved: bool,
    signature: Option<Vec<u8>>,
}

const RELEASE_PROJECTION: &str = "SELECT id, actor_type, publisher, runtime, manifest_sha256,
    signing_key_id, CASE
        WHEN signature IS NOT NULL THEN 'signed'
        WHEN approved THEN 'approved'
        ELSE 'pending_review'
    END AS status
    FROM publisher_signing_request";

type ApiError = (StatusCode, Json<serde_json::Value>);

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

async fn find(id: i64) -> Result<Release, ApiError> {
    let mut query = sqlx::QueryBuilder::new(RELEASE_PROJECTION);
    query.push(" WHERE id = ").push_bind(id);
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
        .push(" ORDER BY id DESC")
        .build_query_as()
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

async fn submit(
    State(state): State<Arc<AdminApiState>>,
    multipart: Multipart,
) -> Result<Json<ReleaseView>, ApiError> {
    let catalog = catalog(&state)?;
    let candidate = upload::read_upload(multipart, &catalog.staging_parent).await?;
    let digest = hex::encode(Sha256::digest(&candidate.document));
    let manifest = candidate.manifest;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO publisher_signing_request
         (actor_type, publisher, runtime, manifest_sha256, manifest, signing_key_id)
         VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(manifest_sha256) DO UPDATE SET manifest_sha256 = excluded.manifest_sha256
         RETURNING id",
    )
    .bind(manifest.actor_type())
    .bind(manifest.actor.publisher)
    .bind(manifest.workload.profile)
    .bind(digest)
    .bind(candidate.document)
    .bind(manifest.signature.key_id)
    .fetch_one(get_database().get_pool())
    .await
    .map_err(internal)?;
    Ok(Json(catalog.view(find(id).await?)))
}

async fn check_manifest(document: Bytes) -> Result<Json<Vec<String>>, ApiError> {
    let candidate = upload::check_manifest(document.to_vec())?;
    Ok(Json(
        candidate
            .manifest
            .files
            .into_iter()
            .map(|file| file.path)
            .collect(),
    ))
}

async fn approve(
    State(state): State<Arc<AdminApiState>>,
    RoutePath(id): RoutePath<i64>,
) -> Result<Json<ReleaseView>, ApiError> {
    let catalog = catalog(&state)?;
    sqlx::query("UPDATE publisher_signing_request SET approved = 1 WHERE id = ? AND approved = 0")
        .bind(id)
        .execute(get_database().get_pool())
        .await
        .map_err(internal)?;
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

async fn sign(
    State(state): State<Arc<AdminApiState>>,
    RoutePath(id): RoutePath<i64>,
) -> Result<Json<ReleaseView>, ApiError> {
    let catalog = catalog(&state)?;
    let pool = get_database().get_pool();
    let request: SigningRequest = sqlx::query_as(
        "SELECT publisher, manifest, manifest_sha256, signing_key_id, approved, signature
         FROM publisher_signing_request WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(internal)?
    .ok_or_else(missing)?;
    if request.signature.is_some() {
        return Ok(Json(catalog.view(find(id).await?)));
    }
    if !request.approved {
        return Err(error(
            StatusCode::CONFLICT,
            "Approve the release before signing it.",
        ));
    }
    let (Some(signer), Some(&key_id)) = (
        &catalog.signer,
        catalog.release_signers.get(&request.publisher),
    ) else {
        return Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Configure a package-signing key for this Publisher.",
        ));
    };
    if hex::encode(Sha256::digest(&request.manifest)) != request.manifest_sha256 {
        return Err(internal("The reviewed manifest has changed."));
    }
    let (key_name, key) = trusted_signing_key(&request.publisher, key_id, signer).await?;
    if key_name != request.signing_key_id {
        return Err(error(
            StatusCode::CONFLICT,
            "manifest.toml must identify the configured Publisher signing key.",
        ));
    }
    let signature = signer
        .sign(key_id, &request.manifest)
        .await
        .map_err(internal)?;
    let signature = Signature::from_slice(&signature).map_err(internal)?;
    key.verify_strict(&request.manifest, &signature)
        .map_err(internal)?;
    if trusted_signing_key(&request.publisher, key_id, signer)
        .await?
        .0
        != key_name
    {
        return Err(error(
            StatusCode::CONFLICT,
            "The Publisher key changed while signing. Try again.",
        ));
    }

    // Concurrent retries produce the same Ed25519 signature for this snapshot.
    let result = sqlx::query(
        "UPDATE publisher_signing_request SET signature = ?
         WHERE id = ? AND approved = 1 AND signature IS NULL",
    )
    .bind(signature.to_bytes().as_slice())
    .bind(id)
    .execute(pool)
    .await;
    if let Err(cause) = result {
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
    Ok(Json(catalog.view(find(id).await?)))
}

fn attachment(filename: &'static str, content_type: &'static str, body: Body) -> Response {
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
        "SELECT signature FROM publisher_signing_request WHERE id = ? AND signature IS NOT NULL",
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

#[derive(Serialize)]
struct PublishedPackage {
    actor_type: String,
    runtime: String,
    sha256: String,
    href: String,
}

async fn list_published(
    State(state): State<Arc<AdminApiState>>,
) -> Result<Json<Vec<PublishedPackage>>, ApiError> {
    let catalog = catalog(&state)?;
    let packages = sqlx::query_as::<_, (String, String, String)>(
        "SELECT actor_type, runtime, published_sha256 FROM publisher_release
         WHERE status = 'published' AND published_sha256 IS NOT NULL ORDER BY actor_type",
    )
    .fetch_all(get_database().get_pool())
    .await
    .map_err(internal)?;
    Ok(Json(
        packages
            .into_iter()
            .map(|(actor_type, runtime, sha256)| {
                let href = format!("{}{RELEASES_PATH}/{sha256}", catalog.origin);
                PublishedPackage {
                    actor_type,
                    runtime,
                    sha256,
                    href,
                }
            })
            .collect(),
    ))
}

async fn download_published(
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

pub(in crate::service::http) fn distribution_router(config: &LoranConfig) -> Router {
    Router::new()
        .route("/actr/packages/releases/{digest}", get(download_published))
        .with_state(config.sqlite_path.join(Path::new("managed-packages")))
}

pub(super) fn routes() -> Router<Arc<AdminApiState>> {
    Router::new()
        .route(
            "/admin/api/publisher-signing-requests",
            get(list)
                .post(submit)
                .layer(DefaultBodyLimit::max(upload::MAX_REQUEST_BYTES)),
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
            "/admin/api/publisher-signing-requests/{id}/approve",
            post(approve),
        )
        .route(
            "/admin/api/publisher-signing-requests/{id}/sign",
            post(sign),
        )
        .route(
            "/admin/api/publisher-signing-requests/{id}/signature",
            get(download_signature),
        )
        .route("/admin/api/published-packages", get(list_published))
}
