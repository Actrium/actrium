use std::{
    sync::{Arc, Weak},
    time::Duration,
};

use actr_protocol::{
    app_profile::{AppPackageSelection, MembershipMode},
    realm_membership::{MembershipRequest, client_key_id},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use issuer::app_profile::{
    ConnectionOverrides, ObservabilityOverrides, ProfileChange, ProviderEndpoints,
};
use loran_sdk::control::CreateRealmRequest;

use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use loran_asp::protocol::{
    Artifact, CreatePublishedApplication, DeploymentReceipt, DispatchApplication,
    InlineApplication, ManagedInventory, PendingApplicationDeployment, PreparePublished,
    PreparedService, PublishedRelease, StartPublished,
};
use loran_publisher_registry::{PublisherRegistryManager, manager::PackageSigningKey};
use platform::storage::db::get_database;
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    AdminApiState,
    app_members::{self, managed_owner},
    dummy_credential,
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

pub(super) fn hosted_asp(state: &AdminApiState) -> Result<&loran_asp::server::Server, ApiError> {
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

#[derive(serde::Deserialize)]
pub(super) struct ProfileQuery {
    service_digest: String,
    publisher_id: Option<Uuid>,
}

pub(super) async fn package_profile(
    State(state): State<Arc<AdminApiState>>,
    axum::extract::Query(query): axum::extract::Query<ProfileQuery>,
) -> Result<Response, ApiError> {
    let asp = hosted_asp(&state)?;
    let profile = match query.publisher_id {
        Some(id) => asp
            .external_service_profile(&query.service_digest, id)
            .await
            .map_err(|cause| {
                let (status, message) = cause.into_parts();
                error(status, message)
            })?,
        None => {
            package_store(&state)?
                .local_profile(query.service_digest)
                .await?
        }
    };
    Ok(Json(profile).into_response())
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
    if input.publisher_id.is_none() {
        package_store(&state)?;
    }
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
    loran_asp::store::is_transient_error(error)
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

fn validate_managed_connections(
    overrides: Option<&ConnectionOverrides>,
    endpoints: &ProviderEndpoints,
) -> Result<(), ApiError> {
    if let Some(overrides) = overrides {
        overrides
            .validate()
            .map_err(|message| error(StatusCode::BAD_REQUEST, message))?;
        if overrides
            .issuer_url
            .as_ref()
            .is_some_and(|url| url != &endpoints.issuer_url)
        {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "Managed applications require the canonical current Issuer URL. Issuer aliases and external Authorities are not supported.",
            ));
        }
    }
    Ok(())
}

fn validate_managed_observability(
    overrides: Option<&ObservabilityOverrides>,
    endpoints: &ProviderEndpoints,
) -> Result<(), ApiError> {
    let default_overrides = ObservabilityOverrides::default();
    overrides
        .unwrap_or(&default_overrides)
        .resolve(&endpoints.observability_defaults)
        .map(|_| ())
        .map_err(|message| error(StatusCode::BAD_REQUEST, message))
}

/// Return the first published bytes, including when publication raced a later
/// Profile update. Legacy operations without a plan are snapshotted once.
async fn freeze_application_profile(
    db: &sqlx::SqlitePool,
    operation: &str,
    document: &str,
) -> Result<String, ApiError> {
    sqlx::query_scalar(
        "INSERT INTO asp_application_plan(operation_id, signed_profile) VALUES (?1, ?2)
         ON CONFLICT(operation_id) DO UPDATE SET
         signed_profile=COALESCE(asp_application_plan.signed_profile, excluded.signed_profile)
         RETURNING signed_profile",
    )
    .bind(operation)
    .bind(document)
    .fetch_one(db)
    .await
    .map_err(storage_error)
}

#[derive(sqlx::FromRow)]
struct StoredApplicationPlan {
    fingerprint: String,
    realm: String,
    dispatch: Option<String>,
    selection: Option<String>,
    creation_endpoints: Option<String>,
    signed_profile: Option<String>,
    canceled: bool,
    creation_failure: Option<String>,
    managed_owner: bool,
}

async fn stored_application_plan(
    db: &sqlx::SqlitePool,
    operation: &str,
) -> Result<Option<StoredApplicationPlan>, ApiError> {
    sqlx::query_as(
        "SELECT d.fingerprint, d.realm, COALESCE(d.dispatch, o.staged_dispatch) AS dispatch,
                p.selection, p.creation_endpoints, p.signed_profile,
                COALESCE(p.canceled, 0) AS canceled, p.creation_failure,
                o.operation_id IS NOT NULL AS managed_owner
         FROM asp_application_dispatch d
         LEFT JOIN asp_application_plan p ON p.operation_id = d.operation_id
         LEFT JOIN asp_application_owner o ON o.operation_id = d.operation_id
         WHERE d.operation_id = ?1",
    )
    .bind(operation)
    .fetch_optional(db)
    .await
    .map_err(storage_error)
}

// Persist only resolved Service IDs. ASP checks the original inline request's
// keyed digest, which covers the configuration and its secret values.
fn application_fingerprint(input: &CreatePublishedApplication) -> Result<String, ApiError> {
    serde_json::to_string(input)
        .map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid Application request."))
}

async fn persist_application_plan(
    db: &sqlx::SqlitePool,
    input: &CreatePublishedApplication,
    realm: &str,
    selection: &AppPackageSelection,
    endpoints: &ProviderEndpoints,
    owner_key: Option<[u8; 32]>,
) -> Result<(), ApiError> {
    let operation = input.request_id.to_string();
    let mut tx = db.begin().await.map_err(storage_error)?;
    sqlx::query(
        "INSERT INTO asp_application_dispatch(operation_id, fingerprint, realm) VALUES (?1,?2,?3)",
    )
    .bind(&operation)
    .bind(application_fingerprint(input)?)
    .bind(realm)
    .execute(&mut *tx)
    .await
    .map_err(storage_error)?;
    sqlx::query(
        "INSERT INTO asp_application_plan(operation_id, selection, creation_endpoints) VALUES (?1, ?2, ?3)",
    )
    .bind(&operation)
    .bind(
        serde_json::to_string(selection)
            .map_err(|_| unavailable("Could not serialize the Application selection."))?,
    )
    .bind(serde_json::to_string(endpoints)
        .map_err(|_| unavailable("Could not serialize Application endpoints."))?)
    .execute(&mut *tx)
    .await
    .map_err(storage_error)?;
    if let Some(key) = owner_key {
        sqlx::query(
            "INSERT INTO asp_application_owner(operation_id,public_key,key_id) VALUES (?1,?2,?3)",
        )
        .bind(&operation)
        .bind(key.as_slice())
        .bind(client_key_id(&key))
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;
    }
    tx.commit().await.map_err(storage_error)
}

fn validate_application_replay(
    saved: &StoredApplicationPlan,
    fingerprint: &str,
    realm: &str,
) -> Result<(), ApiError> {
    if saved.fingerprint != fingerprint || saved.realm != realm {
        return Err(error(
            StatusCode::CONFLICT,
            "Operation ID was used for a different Application.",
        ));
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
pub(super) enum ApplicationRequest {
    Prepared(CreatePublishedApplication),
    Inline(InlineApplication),
}

pub(super) async fn create_application(
    State(state): State<Arc<AdminApiState>>,
    Json(request): Json<ApplicationRequest>,
) -> Result<Response, ApiError> {
    if !state.realm_writes_enabled {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Application changes are disabled on this node.",
        ));
    }
    let asp = hosted_asp(&state)?;
    let (mut input, inline) = match request {
        ApplicationRequest::Prepared(input) => (input, None),
        ApplicationRequest::Inline(request) => {
            actr_protocol::app_profile::check_application_template_id(&request.template_id)
                .map_err(|message| error(StatusCode::BAD_REQUEST, message))?;
            let fingerprint = asp
                .inline_fingerprint(&request)
                .map_err(|_| unavailable("Inline Service configuration is unavailable."))?;
            let snapshot = request
                .snapshot_id
                .unwrap_or_else(|| request.template_id.clone());
            if snapshot != request.template_id
                && snapshot != format!("console-{}", request.request_id.simple())
            {
                return Err(error(
                    StatusCode::BAD_REQUEST,
                    "Invalid application template snapshot.",
                ));
            }
            let input = CreatePublishedApplication {
                request_id: request.request_id,
                template_id: request.template_id,
                name: request.name,
                service_id: Uuid::nil(),
                dependency_services: Default::default(),
                open: request.open,
                owner_device_public_key: Some(request.owner_device_public_key),
                owner_device_signature: request.owner_device_signature,
                use_afp_owner: false,
                connection_overrides: request.connection_overrides,
                observability: request.observability,
            };
            (input, Some((snapshot, request.services, fingerprint)))
        }
    };
    if input.name.trim().is_empty()
        || input.name.len() > 128
        || input.name.chars().any(char::is_control)
    {
        return Err(error(StatusCode::BAD_REQUEST, "Invalid application name."));
    }
    if let Some(overrides) = &input.connection_overrides {
        overrides
            .validate()
            .map_err(|message| error(StatusCode::BAD_REQUEST, message))?;
    }
    if let Some(observability) = &input.observability {
        observability
            .validate()
            .map_err(|message| error(StatusCode::BAD_REQUEST, message))?;
    }
    let db = get_database().get_pool();
    let operation = input.request_id.to_string();
    let guard = CREATE_APPLICATION.lock().await;
    let existing = stored_application_plan(db, &operation).await?;
    let realm = format!("app-{}@{}", input.request_id.simple(), asp.provider());
    if input.use_afp_owner && (input.open || input.owner_device_public_key.is_some()) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "AFP Owner bootstrap requires an invite-only application without a device key.",
        ));
    }
    if existing.is_none()
        && !input.open
        && !input.use_afp_owner
        && input.owner_device_public_key.is_none()
    {
        return Err(error(
            StatusCode::CONFLICT,
            "Invite-only hosting requires the creating Owner device or AFP Owner bootstrap.",
        ));
    }
    // A Console-created open application still has a bound Owner. Only its
    // Services use Open Join. Preserve legacy prepared dispatches on replay.
    let managed_owner = existing.as_ref().map_or(
        input.owner_device_public_key.is_some() || input.use_afp_owner,
        |plan| plan.managed_owner,
    );
    let agent_redeems_invite = managed_owner && !input.open;
    // Validate the device before reserving anything. Only Console's Open
    // path registers directly. Prepared Open apps without a device and
    // invite-only deployments retain their respective bootstrap flows.
    let owner_key = if managed_owner
        && (existing.is_none() || (input.open && input.owner_device_public_key.is_some()))
    {
        Some(
            managed_owner::public_key(&state, &realm, input.owner_device_public_key.as_deref())
                .await
                .map_err(owner_error)?,
        )
    } else {
        None
    };
    let direct_owner = match (
        input.open,
        owner_key.as_ref(),
        input.owner_device_signature.as_deref(),
    ) {
        (true, Some(key), Some(proof)) => Some(
            platform::realm::membership::OpenOwner::verify(&realm, &input.template_id, key, proof)
                .map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid Open Owner proof."))?,
        ),
        (true, Some(_), None) => {
            return Err(error(StatusCode::BAD_REQUEST, "Missing Open Owner proof."));
        }
        (_, _, Some(_)) => {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "Unexpected Open Owner proof.",
            ));
        }
        _ => None,
    };
    let (dispatch, selection, creation_endpoints, signed_profile) = match existing {
        Some(saved) => {
            if let Some((_, _, hash)) = inline {
                let bindings = asp
                    .inline_bindings(input.request_id, hash)
                    .await
                    .map_err(|cause| error(StatusCode::CONFLICT, cause.into_parts().1))?
                    .ok_or_else(|| {
                        error(StatusCode::CONFLICT, "Application request already exists.")
                    })?;
                input.service_id = bindings.service_id;
                input.dependency_services = bindings.dependency_services;
            }
            validate_application_replay(&saved, &application_fingerprint(&input)?, &realm)?;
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
            let endpoints = saved
                .creation_endpoints
                .map(|json| serde_json::from_str::<ProviderEndpoints>(&json))
                .transpose()
                .map_err(|_| unavailable("Stored Application endpoints are invalid."))?;
            // Validate against the frozen issuer, never a subsequently changed
            // advertised default. Legacy requests had no overrides/snapshot.
            if let Some(endpoints) = &endpoints {
                validate_managed_connections(input.connection_overrides.as_ref(), endpoints)?;
                validate_managed_observability(input.observability.as_ref(), endpoints)?;
            }
            (saved.dispatch, selection, endpoints, saved.signed_profile)
        }
        None => {
            let inline_hash = inline.as_ref().map(|(_, _, hash)| hash.clone());
            let mut prepared_reserved = false;
            let result: Result<_, ApiError> = async {
                let endpoints = state
                    .creation_endpoints
                    .clone()
                    .ok_or_else(|| unavailable("Managed Profile signing is unavailable."))?;
                validate_managed_connections(input.connection_overrides.as_ref(), &endpoints)?;
                validate_managed_observability(input.observability.as_ref(), &endpoints)?;
                let snapshot = inline.as_ref().map_or(&input.template_id, |(id, _, _)| id);
                let template = super::application_templates::find(db, snapshot).await?;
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

                // Registration is not a permanent grant. Re-check Publisher trust
                // before admitting a new snapshot, including non-Console callers.
                for package in template
                    .selection
                    .packages
                    .values()
                    .filter(|p| p.href.contains(loran_asp::protocol::prepositioned::PREFIX))
                {
                    let artifact = asp
                        .registered_artifact(package.href.clone(), package.sha256.clone())
                        .await
                        .map_err(|_| error(StatusCode::CONFLICT, "Local package unavailable"))?;
                    let key = super::package_upload::registry_key(asp.provider(), &artifact.key_id)
                        .await?;
                    if STANDARD.encode(key.as_bytes()) != artifact.public_key {
                        return Err(error(StatusCode::CONFLICT, "Local Publisher key changed"));
                    }
                }
                if let Some((_, specs, hash)) = inline {
                    // All Admin checks precede placement. ASP validates the full graph
                    // and reserves all inline Services in a single transaction.
                    let bindings = asp
                        .reserve_inline(input.request_id, hash, &template.selection, specs)
                        .await
                        .map_err(|cause| {
                            let (status, message) = cause.into_parts();
                            error(status, message)
                        })?;
                    input.service_id = bindings.service_id;
                    input.dependency_services = bindings.dependency_services;
                } else {
                    let asp_owned = asp.clone();
                    let input_owned = input.clone();
                    let selection_owned = template.selection.clone();
                    spawn_asp(move || {
                        asp_owned.reserve_application(&input_owned, &selection_owned)
                    })
                    .await
                    .map_err(|cause| {
                        if is_transient_store_error(&cause) {
                            unavailable("ASP storage is temporarily unavailable.")
                        } else {
                            error(StatusCode::CONFLICT, cause.to_string())
                        }
                    })?;
                    prepared_reserved = true;
                }
                persist_application_plan(
                    db,
                    &input,
                    &realm,
                    &template.selection,
                    &endpoints,
                    owner_key,
                )
                .await?;
                Ok((template.selection, endpoints))
            }
            .await;
            if result.is_err() && (inline_hash.is_some() || prepared_reserved) {
                let asp = asp.clone();
                let request_id = input.request_id;
                // Dropping a provisional lease is retryable. Explicit cancellation
                // would permanently fence this request ID, even after a DB outage.
                if let Err(cause) = spawn_asp(move || match inline_hash {
                    Some(hash) => asp.release_inline(request_id, &hash),
                    None => asp.cancel_application(request_id),
                })
                .await
                {
                    tracing::warn!(%cause, %operation, "Could not release the Application reservation");
                }
            }
            let (selection, endpoints) = result?;
            (None, Some(selection), Some(endpoints), None)
        }
    };
    let dispatch = match dispatch {
        Some(body) => serde_json::from_str::<DispatchApplication>(&body)
            .map_err(|_| unavailable("Stored Application dispatch is invalid."))?,
        None => {
            let existing = match signed_profile {
                Some(document) => Some(document),
                None => state
                    .service
                    .get_app_profile_direct(&realm)
                    .await
                    .map_err(|_| unavailable("Could not read the App."))?,
            };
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
                    // Old unfinished operations did not capture endpoints. Freeze
                    // once at their first upgraded replay, before binding/signing.
                    let endpoints = match creation_endpoints {
                        Some(endpoints) => endpoints,
                        None => {
                            let endpoints = state.creation_endpoints.clone().ok_or_else(|| {
                                unavailable("Managed Profile signing is unavailable.")
                            })?;
                            validate_managed_connections(
                                input.connection_overrides.as_ref(),
                                &endpoints,
                            )?;
                            validate_managed_observability(
                                input.observability.as_ref(),
                                &endpoints,
                            )?;
                            sqlx::query(
                                "INSERT INTO asp_application_plan(operation_id, selection, creation_endpoints)
                                 VALUES (?1, ?2, ?3) ON CONFLICT(operation_id) DO UPDATE SET
                                 selection=COALESCE(asp_application_plan.selection, excluded.selection),
                                 creation_endpoints=COALESCE(asp_application_plan.creation_endpoints, excluded.creation_endpoints)",
                            )
                            .bind(&operation)
                            .bind(serde_json::to_string(&selection).map_err(|_| unavailable("Invalid selection."))?)
                            .bind(serde_json::to_string(&endpoints).map_err(|_| unavailable("Invalid endpoints."))?)
                            .execute(db).await.map_err(storage_error)?;
                            endpoints
                        }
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
                        connection_overrides: input
                            .connection_overrides
                            .clone()
                            .unwrap_or_default(),
                        observability: input.observability.clone().unwrap_or_default(),
                        creation_endpoints: Some(endpoints),
                        ..Default::default()
                    };
                    let request = CreateRealmRequest {
                        realm: realm.clone(),
                        enabled: true,
                        credential: dummy_credential(),
                        expires_at: 0,
                    };
                    let outcome = if let Some(owner) = direct_owner {
                        state
                            .service
                            .create_open_realm_with_owner(request, profile, owner)
                            .await
                    } else if managed_owner {
                        state
                            .service
                            .create_realm_for_owner_bootstrap(request, profile)
                            .await
                    } else {
                        state
                            .service
                            .create_realm_with_invite_direct(request, profile)
                            .await
                    };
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
            // Also backfill a legacy already-published operation. New Profiles
            // are frozen atomically in AppProfileRecord's publication transaction.
            let profile = freeze_application_profile(db, &operation, &profile).await?;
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
                agent_redeems_invite,
            };
            let body = serde_json::to_string(&dispatch)
                .map_err(|_| unavailable("Could not serialize Application dispatch."))?;
            let statement = if managed_owner {
                "UPDATE asp_application_owner SET staged_dispatch=?2 WHERE operation_id=?1"
            } else {
                "UPDATE asp_application_dispatch SET dispatch=?2 WHERE operation_id=?1"
            };
            sqlx::query(statement)
                .bind(&operation)
                .bind(body)
                .execute(db)
                .await
                .map_err(storage_error)?;
            dispatch
        }
    };
    let dispatch = if managed_owner {
        let receipt = managed_owner::creation_receipt(&state, input.request_id)
            .await
            .map_err(owner_error)?;
        if receipt.authorized {
            dispatch
        } else if input.owner_device_public_key.is_some() {
            return Ok((
                StatusCode::ACCEPTED,
                [(header::CACHE_CONTROL, "no-store")],
                Json(json!({
                    "id": dispatch.operation_id,
                    "service_id": dispatch.service_id,
                    "dependency_services": dispatch.dependency_services,
                    "template_id": input.template_id,
                    "app_id": receipt.app_id,
                    "status": "awaiting_owner",
                    "owner_invite": receipt.owner_invite,
                    "managed_plan": receipt.managed_plan,
                })),
            )
                .into_response());
        } else {
            managed_owner::authorize_local(&state, input.request_id, receipt)
                .await
                .map_err(owner_error)?
        }
    } else {
        dispatch
    };
    drop(guard);
    dispatch_receipt(asp, &dispatch).await
}

