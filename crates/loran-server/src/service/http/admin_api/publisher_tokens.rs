//! Read-only credentials and distribution endpoints for published packages.

use std::sync::Arc;

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use platform::storage::db::get_database;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use super::{
    AdminApiState,
    packages::{self, ApiError},
};

fn unavailable() -> ApiError {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error":"Publisher token service unavailable"})),
    )
}
async fn init() -> Result<(), ApiError> {
    sqlx::query("CREATE TABLE IF NOT EXISTS publisher_access_token (id TEXT PRIMARY KEY, name TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE, created_at INTEGER NOT NULL, expires_at INTEGER)")
        .execute(get_database().get_pool()).await.map_err(|_| unavailable())?;
    Ok(())
}
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
fn hash(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}
#[derive(Deserialize)]
struct CreateToken {
    name: String,
    expires_in_days: Option<u32>,
}
#[derive(Serialize, sqlx::FromRow)]
struct TokenInfo {
    id: String,
    name: String,
    created_at: i64,
    expires_at: Option<i64>,
}
async fn create(Json(input): Json<CreateToken>) -> Result<Response, ApiError> {
    let name = input.name.trim();
    if name.is_empty()
        || name.len() > 128
        || name.chars().any(char::is_control)
        || input.expires_in_days.is_some_and(|n| n == 0 || n > 3650)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Invalid token name or expiration"})),
        ));
    }
    init().await?;
    let id = Uuid::new_v4().to_string();
    let token = format!("apt_{}", URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>()));
    let created_at = now();
    let expires_at = input
        .expires_in_days
        .map(|d| created_at + i64::from(d) * 86400);
    sqlx::query("INSERT INTO publisher_access_token (id,name,token_hash,created_at,expires_at) VALUES (?,?,?,?,?)").bind(&id).bind(name).bind(hash(&token)).bind(created_at).bind(expires_at).execute(get_database().get_pool()).await.map_err(|_| unavailable())?;
    let mut response=(StatusCode::CREATED,Json(json!({"id":id,"name":name,"token":token,"created_at":created_at,"expires_at":expires_at}))).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}
async fn list() -> Result<Json<Vec<TokenInfo>>, ApiError> {
    init().await?;
    let rows = sqlx::query_as::<_, TokenInfo>(
        "SELECT id,name,created_at,expires_at FROM publisher_access_token ORDER BY created_at DESC",
    )
    .fetch_all(get_database().get_pool())
    .await
    .map_err(|_| unavailable())?;
    Ok(Json(rows))
}
async fn revoke(Path(id): Path<String>) -> Result<StatusCode, ApiError> {
    init().await?;
    let r = sqlx::query("DELETE FROM publisher_access_token WHERE id=?")
        .bind(id)
        .execute(get_database().get_pool())
        .await
        .map_err(|_| unavailable())?;
    Ok(if r.rows_affected() == 1 {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    })
}
async fn authorize(headers: &HeaderMap) -> Result<(), ApiError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|s| s.len() <= 128)
        .ok_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error":"Publisher token required"})),
            )
        })?;
    init().await?;
    let valid: Option<i64>=sqlx::query_scalar("SELECT 1 FROM publisher_access_token WHERE token_hash=? AND (expires_at IS NULL OR expires_at>?)").bind(hash(token)).bind(now()).fetch_optional(get_database().get_pool()).await.map_err(|_| unavailable())?;
    if valid.is_none() {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":"Invalid or expired Publisher token"})),
        ));
    }
    Ok(())
}
#[derive(Serialize)]
struct Release {
    #[serde(rename = "type")]
    actor_type: String,
    sha256: String,
    profile: String,
    size: u64,
    signing_key_id: String,
}
async fn inventory(
    State(state): State<Arc<AdminApiState>>,
    headers: HeaderMap,
) -> Result<Json<Vec<Release>>, ApiError> {
    authorize(&headers).await?;
    let Json(packages) = packages::list_published(State(state.clone())).await?;
    let mut releases = Vec::new();
    for p in packages {
        let stored = if let Some(store) = &state.package_uploads {
            store.published_manifest(p.sha256.clone()).await?
        } else {
            None
        };
        let (manifest, size) = match stored {
            Some(release) => release,
            None => {
                let size: i64 = sqlx::query_scalar("SELECT published_size FROM publisher_release WHERE published_sha256=? AND status='published'")
                    .bind(&p.sha256)
                    .fetch_optional(get_database().get_pool())
                    .await
                    .map_err(|_| unavailable())?
                    .ok_or_else(unavailable)?;
                let path = state
                    .package_catalog
                    .as_ref()
                    .ok_or_else(unavailable)?
                    .staging_parent
                    .join("managed-packages")
                    .join(format!("published-{}.actr", p.sha256));
                let manifest = tokio::task::spawn_blocking(move || {
                    let file = std::fs::File::open(path)?;
                    actr_pack::read_actr_package_file_manifest(&file).map_err(std::io::Error::other)
                })
                .await
                .map_err(|_| unavailable())?
                .map_err(|_| unavailable())?;
                (manifest, u64::try_from(size).map_err(|_| unavailable())?)
            }
        };
        if size > 0 {
            if manifest.actr_type() != p.actr_type || manifest.workload.profile != p.runtime {
                return Err(unavailable());
            }
            releases.push(Release {
                actor_type: p.actr_type,
                sha256: p.sha256,
                profile: p.runtime,
                size,
                signing_key_id: manifest.signature.key_id,
            });
        }
    }
    Ok(Json(releases))
}
async fn download(
    State(state): State<Arc<AdminApiState>>,
    Path(digest): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    authorize(&headers).await?;
    if let Some(store) = &state.package_uploads {
        if let Some((_, size)) = store.published_manifest(digest.clone()).await? {
            if let Some(file) = store.open_archive(digest.clone(), size).await? {
                return Ok((
                    [
                        (header::CONTENT_TYPE, "application/octet-stream"),
                        (header::CONTENT_LENGTH, &size.to_string()),
                    ],
                    Body::from_stream(ReaderStream::new(tokio::fs::File::from_std(file))),
                )
                    .into_response());
            }
        }
    }
    packages::download_published(
        State(
            state
                .package_catalog
                .as_ref()
                .ok_or_else(unavailable)?
                .staging_parent
                .join("managed-packages"),
        ),
        Path(digest),
    )
    .await
}
pub(super) fn admin_routes() -> Router<Arc<AdminApiState>> {
    Router::new()
        .route("/admin/api/publisher-tokens", get(list).post(create))
        .route("/admin/api/publisher-tokens/{id}", delete(revoke))
}
pub(super) fn distribution_routes(state: Arc<AdminApiState>) -> Router {
    Router::new()
        .route("/actr/publisher/v1/packages", get(inventory))
        .route("/actr/publisher/v1/packages/{digest}", get(download))
        .with_state(state)
}
