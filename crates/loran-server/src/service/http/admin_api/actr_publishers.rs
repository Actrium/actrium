//! External Actr Publisher sources configured under Application Publisher.

use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, LazyLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use actr_pack::oci::delta::valid_digest;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, put},
};
use futures::stream::{self, StreamExt};
use platform::storage::db::get_database;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Mutex;
use url::{Host, Url};
use uuid::Uuid;

use super::{
    AdminApiState, package_upload::PublishedPackage, packages::ApiError,
    realm_writes_disabled_error,
};

const MAX_REMOTE_CATALOG_BYTES: usize = 4 * 1024 * 1024;
const MAX_CONCURRENT_FETCHES: usize = 6;
const MAX_EXTERNAL_PUBLISHERS: i64 = 32;
const REMOTE_CACHE_TTL: Duration = Duration::from_secs(30);

type RemoteCatalogCache = Option<(Instant, Vec<PublishedPackage>)>;

static REMOTE_CATALOG_CACHE: LazyLock<Mutex<RemoteCatalogCache>> =
    LazyLock::new(|| Mutex::new(None));

async fn invalidate_remote_cache() {
    *REMOTE_CATALOG_CACHE.lock().await = None;
}

#[derive(sqlx::FromRow)]
struct PublisherRow {
    id: String,
    name: String,
    url: String,
    created_at: i64,
    updated_at: i64,
}

#[derive(Serialize)]
struct ActrPublisherView {
    id: String,
    name: String,
    url: String,
    created_at: i64,
    updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    package_count: Option<usize>,
}

impl PublisherRow {
    fn into_view(self, package_count: Option<usize>) -> ActrPublisherView {
        ActrPublisherView {
            id: self.id,
            name: self.name,
            url: self.url,
            created_at: self.created_at,
            updated_at: self.updated_at,
            package_count,
        }
    }
}

#[derive(Deserialize)]
struct CreatePublisherInput {
    name: String,
    url: String,
}

#[derive(Deserialize)]
struct UpdatePublisherInput {
    name: String,
    url: String,
}

#[derive(Deserialize)]
struct RemoteRelease {
    #[serde(rename = "type")]
    actor_type: String,
    #[serde(default)]
    display_name: Option<String>,
    sha256: String,
    profile: String,
    #[serde(default)]
    signing_key_id: Option<String>,
    #[serde(default)]
    profile_href: Option<String>,
    #[serde(default)]
    href: Option<String>,
}

fn error(status: StatusCode, message: impl Into<String>) -> ApiError {
    (status, Json(json!({ "error": message.into() })))
}

fn internal(cause: impl std::fmt::Display) -> ApiError {
    tracing::error!(%cause, "Actr Publisher source operation failed");
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "Actr Publisher source storage is unavailable.",
    )
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(addr)) => addr.is_loopback(),
        Some(Host::Ipv6(addr)) => addr.is_loopback(),
        None => false,
    }
}

fn validate_name(raw: &str) -> Result<String, ApiError> {
    let name = raw.trim();
    if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "Publisher name must contain 1 to 128 characters.",
        ));
    }
    Ok(name.to_owned())
}

fn normalize_origin(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = Url::parse(trimmed).map_err(|_| {
        error(
            StatusCode::BAD_REQUEST,
            "Actr Publisher URL must be a valid HTTPS origin (for example https://publisher.example).",
        )
    })?;
    let scheme_ok = parsed.scheme() == "https"
        || (cfg!(test) && parsed.scheme() == "http" && is_loopback_host(&parsed));
    let host_ok = match parsed.host() {
        Some(Host::Domain(domain)) => {
            let lower = domain.trim_end_matches('.').to_ascii_lowercase();
            cfg!(test)
                || (lower != "localhost"
                    && !lower.ends_with(".localhost")
                    && !lower.ends_with(".local")
                    && !lower.ends_with(".internal"))
        }
        Some(Host::Ipv4(addr)) => cfg!(test) && addr.is_loopback(),
        Some(Host::Ipv6(addr)) => cfg!(test) && addr.is_loopback(),
        None => false,
    };
    if !scheme_ok
        || !host_ok
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || (parsed.path() != "/" && !parsed.path().is_empty())
    {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "Actr Publisher URL must be a public HTTPS origin without credentials, path, or query.",
        ));
    }
    Ok(parsed.origin().ascii_serialization())
}

fn is_local_origin(origin: &str, state: &AdminApiState) -> bool {
    let Ok(parsed) = Url::parse(origin) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.');
    state
        .provider
        .as_deref()
        .is_some_and(|provider| host.eq_ignore_ascii_case(provider.trim_end_matches('.')))
        || host.eq_ignore_ascii_case(state.app_domain.trim_end_matches('.'))
}