pub(super) async fn expired_service_invites(
    State(state): State<Arc<AdminApiState>>,
) -> Result<Response, ApiError> {
    if !state.realm_writes_enabled {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Application changes are disabled on this node.",
        ));
    }
    hosted_asp(&state)?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(
            managed_owner::expired_invites(false)
                .await
                .map_err(owner_error)?,
        ),
    )
        .into_response())
}

fn owner_error(app_members::Error(status, message): app_members::Error) -> ApiError {
    error(status, message)
}

pub(super) async fn authorize_application(
    State(state): State<Arc<AdminApiState>>,
    Path(operation): Path<Uuid>,
    body: Bytes,
) -> Result<Response, ApiError> {
    if !state.realm_writes_enabled {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Application changes are disabled on this node.",
        ));
    }
    let asp = hosted_asp(&state)?;
    let proof = MembershipRequest::parse(&body)
        .map_err(|_| error(StatusCode::BAD_REQUEST, "Invalid signed Owner request."))?;
    let guard = CREATE_APPLICATION.lock().await;
    let dispatch = managed_owner::authorize(&state, operation, proof)
        .await
        .map_err(owner_error)?;
    drop(guard);
    dispatch_receipt(asp, &dispatch).await
}

async fn dispatch_receipt(
    asp: &loran_asp::server::Server,
    dispatch: &DispatchApplication,
) -> Result<Response, ApiError> {
    let receipt = match send_dispatch(asp, dispatch).await {
        Ok(receipt) => receipt,
        Err((status, _)) if status.is_server_error() => DeploymentReceipt {
            id: dispatch.operation_id,
            service_id: dispatch.service_id,
        },
        Err(error) => return Err(error),
    };
    let mut body = json!(receipt);
    body["dependency_services"] = json!(dispatch.dependency_services);
    Ok((StatusCode::ACCEPTED, Json(body)).into_response())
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
    asp: &loran_asp::server::Server,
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
    record_application_cancellation(db, &operation).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn record_application_cancellation(
    db: &sqlx::SqlitePool,
    operation: &str,
) -> Result<(), ApiError> {
    let mut tx = db.begin().await.map_err(storage_error)?;
    sqlx::query("UPDATE asp_application_dispatch SET retryable=0 WHERE operation_id=?1")
        .bind(operation)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;
    sqlx::query(
        "INSERT INTO asp_application_plan(operation_id, canceled) VALUES (?1, 1)
         ON CONFLICT(operation_id) DO UPDATE SET canceled=1, dispatch_error=NULL",
    )
    .bind(operation)
    .execute(&mut *tx)
    .await
    .map_err(storage_error)?;
    sqlx::query(
        "UPDATE asp_service_invite SET revoked=1,code_delivery=NULL WHERE application_operation=?1",
    )
    .bind(operation)
    .execute(&mut *tx)
    .await
    .map_err(storage_error)?;
    sqlx::query(
        "UPDATE realm_invite SET revoked_at=unixepoch()
         WHERE used_at IS NULL AND revoked_at IS NULL AND (realm,invite_id) = (
             SELECT d.realm,o.invite_id FROM asp_application_owner o
             JOIN asp_application_dispatch d USING(operation_id) WHERE o.operation_id=?1
         )",
    )
    .bind(operation)
    .execute(&mut *tx)
    .await
    .map_err(storage_error)?;
    sqlx::query("UPDATE asp_application_owner SET invite_delivery=NULL WHERE operation_id=?1")
        .bind(operation)
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;
    tx.commit().await.map_err(storage_error)?;
    Ok(())
}

async fn send_dispatch(
    asp: &loran_asp::server::Server,
    dispatch: &DispatchApplication,
) -> Result<DeploymentReceipt, ApiError> {
    let lock = dispatch_lock(dispatch.operation_id);
    let _guard = lock.lock().await;
    let db = get_database().get_pool();
    let operation = dispatch.operation_id.to_string();
    let (queued, active, canceled, authorized): (bool, bool, bool, Option<bool>) = sqlx::query_as(
        "SELECT d.queued, EXISTS(
             SELECT 1 FROM realm r WHERE r.name=d.realm AND r.status='active'
         ), COALESCE(p.canceled, 0), o.authorized
         FROM asp_application_dispatch d
         LEFT JOIN asp_application_plan p ON p.operation_id=d.operation_id
         LEFT JOIN asp_application_owner o ON o.operation_id=d.operation_id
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
    let requires_owner = dispatch.agent_redeems_invite || authorized.is_some();
    if requires_owner && authorized != Some(true) {
        return Err(error(
            StatusCode::CONFLICT,
            "Application is awaiting Owner authorization.",
        ));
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
        if state.realm_writes_enabled && state.app_management.is_some() {
            if let Err(error) = managed_owner::refresh_local(&state).await {
                tracing::debug!(status=?error.0, "Could not refresh AFP-owned actr invitations");
            }
        }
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
                        if let Err(error) = create_application(
                            State(Arc::clone(&state)),
                            Json(ApplicationRequest::Prepared(input)),
                        )
                        .await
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

    fn endpoints() -> ProviderEndpoints {
        serde_json::from_value(json!({
            "provider_id":"provider.example",
            "issuer_url":"https://provider.example/issuer",
            "signaling":[], "ice":[], "apps_base":"https://provider.example/actr/apps/"
        }))
        .unwrap()
    }

    #[test]
    fn inline_request_keeps_a_separate_source_for_each_service() {
        let publisher = Uuid::new_v4();
        let service = json!({
            "service_digest": "a".repeat(64), "pool_id": Uuid::new_v4(),
            "resources": {"cpu_millis":100, "memory_bytes":1024, "storage_bytes":2048}
        });
        let mut request = json!({
            "name":"Chat", "template_id":"chat","request_id":Uuid::new_v4(),
            "owner_device_public_key":"owner",
            "services":{"chat":service, "worker":service}
        });
        request["services"]["worker"]["service_digest"] = json!("b".repeat(64));
        request["services"]["chat"]["publisher_id"] = json!(publisher);
        let ApplicationRequest::Inline(parsed) = serde_json::from_value(request.clone()).unwrap()
        else {
            panic!("expected inline services");
        };
        assert_eq!(parsed.services["chat"].publisher_id, Some(publisher));
        assert_eq!(parsed.services["worker"].publisher_id, None);
        assert!(!parsed.open);
        let legacy = serde_json::to_value(&parsed).unwrap();
        assert!(legacy.get("open").is_none());
        request["open"] = json!(false);
        let explicit: InlineApplication = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(serde_json::to_value(explicit).unwrap(), legacy);
        request["open"] = json!(true);
        let ApplicationRequest::Inline(open) = serde_json::from_value(request.clone()).unwrap()
        else {
            panic!("expected inline services");
        };
        assert!(open.open);
        assert_eq!(serde_json::to_value(open).unwrap()["open"], true);
        request["services"]["worker"]["publisher_url"] = json!("https://other.example");
        assert!(serde_json::from_value::<ApplicationRequest>(request).is_err());
    }

    #[test]
    fn managed_connections_require_exact_hosted_issuer_without_probing() {
        let endpoints = endpoints();
        for issuer in [
            "https://external.example/issuer",
            "https://alias.provider.example/issuer",
            "https://provider.example/issuer/",
            "https://provider.example/issuer?alias=1",
            "https://provider.example:443/issuer",
        ] {
            let overrides = ConnectionOverrides {
                issuer_url: Some(issuer.into()),
                ..Default::default()
            };
            assert_eq!(
                validate_managed_connections(Some(&overrides), &endpoints)
                    .unwrap_err()
                    .0,
                StatusCode::BAD_REQUEST
            );
        }
        let overrides = ConnectionOverrides {
            issuer_url: Some(endpoints.issuer_url.clone()),
            signaling_urls: Some(vec!["wss://signal.example/ws".into()]),
            stun_urls: Some(vec![]),
            turn_urls: Some(vec![]),
        };
        validate_managed_connections(Some(&overrides), &endpoints).unwrap();
        validate_managed_connections(None, &endpoints).unwrap();
    }

    #[test]
    fn managed_observability_resolves_against_frozen_defaults_before_reservation() {
        let mut endpoints = endpoints();
        validate_managed_observability(None, &endpoints).unwrap();

        let missing_endpoint = ObservabilityOverrides {
            enabled: Some(true),
            endpoint: None,
            logs_enabled: None,
        };
        assert_eq!(
            validate_managed_observability(Some(&missing_endpoint), &endpoints)
                .unwrap_err()
                .0,
            StatusCode::BAD_REQUEST
        );

        endpoints.observability_defaults = issuer::app_profile::ObservabilityDefaults {
            enabled: false,
            endpoint: Some("otlp+https://otel.example.com".into()),
            logs_enabled: false,
        };
        validate_managed_observability(Some(&missing_endpoint), &endpoints).unwrap();

        let insecure = ObservabilityOverrides {
            enabled: Some(true),
            endpoint: Some("http://otel.example.com:4318".into()),
            logs_enabled: Some(true),
        };
        assert_eq!(
            validate_managed_observability(Some(&insecure), &endpoints)
                .unwrap_err()
                .0,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn legacy_persisted_request_replays_without_rewriting_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let database = Database::new(dir.path()).await.unwrap();
        let db = database.get_pool();
        let legacy = r#"{"request_id":"00000000-0000-0000-0000-000000000001","name":"Notes","template_id":"removed-template","service_id":"00000000-0000-0000-0000-000000000002","open":true}"#;
        let operation = "00000000-0000-0000-0000-000000000001";
        let realm = "app-00000000000000000000000000000001@provider.example";
        sqlx::query("INSERT INTO asp_application_dispatch(operation_id,fingerprint,realm,dispatch) VALUES (?1,?2,?3,'legacy dispatch bytes')")
            .bind(operation).bind(legacy).bind(realm).execute(db).await.unwrap();
        // Old versions sometimes had no plan at all. No template/default lookup
        // is needed to resume a persisted dispatch, even after configuration edits.
        let saved = stored_application_plan(db, operation)
            .await
            .unwrap()
            .unwrap();
        let mut body: Value = serde_json::from_str(legacy).unwrap();
        body["connection_overrides"] = json!({"signaling_urls":[], "stun_urls":null});
        body["observability"] = json!({});
        let input: CreatePublishedApplication = serde_json::from_value(body.clone()).unwrap();
        validate_application_replay(&saved, &serde_json::to_string(&input).unwrap(), realm)
            .unwrap();
        assert_eq!(saved.dispatch.as_deref(), Some("legacy dispatch bytes"));
        assert!(saved.creation_endpoints.is_none());
        for override_value in [
            json!({"stun_urls":[]}),
            json!({"signaling_urls":["wss://changed.example/ws"]}),
        ] {
            body["connection_overrides"] = override_value;
            let changed: CreatePublishedApplication = serde_json::from_value(body.clone()).unwrap();
            assert_eq!(
                validate_application_replay(
                    &saved,
                    &serde_json::to_string(&changed).unwrap(),
                    realm
                )
                .unwrap_err()
                .0,
                StatusCode::CONFLICT
            );
        }
        body["connection_overrides"] = json!({"signaling_urls":[]});
        body["observability"] = json!({"enabled":true,"endpoint":"otlp+https://otel.example.com"});
        let changed_obs: CreatePublishedApplication = serde_json::from_value(body.clone()).unwrap();
        assert_eq!(
            validate_application_replay(
                &saved,
                &serde_json::to_string(&changed_obs).unwrap(),
                realm
            )
            .unwrap_err()
            .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            stored_application_plan(db, operation)
                .await
                .unwrap()
                .unwrap()
                .fingerprint,
            legacy
        );
        assert_eq!(
            freeze_application_profile(db, operation, "first bytes")
                .await
                .unwrap(),
            "first bytes"
        );
        assert_eq!(
            freeze_application_profile(db, operation, "later bytes")
                .await
                .unwrap(),
            "first bytes"
        );
    }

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
