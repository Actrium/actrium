use std::{
    sync::{Arc, Weak},
    time::Duration,
};

use actr_protocol::realm_profile::MembershipMode;
use issuer::realm_profile::ProfileChange;
use loran_sdk::control::CreateRealmRequest;

use actr_service_provider::protocol::{
    Artifact, CreatePublishedApplication, DeploymentReceipt, DispatchApplication, ManagedInventory,
    PreparePublished, PreparedService, PublishedRelease, StartPublished,
};
use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use loran_publisher_registry::{PublisherRegistryManager, manager::PackageSigningKey};
use platform::storage::db::get_database;
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    AdminApiState, dummy_credential,
    package_upload::{PackageUploads, PublishedPackage},
};

type ApiError = (StatusCode, Json<Value>);

fn error(status: StatusCode, message: impl Into<String>) -> ApiError {
    (status, Json(json!({"error": message.into()})))
}

fn unavailable(message: &str) -> ApiError {
    error(StatusCode::SERVICE_UNAVAILABLE, message)
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum AspStatus {
    Unconfigured,
    Configured { url: String },
}

pub(super) async fn status(State(state): State<Arc<AdminApiState>>) -> Json<AspStatus> {
    Json(match &state.asp {
        Some(server) => AspStatus::Configured {
            url: server.public_url().to_string(),
        },
        None => AspStatus::Unconfigured,
    })
}

fn hosted_asp(state: &AdminApiState) -> Result<&actr_service_provider::server::Server, ApiError> {
    let server = state
        .asp
        .as_ref()
        .ok_or_else(|| unavailable("ASP is not configured on this node."))?;
    if state.provider.as_deref() != Some(server.provider()) {
        return Err(unavailable("ASP serves a different AFP."));
    }
    Ok(server)
}

pub(super) async fn inventory(
    State(state): State<Arc<AdminApiState>>,
) -> Result<Json<ManagedInventory>, ApiError> {
    let inventory = hosted_asp(&state)?.inventory().map_err(|cause| {
        tracing::warn!(%cause, "could not read ASP inventory");
        unavailable("Could not read ASP inventory.")
    })?;
    Ok(Json(inventory))
}

pub(super) async fn deploy(
    State(state): State<Arc<AdminApiState>>,
    Json(release): Json<StartPublished>,
) -> Result<(StatusCode, Json<DeploymentReceipt>), ApiError> {
    if !state.realm_writes_enabled {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Application changes are disabled on this node.",
        ));
    }
    package_store(&state)?;
    let receipt = hosted_asp(&state)?
        .deploy_published(release)
        .await
        .map_err(|cause| {
            let (status, message) = cause.into_parts();
            error(status, message)
        })?;
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

pub(super) async fn prepare(
    State(state): State<Arc<AdminApiState>>,
    Json(input): Json<PreparePublished>,
) -> Result<(StatusCode, Json<PreparedService>), ApiError> {
    if !state.realm_writes_enabled {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Application changes are disabled on this node.",
        ));
    }
    package_store(&state)?;
    let service = hosted_asp(&state)?
        .prepare_published(input)
        .await
        .map_err(|cause| {
            let (status, message) = cause.into_parts();
            error(status, message)
        })?;
    Ok((StatusCode::CREATED, Json(service)))
}

static CREATE_APPLICATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static SEND_DISPATCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn storage_error(cause: sqlx::Error) -> ApiError {
    tracing::error!(%cause, "could not persist Application dispatch");
    unavailable("Application dispatch storage is unavailable.")
}

