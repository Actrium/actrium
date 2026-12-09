use std::{
    sync::{Arc, Weak},
    time::Duration,
};

use actr_protocol::app_profile::{AppPackageSelection, MembershipMode};
use issuer::app_profile::ProfileChange;
use loran_sdk::control::CreateRealmRequest;

use actr_service_provider::protocol::{
    Artifact, CreatePublishedApplication, DeploymentReceipt, DispatchApplication, ManagedInventory,
    PendingApplicationDeployment, PreparePublished, PreparedService, PublishedRelease,
    StartPublished,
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
    Json(
        match state
            .asp
            .as_ref()
            .filter(|server| state.provider.as_deref() == Some(server.provider()))
        {
            Some(server) => AspStatus::Configured {
                url: server.public_url().to_string(),
            },
            None => AspStatus::Unconfigured,
        },
    )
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
    let asp = hosted_asp(&state)?.clone();
    let mut inventory = tokio::task::spawn_blocking(move || asp.inventory())
        .await
        .map_err(|_| unavailable("Could not read ASP inventory."))?
        .map_err(|cause| {
            tracing::warn!(%cause, "could not read ASP inventory");
            unavailable("Could not read ASP inventory.")
        })?;
    inventory.pending_applications =
        sqlx::query_as::<_, (String, String, bool, bool, bool, bool, Option<String>)>(
            "SELECT d.operation_id, d.realm, d.retryable, COALESCE(p.canceled, 0),
                    COALESCE(r.status = 'active', 0), p.creation_failure IS NOT NULL,
                    COALESCE(p.creation_failure, p.dispatch_error)
         FROM asp_application_dispatch d
         LEFT JOIN realm r ON r.name = d.realm
         LEFT JOIN asp_application_plan p ON p.operation_id = d.operation_id
         WHERE d.queued = 0
           AND (r.status IS NULL OR r.status <> 'retired')
           AND (COALESCE(p.canceled, 0) = 0 OR COALESCE(p.last_attempt, 0) >= unixepoch() - 86400)
         ORDER BY COALESCE(p.last_attempt, 0) DESC, d.rowid DESC
         LIMIT 100",
        )
        .fetch_all(get_database().get_pool())
        .await
        .map_err(storage_error)?
        .into_iter()
        .map(
            |(operation_id, app_id, retryable, canceled, app_active, creation_failed, detail)| {
                Ok(PendingApplicationDeployment {
                    operation_id: operation_id
                        .parse()
                        .map_err(|_| unavailable("Stored Application operation ID is invalid."))?,
                    app_id,
                    retryable,
                    canceled,
                    app_active,
                    creation_failed,
                    detail,
                })
            },
        )
        .collect::<Result<_, ApiError>>()?;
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
static DISPATCH_LOCKS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<Uuid, std::sync::Weak<tokio::sync::Mutex<()>>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn dispatch_lock(operation_id: Uuid) -> Arc<tokio::sync::Mutex<()>> {
    let mut locks = DISPATCH_LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(existing) = locks.get(&operation_id).and_then(|weak| weak.upgrade()) {
        return existing;
    }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    locks.insert(operation_id, Arc::downgrade(&lock));
    lock
}

async fn spawn_asp<T: Send + 'static>(
    run: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    tokio::task::spawn_blocking(run).await?
}

fn is_transient_store_error(error: &anyhow::Error) -> bool {
    actr_service_provider::store::is_transient_error(error)
}

fn is_transient_creation_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("app profile not signed")
        || lower.contains("unavailable")
        || lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("connection")
}

fn storage_error(cause: sqlx::Error) -> ApiError {
    tracing::error!(%cause, "could not persist Application dispatch");
    unavailable("Application dispatch storage is unavailable.")
}