async fn pinned_http_client(url: &Url) -> Result<Client, String> {
    let scheme_ok =
        url.scheme() == "https" || (cfg!(test) && url.scheme() == "http" && is_loopback_host(url));
    if !scheme_ok || !url.username().is_empty() || url.password().is_some() {
        return Err("Actr Publisher URL must use credential-free HTTPS.".to_owned());
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let (domain, addresses) = match url.host() {
        Some(Host::Domain(domain)) => {
            let mut addresses: Vec<IpAddr> = tokio::net::lookup_host((domain, port))
                .await
                .map_err(|err| format!("DNS lookup of {domain} failed: {err}"))?
                .map(|addr| addr.ip())
                .collect();
            addresses.sort_unstable();
            addresses.dedup();
            (Some(domain), addresses)
        }
        Some(Host::Ipv4(ip)) => (None, vec![IpAddr::V4(ip)]),
        Some(Host::Ipv6(ip)) => (None, vec![IpAddr::V6(ip)]),
        None => return Err("Actr Publisher URL has no host.".to_owned()),
    };
    if addresses.is_empty() {
        return Err(format!("Actr Publisher host {url} has no address records."));
    }
    let allowed = |ip: IpAddr| {
        #[cfg(test)]
        if ip.is_loopback() {
            return true;
        }
        !platform::net::is_forbidden_address(ip)
    };
    if !addresses.iter().all(|ip| allowed(*ip)) {
        return Err("Actr Publisher host resolves to a non-public address.".to_owned());
    }
    let mut builder = Client::builder()
        .use_rustls_tls()
        .https_only(!cfg!(test))
        .no_proxy()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none());
    if let Some(domain) = domain {
        let resolved: Vec<SocketAddr> = addresses
            .into_iter()
            .map(|ip| SocketAddr::new(ip, port))
            .collect();
        builder = builder.resolve_to_addrs(domain, &resolved);
    }
    builder
        .build()
        .map_err(|err| format!("Could not initialize HTTP client: {err}"))
}

fn resolve_package_href(origin: &str, sha256: &str, remote_href: Option<&str>) -> String {
    if let (Ok(origin_url), Some(href)) = (
        Url::parse(origin),
        remote_href.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        if let Ok(parsed) = Url::parse(href) {
            if parsed.origin() == origin_url.origin()
                && parsed.username().is_empty()
                && parsed.password().is_none()
                && parsed.query().is_none()
                && parsed.fragment().is_none()
            {
                return parsed.into();
            }
        }
    }
    format!("{origin}/actr/publisher/v1/packages/{sha256}")
}

async fn fetch_remote_packages(
    origin: &str,
    source_id: &str,
    source_name: &str,
) -> Result<Vec<PublishedPackage>, String> {
    let endpoint = format!("{origin}/actr/publisher/v1/packages");
    let endpoint_url =
        Url::parse(&endpoint).map_err(|err| format!("Invalid Actr Publisher URL: {err}"))?;
    let client = pinned_http_client(&endpoint_url).await?;
    let response = client
        .get(endpoint_url)
        .send()
        .await
        .map_err(|err| format!("Failed to reach Actr Publisher {origin}: {err}"))?;

    let status = response.status();
    if !status.is_success() {
        return Err(format!("Actr Publisher returned HTTP {status}."));
    }

    if response
        .content_length()
        .is_some_and(|len| len > MAX_REMOTE_CATALOG_BYTES as u64)
    {
        return Err("Actr Publisher package catalog exceeds size limit.".to_owned());
    }

    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|err| format!("Failed reading Actr Publisher response: {err}"))?;
        if body.len() + chunk.len() > MAX_REMOTE_CATALOG_BYTES {
            return Err("Actr Publisher package catalog exceeds size limit.".to_owned());
        }
        body.extend_from_slice(&chunk);
    }

    let items: Vec<RemoteRelease> = serde_json::from_slice(&body)
        .map_err(|err| format!("Invalid package list from Actr Publisher: {err}"))?;

    let mut packages = Vec::with_capacity(items.len());
    for item in items {
        if !valid_digest(&item.sha256)
            || item.actor_type.trim().is_empty()
            || item.profile.trim().is_empty()
        {
            continue;
        }
        let href = resolve_package_href(origin, &item.sha256, item.href.as_deref());
        packages.push(PublishedPackage {
            actr_type: item.actor_type,
            display_name: item
                .display_name
                .map(|name| name.trim().to_owned())
                .filter(|name| {
                    !name.is_empty()
                        && name.chars().count() <= 128
                        && !name.chars().any(char::is_control)
                }),
            runtime: item.profile,
            signing_key_id: item.signing_key_id,
            profile_href: item
                .profile_href
                .filter(|path| path == &loran_asp::package_profile::path(&item.sha256)),
            sha256: item.sha256,
            href,
            source_id: Some(source_id.to_owned()),
            source_name: Some(source_name.to_owned()),
        });
    }
    packages.sort_by(|a, b| a.actr_type.cmp(&b.actr_type));
    Ok(packages)
}