pub(super) async fn create_application(
    State(state): State<Arc<AdminApiState>>,
    Json(input): Json<CreatePublishedApplication>,
) -> Result<(StatusCode, Json<DeploymentReceipt>), ApiError> {
    if !state.realm_writes_enabled {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Application changes are disabled on this node.",
        ));
    }
    if input.name.trim().is_empty()
        || input.name.len() > 128
        || input.name.chars().any(char::is_control)
    {
        return Err(error(StatusCode::BAD_REQUEST, "Invalid application name."));
    }
    let asp = hosted_asp(&state)?;
    let db = get_database().get_pool();
    let operation = input.request_id.to_string();
    let fingerprint = serde_json::to_string(&input)
        .map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid Application request."))?;
    let guard = CREATE_APPLICATION.lock().await;
    let existing: Option<(String, String, Option<String>, bool)> = sqlx::query_as(
        "SELECT fingerprint, realm, dispatch, queued FROM asp_application_dispatch WHERE operation_id=?1",
    ).bind(&operation).fetch_optional(db).await.map_err(storage_error)?;
    let realm = format!("app-{}@{}", input.request_id.simple(), asp.provider());
    let dispatch = match existing {
        Some((expected, saved_realm, saved, _)) => {
            if expected != fingerprint || saved_realm != realm {
                return Err(error(
                    StatusCode::CONFLICT,
                    "Operation ID was used for a different Application.",
                ));
            }
            saved
        }
        None => {
            let template = super::application_templates::find(db, &input.template_id).await?;
            asp.validate_application_target(&input, &template.selection)
                .map_err(|cause| error(StatusCode::CONFLICT, cause.to_string()))?;
            if state
                .service
                .get_realm_profile_direct(&realm)
                .await
                .map_err(|_| unavailable("Could not check the application Realm."))?
                .is_some()
            {
                return Err(error(
                    StatusCode::CONFLICT,
                    "The planned application Realm already exists.",
                ));
            }
            sqlx::query("INSERT INTO asp_application_dispatch(operation_id, fingerprint, realm) VALUES (?1,?2,?3)")
                .bind(&operation).bind(&fingerprint).bind(&realm).execute(db).await.map_err(storage_error)?;
            None
        }
    };
    let dispatch = match dispatch {
        Some(body) => serde_json::from_str::<DispatchApplication>(&body)
            .map_err(|_| unavailable("Stored Application dispatch is invalid."))?,
        None => {
            let existing = state
                .service
                .get_realm_profile_direct(&realm)
                .await
                .map_err(|_| unavailable("Could not read the application Realm."))?;
            let profile = match existing {
                Some(document) => document,
                None => {
                    let template =
                        super::application_templates::find(db, &input.template_id).await?;
                    let membership = if input.open {
                        MembershipMode::Open
                    } else {
                        MembershipMode::InviteOnly
                    };
                    let profile = ProfileChange {
                        policy: Some(platform::realm::RealmPolicy {
                            membership,
                            ..Default::default()
                        }),
                        selection: Some(template.selection),
                        display_name: Some(input.name),
                        ..Default::default()
                    };
                    let request = CreateRealmRequest {
                        realm: realm.clone(),
                        enabled: true,
                        credential: dummy_credential(),
                        expires_at: 0,
                    };
                    let (result, _) = state
                        .service
                        .create_realm_with_invite_direct(request, profile)
                        .await
                        .map_err(|status| error(StatusCode::CONFLICT, status.message()))?;
                    if !result.success {
                        return Err(error(
                            StatusCode::CONFLICT,
                            result
                                .error_message
                                .unwrap_or_else(|| "Loran rejected application creation.".into()),
                        ));
                    }
                    state
                        .service
                        .get_realm_profile_direct(&realm)
                        .await
                        .map_err(|_| unavailable("Could not read the new Realm Profile."))?
                        .ok_or_else(|| {
                            unavailable("The Application does not have a signed Realm Profile yet.")
                        })?
                }
            };
            let dispatch = DispatchApplication {
                operation_id: input.request_id,
                service_id: input.service_id,
                dependency_services: input.dependency_services,
                pool_id: input.pool_id,
                realm_profile: profile,
            };
            let body = serde_json::to_string(&dispatch)
                .map_err(|_| unavailable("Could not serialize Application dispatch."))?;
            sqlx::query("UPDATE asp_application_dispatch SET dispatch=?2 WHERE operation_id=?1")
                .bind(&operation)
                .bind(body)
                .execute(db)
                .await
                .map_err(storage_error)?;
            dispatch
        }
    };
    drop(guard);
    let receipt = send_dispatch(asp, &dispatch).await?;
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