#[derive(sqlx::FromRow)]
struct StoredApplicationPlan {
    fingerprint: String,
    realm: String,
    dispatch: Option<String>,
    selection: Option<String>,
    canceled: bool,
    creation_failure: Option<String>,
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
    let existing: Option<StoredApplicationPlan> = sqlx::query_as(
        "SELECT d.fingerprint, d.realm, d.dispatch, p.selection, COALESCE(p.canceled, 0) AS canceled, p.creation_failure
         FROM asp_application_dispatch d
         LEFT JOIN asp_application_plan p ON p.operation_id = d.operation_id
         WHERE d.operation_id = ?1",
    )
    .bind(&operation)
    .fetch_optional(db)
    .await
    .map_err(storage_error)?;
    let realm = format!("app-{}@{}", input.request_id.simple(), asp.provider());
    let (dispatch, selection) = match existing {
        Some(saved) => {
            if saved.fingerprint != fingerprint || saved.realm != realm {
                return Err(error(
                    StatusCode::CONFLICT,
                    "Operation ID was used for a different Application.",
                ));
            }
            if let Some(failure) = saved.creation_failure {
                return Err(error(StatusCode::CONFLICT, failure));
            }
            if saved.canceled {
                return Err(error(
                    StatusCode::CONFLICT,
                    "Application deployment was canceled.",
                ));
            }
            let selection = saved
                .selection
                .map(|json| serde_json::from_str::<AppPackageSelection>(&json))
                .transpose()
                .map_err(|_| unavailable("Stored Application selection is invalid."))?;
            (saved.dispatch, selection)
        }
        None => {
            let template = super::application_templates::find(db, &input.template_id).await?;
            if state
                .service
                .get_app_profile_direct(&realm)
                .await
                .map_err(|_| unavailable("Could not check the App."))?
                .is_some()
            {
                return Err(error(
                    StatusCode::CONFLICT,
                    "The planned App ID is already in use.",
                ));
            }
            {
                let asp_owned = asp.clone();
                let input_owned = input.clone();
                let selection_owned = template.selection.clone();
                spawn_asp(move || asp_owned.reserve_application(&input_owned, &selection_owned))
                    .await
                    .map_err(|cause| {
                        if is_transient_store_error(&cause) {
                            unavailable("ASP storage is temporarily unavailable.")
                        } else {
                            error(StatusCode::CONFLICT, cause.to_string())
                        }
                    })?;
            }
            let persist_result: Result<(), ApiError> = async {
                let mut tx = db.begin().await.map_err(storage_error)?;
                sqlx::query("INSERT INTO asp_application_dispatch(operation_id, fingerprint, realm) VALUES (?1,?2,?3)")
                    .bind(&operation)
                    .bind(&fingerprint)
                    .bind(&realm)
                    .execute(&mut *tx)
                    .await
                    .map_err(storage_error)?;
                sqlx::query(
                    "INSERT INTO asp_application_plan(operation_id, selection) VALUES (?1, ?2)",
                )
                .bind(&operation)
                .bind(
                    serde_json::to_string(&template.selection)
                        .map_err(|_| unavailable("Could not serialize the Application selection."))?,
                )
                .execute(&mut *tx)
                .await
                .map_err(storage_error)?;
                tx.commit().await.map_err(storage_error)?;
                Ok(())
            }
            .await;
            if let Err(err) = persist_result {
                let asp_owned = asp.clone();
                let request_id = input.request_id;
                let _ = spawn_asp(move || asp_owned.cancel_application(request_id)).await;
                return Err(err);
            }
            (None, Some(template.selection))
        }
    };
    let dispatch = match dispatch {
        Some(body) => serde_json::from_str::<DispatchApplication>(&body)
            .map_err(|_| unavailable("Stored Application dispatch is invalid."))?,
        None => {
            let existing = state
                .service
                .get_app_profile_direct(&realm)
                .await
                .map_err(|_| unavailable("Could not read the App."))?;
            let profile = match existing {
                Some(document) => document,
                None => {
                    let selection = match selection {
                        Some(selection) => selection,
                        None => match super::application_templates::find(db, &input.template_id)
                            .await
                        {
                            Ok(template) => template.selection,
                            Err((status, body)) => {
                                let detail = body.0["error"]
                                    .as_str()
                                    .unwrap_or("Application template lookup failed.");
                                if status.is_client_error()
                                    && record_unpublished_rejection(db, &operation, detail).await?
                                {
                                    if let Err(cleanup_error) =
                                        finish_creation_cleanup_asp(db, input.request_id, asp).await
                                    {
                                        tracing::warn!(?cleanup_error, %operation, "Application binding cleanup is pending");
                                    }
                                }
                                return Err((status, body));
                            }
                        },
                    };
                    // Persist ownership before publishing the Realm. A crash
                    // between publication and dispatch cannot release the slots.
                    let bind_result = {
                        let asp_owned = asp.clone();
                        let input_owned = input.clone();
                        let selection_owned = selection.clone();
                        spawn_asp(move || {
                            asp_owned.bind_application(&input_owned, &selection_owned)
                        })
                        .await
                    };
                    if let Err(cause) = bind_result {
                        let detail = cause.to_string();
                        if is_transient_store_error(&cause) {
                            let _ = sqlx::query(
                                "UPDATE asp_application_plan SET dispatch_error=?2 WHERE operation_id=?1",
                            )
                            .bind(&operation)
                            .bind(&detail)
                            .execute(db)
                            .await;
                            return Err(unavailable(&format!(
                                "Application operation {operation}: {detail}"
                            )));
                        }
                        if record_unpublished_rejection(db, &operation, &detail).await? {
                            if let Err(cleanup_error) =
                                finish_creation_cleanup_asp(db, input.request_id, asp).await
                            {
                                tracing::warn!(?cleanup_error, %operation, "Application binding cleanup is pending");
                            }
                        }
                        return Err(error(StatusCode::CONFLICT, detail));
                    }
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
                        selection: Some(selection),
                        display_name: Some(input.name),
                        application_template_id: Some(input.template_id.clone()),
                        ..Default::default()
                    };
                    let request = CreateRealmRequest {
                        realm: realm.clone(),
                        enabled: true,
                        credential: dummy_credential(),
                        expires_at: 0,
                    };
                    let outcome = state
                        .service
                        .create_realm_with_invite_direct(request, profile)
                        .await;
                    let (detail, rejected) = match outcome {
                        Ok((result, _)) if result.success => (None, false),
                        Ok((result, _)) => {
                            let message = result
                                .error_message
                                .unwrap_or_else(|| "Loran rejected application creation.".into());
                            let rejected = !is_transient_creation_message(&message);
                            (Some(message), rejected)
                        }
                        Err(status) => (
                            Some(status.message().to_owned()),
                            matches!(
                                status.code(),
                                tonic::Code::InvalidArgument
                                    | tonic::Code::FailedPrecondition
                                    | tonic::Code::ResourceExhausted
                            ),
                        ),
                    };
                    if let Some(detail) = detail {
                        if rejected && record_unpublished_rejection(db, &operation, &detail).await?
                        {
                            // The durable failure decision precedes releasing the ASP binding.
                            // If releasing fails, the background loop resumes it.
                            if let Err(error) =
                                finish_creation_cleanup_asp(db, input.request_id, asp).await
                            {
                                tracing::warn!(?error, %operation, "Application binding cleanup is pending");
                            }
                        } else {
                            sqlx::query(
                                "UPDATE asp_application_plan SET dispatch_error=?2 WHERE operation_id=?1",
                            )
                            .bind(&operation)
                            .bind(&detail)
                            .execute(db)
                            .await
                            .map_err(storage_error)?;
                        }
                        return Err(error(
                            if rejected {
                                StatusCode::CONFLICT
                            } else {
                                StatusCode::SERVICE_UNAVAILABLE
                            },
                            format!("Application operation {operation}: {detail}"),
                        ));
                    }
                    state
                        .service
                        .get_app_profile_direct(&realm)
                        .await
                        .map_err(|_| unavailable("Could not read the new App Profile."))?
                        .ok_or_else(|| {
                            unavailable("The App does not have a signed App Profile yet.")
                        })?
                }
            };
            let placements = {
                let asp_owned = asp.clone();
                let operation_id = input.request_id;
                let primary = input.service_id;
                let dependencies = input.dependency_services.clone();
                spawn_asp(move || {
                    asp_owned.application_placements(operation_id, primary, &dependencies)
                })
                .await
                .map_err(|cause| {
                    unavailable(&format!("Could not read bound Service placements: {cause}"))
                })?
            };
            let dispatch = DispatchApplication {
                operation_id: input.request_id,
                service_id: input.service_id,
                dependency_services: input.dependency_services,
                placements,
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
    let receipt = match send_dispatch(asp, &dispatch).await {
        Ok(receipt) => receipt,
        Err((status, _)) if status.is_server_error() => DeploymentReceipt {
            id: dispatch.operation_id,
            service_id: dispatch.service_id,
        },
        Err(error) => return Err(error),
    };
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

async fn record_unpublished_rejection(
    db: &sqlx::SqlitePool,
    operation: &str,
    detail: &str,
) -> Result<bool, ApiError> {
    let mut tx = db.begin().await.map_err(storage_error)?;
    let changed = sqlx::query(
        "UPDATE asp_application_dispatch SET retryable=0
         WHERE operation_id=?1 AND queued=0 AND dispatch IS NULL
           AND NOT EXISTS (
               SELECT 1 FROM realm r WHERE r.name=asp_application_dispatch.realm AND r.status='active'
           )
           AND NOT EXISTS (SELECT 1 FROM realm_profile p WHERE p.realm=asp_application_dispatch.realm)",
    )
    .bind(operation)
    .execute(&mut *tx)
    .await
    .map_err(storage_error)?;
    if changed.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO asp_application_plan(operation_id, creation_failure) VALUES (?1, ?2)
         ON CONFLICT(operation_id) DO UPDATE SET creation_failure=excluded.creation_failure",
    )
    .bind(operation)
    .bind(detail)
    .execute(&mut *tx)
    .await
    .map_err(storage_error)?;
    tx.commit().await.map_err(storage_error)?;
    Ok(true)
}

async fn finish_creation_cleanup_asp(
    db: &sqlx::SqlitePool,
    operation: Uuid,
    asp: &actr_service_provider::server::Server,
) -> Result<(), ApiError> {
    let asp_owned = asp.clone();
    spawn_asp(move || asp_owned.cancel_application(operation))
        .await
        .map_err(|cause| unavailable(&cause.to_string()))?;
    sqlx::query("UPDATE asp_application_plan SET canceled=1 WHERE operation_id=?1")
        .bind(operation.to_string())
        .execute(db)
        .await
        .map_err(storage_error)?;
    Ok(())
}

#[cfg(test)]
async fn finish_creation_cleanup(
    db: &sqlx::SqlitePool,
    operation: Uuid,
    release: impl FnOnce(Uuid) -> anyhow::Result<()>,
) -> Result<(), ApiError> {
    release(operation).map_err(|cause| unavailable(&cause.to_string()))?;
    sqlx::query("UPDATE asp_application_plan SET canceled=1 WHERE operation_id=?1")
        .bind(operation.to_string())
        .execute(db)
        .await
        .map_err(storage_error)?;
    Ok(())
}

pub(super) async fn cancel_application(
    State(state): State<Arc<AdminApiState>>,
    Path(operation_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    if !state.realm_writes_enabled {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Application changes are disabled on this node.",
        ));
    }
    let asp = hosted_asp(&state)?.clone();
    let _create = CREATE_APPLICATION.lock().await;
    let lock = dispatch_lock(operation_id);
    let _send = lock.lock().await;
    let db = get_database().get_pool();
    let operation = operation_id.to_string();
    let queued: Option<bool> =
        sqlx::query_scalar("SELECT queued FROM asp_application_dispatch WHERE operation_id=?1")
            .bind(&operation)
            .fetch_optional(db)
            .await
            .map_err(storage_error)?;
    match queued {
        None => {
            return Err(error(
                StatusCode::NOT_FOUND,
                "Application operation not found.",
            ));
        }
        Some(true) => {
            return Err(error(
                StatusCode::CONFLICT,
                "Application deployment has already been queued.",
            ));
        }
        Some(false) => {}
    }
    spawn_asp(move || asp.cancel_application(operation_id))
        .await
        .map_err(|cause| error(StatusCode::CONFLICT, cause.to_string()))?;
    let mut tx = db.begin().await.map_err(storage_error)?;
    sqlx::query("UPDATE asp_application_dispatch SET retryable=0 WHERE operation_id=?1")
        .bind(&operation)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;
    sqlx::query(
        "INSERT INTO asp_application_plan(operation_id, canceled) VALUES (?1, 1)
         ON CONFLICT(operation_id) DO UPDATE SET canceled=1, dispatch_error=NULL",
    )
    .bind(&operation)
    .execute(&mut *tx)
    .await
    .map_err(storage_error)?;
    tx.commit().await.map_err(storage_error)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn send_dispatch(
    asp: &actr_service_provider::server::Server,
    dispatch: &DispatchApplication,
) -> Result<DeploymentReceipt, ApiError> {
    let lock = dispatch_lock(dispatch.operation_id);
    let _guard = lock.lock().await;
    let db = get_database().get_pool();
    let operation = dispatch.operation_id.to_string();
    let (queued, active, canceled): (bool, bool, bool) = sqlx::query_as(
        "SELECT d.queued, EXISTS(
             SELECT 1 FROM realm r WHERE r.name=d.realm AND r.status='active'
         ), COALESCE(p.canceled, 0)
         FROM asp_application_dispatch d
         LEFT JOIN asp_application_plan p ON p.operation_id=d.operation_id
         WHERE d.operation_id=?1",
    )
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
    if canceled {
        return Err(error(
            StatusCode::CONFLICT,
            "Application deployment was canceled.",
        ));
    }
    if !active {
        return Err(error(StatusCode::CONFLICT, "The App is not active."));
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
            let mut tx = db.begin().await.map_err(storage_error)?;
            sqlx::query("UPDATE asp_application_dispatch SET retryable=?2 WHERE operation_id=?1")
                .bind(&operation)
                .bind(status.is_server_error())
                .execute(&mut *tx)
                .await
                .map_err(storage_error)?;
            sqlx::query(
                "INSERT INTO asp_application_plan(operation_id, dispatch_error, last_attempt)
                 VALUES (?1, ?2, unixepoch())
                 ON CONFLICT(operation_id) DO UPDATE SET
                     dispatch_error=excluded.dispatch_error, last_attempt=excluded.last_attempt",
            )
            .bind(&operation)
            .bind(&message)
            .execute(&mut *tx)
            .await
            .map_err(storage_error)?;
            tx.commit().await.map_err(storage_error)?;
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
            "SELECT d.dispatch FROM asp_application_dispatch d
             JOIN realm r ON r.name=d.realm AND r.status='active'
             LEFT JOIN asp_application_plan p ON p.operation_id=d.operation_id
             WHERE d.dispatch IS NOT NULL AND d.queued=0 AND d.retryable=1
             ORDER BY COALESCE(p.last_attempt, 0), d.rowid LIMIT 8",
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

        let cleanup = sqlx::query_scalar::<_, String>(
            "SELECT operation_id FROM asp_application_plan
             WHERE creation_failure IS NOT NULL AND canceled=0
             ORDER BY last_attempt, rowid LIMIT 8",
        )
        .fetch_all(get_database().get_pool())
        .await;
        if let Ok(cleanup) = cleanup {
            for raw_id in cleanup {
                let Ok(id) = raw_id.parse() else { continue };
                if let Err(error) =
                    finish_creation_cleanup_asp(get_database().get_pool(), id, asp).await
                {
                    let _ = sqlx::query("UPDATE asp_application_plan SET last_attempt=unixepoch() WHERE operation_id=?1")
                        .bind(raw_id)
                        .execute(get_database().get_pool())
                        .await;
                    tracing::warn!(?error, operation=%id, "Application binding cleanup is pending");
                }
            }
        }

        // A restart can leave a reservation behind before its signed Profile
        // is copied into the outbox. Resume creation through the same operation.
        let reservations = sqlx::query_as::<_, (String, String)>(
            "SELECT d.operation_id, d.fingerprint FROM asp_application_dispatch d
             LEFT JOIN asp_application_plan p ON p.operation_id=d.operation_id
             WHERE d.dispatch IS NULL AND d.retryable=1
             ORDER BY COALESCE(p.last_attempt, 0), d.rowid LIMIT 8",
        )
        .fetch_all(get_database().get_pool())
        .await;
        if let Ok(reservations) = reservations {
            for (operation, fingerprint) in reservations {
                let updated = sqlx::query(
                    "INSERT INTO asp_application_plan(operation_id, last_attempt)
                     VALUES (?1, unixepoch())
                     ON CONFLICT(operation_id) DO UPDATE SET last_attempt=excluded.last_attempt",
                )
                .bind(&operation)
                .execute(get_database().get_pool())
                .await;
                if let Err(error) = updated {
                    tracing::warn!(%error, %operation, "could not record Application retry");
                    continue;
                }
                match serde_json::from_str::<CreatePublishedApplication>(&fingerprint) {
                    Ok(input) => {
                        if let Err(error) =
                            create_application(State(Arc::clone(&state)), Json(input)).await
                        {
                            tracing::warn!(?error, %operation, "Application creation retry failed");
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, %operation, "stored Application reservation is malformed");
                        let _ = record_unpublished_rejection(
                            get_database().get_pool(),
                            &operation,
                            "Stored Application creation request is invalid.",
                        )
                        .await;
                    }
                }
            }
        }
    }
}

#[derive(serde::Deserialize)]
pub(super) struct ServiceRecoveryRequest {
    request_id: Uuid,
}

pub(super) async fn retry_managed_service(
    State(state): State<Arc<AdminApiState>>,
    Path(id): Path<Uuid>,
    Json(input): Json<ServiceRecoveryRequest>,
) -> Result<(StatusCode, Json<DeploymentReceipt>), ApiError> {
    if !state.realm_writes_enabled {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Application changes are disabled on this node.",
        ));
    }
    let asp = hosted_asp(&state)?.clone();
    let receipt =
        tokio::task::spawn_blocking(move || asp.retry_managed_service(id, input.request_id))
            .await
            .map_err(|cause| unavailable(&cause.to_string()))?
            .map_err(|cause| {
                let (status, message) = cause.into_parts();
                error(status, message)
            })?;
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