async fn load_all_rows() -> Result<Vec<PublisherRow>, sqlx::Error> {
    sqlx::query_as::<_, PublisherRow>(
        "SELECT id, name, url, created_at, updated_at
         FROM application_actr_publisher
         ORDER BY created_at DESC, name ASC",
    )
    .fetch_all(get_database().get_pool())
    .await
}

pub(super) async fn list_remote_published() -> Vec<PublishedPackage> {
    if let Some((cached_at, items)) = REMOTE_CATALOG_CACHE.lock().await.as_ref()
        && cached_at.elapsed() < REMOTE_CACHE_TTL
    {
        return items.clone();
    }
    let rows = match load_all_rows().await {
        Ok(rows) => rows,
        Err(cause) => {
            tracing::warn!(%cause, "Could not load external Actr Publishers");
            return Vec::new();
        }
    };
    if rows.is_empty() {
        *REMOTE_CATALOG_CACHE.lock().await = Some((Instant::now(), Vec::new()));
        return Vec::new();
    }

    let batches: Vec<Vec<PublishedPackage>> = stream::iter(rows)
        .map(|row| async move {
            match fetch_remote_packages(&row.url, &row.id, &row.name).await {
                Ok(items) => items,
                Err(cause) => {
                    tracing::warn!(
                        publisher_id = %row.id,
                        publisher_url = %row.url,
                        %cause,
                        "Skipping unreachable external Actr Publisher"
                    );
                    Vec::new()
                }
            }
        })
        .buffer_unordered(MAX_CONCURRENT_FETCHES)
        .collect()
        .await;

    let packages: Vec<PublishedPackage> = batches.into_iter().flatten().collect();
    *REMOTE_CATALOG_CACHE.lock().await = Some((Instant::now(), packages.clone()));
    packages
}

async fn list() -> Result<Json<Vec<ActrPublisherView>>, ApiError> {
    let rows = load_all_rows().await.map_err(internal)?;
    Ok(Json(
        rows.into_iter().map(|row| row.into_view(None)).collect(),
    ))
}

async fn create(
    State(state): State<Arc<AdminApiState>>,
    Json(input): Json<CreatePublisherInput>,
) -> Result<impl IntoResponse, ApiError> {
    if !state.realm_writes_enabled {
        return Err(realm_writes_disabled_error());
    }
    let name = validate_name(&input.name)?;
    let url = normalize_origin(&input.url)?;
    if is_local_origin(&url, &state) {
        return Err(error(
            StatusCode::CONFLICT,
            "The local node is already available as the Local Actr Publisher.",
        ));
    }
    let existing_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM application_actr_publisher")
        .fetch_one(get_database().get_pool())
        .await
        .map_err(internal)?;
    if existing_count >= MAX_EXTERNAL_PUBLISHERS {
        return Err(error(
            StatusCode::CONFLICT,
            format!(
                "At most {MAX_EXTERNAL_PUBLISHERS} external Actr Publishers can be configured."
            ),
        ));
    }

    let id = Uuid::new_v4().to_string();
    let packages = fetch_remote_packages(&url, &id, &name)
        .await
        .map_err(|msg| error(StatusCode::BAD_GATEWAY, msg))?;

    let now = now_secs();
    let insert = sqlx::query(
        "INSERT INTO application_actr_publisher (id, name, url, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&name)
    .bind(&url)
    .bind(now)
    .bind(now)
    .execute(get_database().get_pool())
    .await;

    if let Err(cause) = insert {
        if cause
            .as_database_error()
            .is_some_and(|err| err.is_unique_violation())
        {
            return Err(error(
                StatusCode::CONFLICT,
                "An Actr Publisher with this URL is already configured.",
            ));
        }
        return Err(internal(cause));
    }
    invalidate_remote_cache().await;

    let row = PublisherRow {
        id,
        name,
        url,
        created_at: now,
        updated_at: now,
    };
    Ok((
        StatusCode::CREATED,
        Json(row.into_view(Some(packages.len()))),
    ))
}

async fn update(
    State(state): State<Arc<AdminApiState>>,
    Path(id): Path<String>,
    Json(input): Json<UpdatePublisherInput>,
) -> Result<Json<ActrPublisherView>, ApiError> {
    if !state.realm_writes_enabled {
        return Err(realm_writes_disabled_error());
    }
    let existing = sqlx::query_as::<_, PublisherRow>(
        "SELECT id, name, url, created_at, updated_at
         FROM application_actr_publisher WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(get_database().get_pool())
    .await
    .map_err(internal)?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "Actr Publisher not found."))?;

    let name = validate_name(&input.name)?;
    let url = normalize_origin(&input.url)?;
    if is_local_origin(&url, &state) {
        return Err(error(
            StatusCode::CONFLICT,
            "The local node is already available as the Local Actr Publisher.",
        ));
    }
    let packages = fetch_remote_packages(&url, &id, &name)
        .await
        .map_err(|msg| error(StatusCode::BAD_GATEWAY, msg))?;

    let now = now_secs();
    let updated = sqlx::query(
        "UPDATE application_actr_publisher
         SET name = ?, url = ?, updated_at = ?
         WHERE id = ?",
    )
    .bind(&name)
    .bind(&url)
    .bind(now)
    .bind(&id)
    .execute(get_database().get_pool())
    .await;

    if let Err(cause) = updated {
        if cause
            .as_database_error()
            .is_some_and(|err| err.is_unique_violation())
        {
            return Err(error(
                StatusCode::CONFLICT,
                "An Actr Publisher with this URL is already configured.",
            ));
        }
        return Err(internal(cause));
    }
    invalidate_remote_cache().await;

    let row = PublisherRow {
        id,
        name,
        url,
        created_at: existing.created_at,
        updated_at: now,
    };
    Ok(Json(row.into_view(Some(packages.len()))))
}