async fn send_dispatch(
    asp: &actr_service_provider::server::Server,
    dispatch: &DispatchApplication,
) -> Result<DeploymentReceipt, ApiError> {
    let _guard = SEND_DISPATCH.lock().await;
    let db = get_database().get_pool();
    let operation = dispatch.operation_id.to_string();
    let queued: bool =
        sqlx::query_scalar("SELECT queued FROM asp_application_dispatch WHERE operation_id=?1")
            .bind(&operation)
            .fetch_one(db)
            .await
            .map_err(storage_error)?;
    if queued {
        return Ok(DeploymentReceipt {
            id: dispatch.operation_id,
            service_id: dispatch.service_id,
        });
    }
    match asp.dispatch_application(dispatch).await {
        Ok(receipt) => {
            sqlx::query("UPDATE asp_application_dispatch SET queued=1 WHERE operation_id=?1")
                .bind(&operation)
                .execute(db)
                .await
                .map_err(storage_error)?;
            Ok(receipt)
        }
        Err(cause) => {
            let (status, message) = cause.into_parts();
            if !status.is_server_error() {
                sqlx::query(
                    "UPDATE asp_application_dispatch SET retryable=0 WHERE operation_id=?1",
                )
                .bind(&operation)
                .execute(db)
                .await
                .map_err(storage_error)?;
            }
            Err(error(
                status,
                format!("Application created. ASP deployment is not confirmed. {message}"),
            ))
        }
    }
}

pub(in crate::service::http) fn start_dispatch_retry(state: &Arc<AdminApiState>) {
    if state.asp.is_none() {
        return;
    }
    let state = Arc::downgrade(state);
    tokio::spawn(retry_dispatches(state));
}

async fn retry_dispatches(state: Weak<AdminApiState>) {
    let mut tick = tokio::time::interval(Duration::from_secs(10));
    loop {
        tick.tick().await;
        let Some(state) = state.upgrade() else {
            break;
        };
        let Ok(asp) = hosted_asp(&state) else {
            break;
        };
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT dispatch FROM asp_application_dispatch
             WHERE dispatch IS NOT NULL AND queued=0 AND retryable=1 LIMIT 8",
        )
        .fetch_all(get_database().get_pool())
        .await;
        if let Ok(rows) = rows {
            for document in rows {
                if let Ok(request) = serde_json::from_str::<DispatchApplication>(&document) {
                    let _ = send_dispatch(asp, &request).await;
                }
            }
        }

        // A restart can leave a reservation behind before its signed Profile
        // is copied into the outbox. Resume creation through the same operation.
        let reservations = sqlx::query_scalar::<_, String>(
            "SELECT fingerprint FROM asp_application_dispatch
             WHERE dispatch IS NULL AND retryable=1 ORDER BY rowid LIMIT 8",
        )
        .fetch_all(get_database().get_pool())
        .await;
        if let Ok(reservations) = reservations {
            for fingerprint in reservations {
                if let Ok(input) = serde_json::from_str::<CreatePublishedApplication>(&fingerprint)
                {
                    let _ = create_application(State(Arc::clone(&state)), Json(input)).await;
                }
            }
        }
    }
}

pub(super) async fn owner_invite(
    State(state): State<Arc<AdminApiState>>,
    Path(id): Path<Uuid>,
) -> Result<Response, ApiError> {
    if !state.realm_writes_enabled {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Application changes are disabled on this node.",
        ));
    }
    let invite = hosted_asp(&state)?
        .owner_invitation(id)
        .map_err(|cause| error(StatusCode::CONFLICT, cause.to_string()))?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"invite": invite})),
    )
        .into_response())
}

fn package_store(state: &AdminApiState) -> Result<&Arc<PackageUploads>, ApiError> {
    state.package_uploads.as_ref().ok_or_else(|| {
        unavailable("Configure a published package store before deploying Services.")
    })
}

pub(super) async fn published(
    State(state): State<Arc<AdminApiState>>,
) -> Result<Json<Vec<PublishedPackage>>, ApiError> {
    Ok(Json(package_store(&state)?.list_published().await?))
}

pub(super) async fn release(
    State(state): State<Arc<AdminApiState>>,
    Path(digest): Path<String>,
) -> Result<Json<PublishedRelease>, ApiError> {
    let (manifest, size) = package_store(&state)?
        .published_manifest(digest.clone())
        .await?
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "Published release not found."))?;
    let registry = PublisherRegistryManager::new(get_database().get_pool().clone());
    let key = registry
        .package_signing_key(&manifest.actr.publisher, &manifest.signature.key_id)
        .await
        .map_err(|_| {
            error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "The release signing key is not trusted by this AFP.",
            )
        })?;
    let PackageSigningKey::Trusted(key) = key else {
        return Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The release Publisher is not registered with this AFP.",
        ));
    };
    Ok(Json(PublishedRelease {
        artifact: Artifact {
            sha256: digest,
            actor_type: manifest.actr_type(),
            public_key: key.public_key,
            key_id: key.key_id,
        },
        profile: manifest.workload.profile,
        size,
    }))
}