pub(super) async fn restart_managed_service(
    State(state): State<Arc<AdminApiState>>,
    Path(id): Path<Uuid>,
    Json(input): Json<ServiceRecoveryRequest>,
) -> Result<(StatusCode, Json<DeploymentReceipt>), ApiError> {
    if !state.realm_writes_enabled {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Application changes are disabled on this node.",
        ));
    }
    let asp = hosted_asp(&state)?.clone();
    let receipt =
        tokio::task::spawn_blocking(move || asp.restart_managed_service(id, input.request_id))
            .await
            .map_err(|cause| unavailable(&cause.to_string()))?
            .map_err(|cause| {
                let (status, message) = cause.into_parts();
                error(status, message)
            })?;
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

pub(super) async fn cancel_managed_service(
    State(state): State<Arc<AdminApiState>>,
    Path(id): Path<Uuid>,
    Json(input): Json<ServiceRecoveryRequest>,
) -> Result<(StatusCode, Json<DeploymentReceipt>), ApiError> {
    if !state.realm_writes_enabled {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Application changes are disabled on this node.",
        ));
    }
    let asp = hosted_asp(&state)?.clone();
    let receipt =
        tokio::task::spawn_blocking(move || asp.cancel_service_deployment(id, input.request_id))
            .await
            .map_err(|cause| unavailable(&cause.to_string()))?
            .map_err(|cause| {
                let (status, message) = cause.into_parts();
                error(status, message)
            })?;
    Ok((StatusCode::ACCEPTED, Json(receipt)))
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
    let asp = hosted_asp(&state)?.clone();
    let invite = tokio::task::spawn_blocking(move || asp.owner_invitation(id))
        .await
        .map_err(|cause| unavailable(&cause.to_string()))?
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
    let Some(profile) = key.profile else {
        return Err(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The release Publisher has no accepted Publisher Profile.",
        ));
    };
    let profile: actr_protocol::PublisherProfile =
        serde_json::from_value(profile).map_err(|_| {
            error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "The release Publisher Profile is invalid.",
            )
        })?;
    profile
        .verify(&manifest.actr.publisher, chrono::Utc::now())
        .map_err(|_| {
            error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "The release Publisher Profile is no longer valid.",
            )
        })?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use platform::storage::db::Database;

    #[tokio::test]
    async fn unpublished_rejection_fences_creation_before_retryable_binding_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let database = Database::new(dir.path()).await.unwrap();
        let db = database.get_pool();
        let operation = Uuid::new_v4();
        let realm = "test@example.com";
        sqlx::query("INSERT INTO asp_application_dispatch(operation_id,fingerprint,realm) VALUES (?1,'request',?2)")
            .bind(operation.to_string())
            .bind(realm)
            .execute(db)
            .await
            .unwrap();

        sqlx::query("INSERT INTO realm(name,created_at) VALUES (?1,1)")
            .bind(realm)
            .execute(db)
            .await
            .unwrap();
        assert!(
            !record_unpublished_rejection(db, &operation.to_string(), "not accepted")
                .await
                .unwrap()
        );
        sqlx::query("DELETE FROM realm WHERE name=?1")
            .bind(realm)
            .execute(db)
            .await
            .unwrap();
        assert!(
            record_unpublished_rejection(db, &operation.to_string(), "Realm limit")
                .await
                .unwrap()
        );

        assert!(
            finish_creation_cleanup(db, operation, |_| anyhow::bail!("ASP unavailable"))
                .await
                .is_err()
        );
        let (retryable, canceled, reason): (bool, bool, String) = sqlx::query_as(
            "SELECT d.retryable,p.canceled,p.creation_failure
             FROM asp_application_dispatch d JOIN asp_application_plan p USING(operation_id)",
        )
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!(
            (retryable, canceled, reason.as_str()),
            (false, false, "Realm limit")
        );

        finish_creation_cleanup(db, operation, |id| {
            assert_eq!(id, operation);
            Ok(())
        })
        .await
        .unwrap();
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT canceled FROM asp_application_plan")
                .fetch_one(db)
                .await
                .unwrap()
        );
    }
}