async fn remove(
    State(state): State<Arc<AdminApiState>>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !state.realm_writes_enabled {
        return Err(realm_writes_disabled_error());
    }
    let result = sqlx::query("DELETE FROM application_actr_publisher WHERE id = ?")
        .bind(&id)
        .execute(get_database().get_pool())
        .await
        .map_err(internal)?;
    if result.rows_affected() == 0 {
        return Err(error(StatusCode::NOT_FOUND, "Actr Publisher not found."));
    }
    invalidate_remote_cache().await;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_packages(Path(id): Path<String>) -> Result<Json<Vec<PublishedPackage>>, ApiError> {
    let row = sqlx::query_as::<_, PublisherRow>(
        "SELECT id, name, url, created_at, updated_at
         FROM application_actr_publisher WHERE id = ?",
    )
    .bind(&id)
    .fetch_optional(get_database().get_pool())
    .await
    .map_err(internal)?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "Actr Publisher not found."))?;

    let packages = fetch_remote_packages(&row.url, &row.id, &row.name)
        .await
        .map_err(|msg| error(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(packages))
}

pub(super) fn routes() -> Router<Arc<AdminApiState>> {
    Router::new()
        .route("/admin/api/actr-publishers", get(list).post(create))
        .route(
            "/admin/api/actr-publishers/{id}",
            put(update).delete(remove),
        )
        .route(
            "/admin/api/actr-publishers/{id}/packages",
            get(list_packages),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_origin_accepts_https_and_loopback_http() {
        assert_eq!(
            normalize_origin("https://packages.askaway.chat/").unwrap(),
            "https://packages.askaway.chat"
        );
        assert_eq!(
            normalize_origin("https://packages.askaway.chat:8443").unwrap(),
            "https://packages.askaway.chat:8443"
        );
        assert_eq!(
            normalize_origin("http://127.0.0.1:8080/").unwrap(),
            "http://127.0.0.1:8080"
        );
        assert!(normalize_origin("http://packages.askaway.chat").is_err());
        assert!(normalize_origin("https://packages.askaway.chat/extra").is_err());
        assert!(normalize_origin("https://user:pass@packages.askaway.chat").is_err());
    }

    #[test]
    fn resolve_package_href_requires_same_origin_or_falls_back() {
        let digest = "a".repeat(64);
        assert_eq!(
            resolve_package_href(
                "https://pub.example",
                &digest,
                Some("https://pub.example/files/pkg.actr")
            ),
            "https://pub.example/files/pkg.actr"
        );
        assert_eq!(
            resolve_package_href(
                "https://pub.example",
                &digest,
                Some("https://cdn.example/pkg.actr")
            ),
            format!("https://pub.example/actr/publisher/v1/packages/{digest}")
        );
        assert_eq!(
            resolve_package_href("https://pub.example", &digest, None),
            format!("https://pub.example/actr/publisher/v1/packages/{digest}")
        );
    }
}
