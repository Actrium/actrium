//! Administrator-only registration of prepositioned VM packages.
use super::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::Value;
use uuid::Uuid;

fn conflict(cause: anyhow::Error) -> ApiError {
    error(StatusCode::CONFLICT, cause.to_string())
}
fn host(state: &AdminApiState) -> Result<&loran_asp::server::Server, ApiError> {
    if !state.realm_writes_enabled {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Application changes are disabled",
        ));
    }
    super::super::asp::hosted_asp(state)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    pool_id: Uuid,
    filename: String,
}

async fn begin(
    State(state): State<Arc<AdminApiState>>,
    Json(input): Json<Probe>,
) -> Result<Json<Value>, ApiError> {
    let asp = host(&state)?;
    let publisher = asp.provider();
    let catalog = catalog(&state)?;
    let (Some(signer), Some(&id)) = (&catalog.signer, catalog.release_signers.get(publisher))
    else {
        return Err(error(
            StatusCode::CONFLICT,
            "Configure this AFP's Publisher signing key first.",
        ));
    };
    let (_, key) = trusted_signing_key(publisher, id, signer).await?;
    let id = asp
        .inspect_package(input.pool_id, input.filename, key.to_bytes())
        .await
        .map_err(conflict)?;
    Ok(Json(json!({"id":id})))
}
async fn status(
    State(state): State<Arc<AdminApiState>>,
    RoutePath(id): RoutePath<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let Some(checked) = host(&state)?.checked_package(id).await.map_err(conflict)? else {
        return Ok(Json(Value::Null));
    };
    Ok(Json(
        json!({"artifact":checked.artifact(),"size":checked.size()}),
    ))
}
async fn register(
    State(state): State<Arc<AdminApiState>>,
    RoutePath(id): RoutePath<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let asp = host(&state)?;
    let catalog = catalog(&state)?;
    let checked = asp
        .checked_package(id)
        .await
        .map_err(conflict)?
        .ok_or_else(|| error(StatusCode::CONFLICT, "Inspection is pending"))?;
    let mut profile = checked.profile().map_err(conflict)?;
    let key_id = &checked.artifact().key_id;
    let signature = sign_release_bytes(
        catalog,
        checked.publisher(),
        key_id,
        actr_protocol::app_profile::jcs(&profile).as_bytes(),
    )
    .await?;
    profile["signature"] =
        json!({"algorithm":"ed25519","key_id":key_id,"value":URL_SAFE_NO_PAD.encode(signature)});
    asp.register_package(checked, catalog.origin.clone(), profile)
        .await
        .map_err(conflict)?;
    Ok(Json(json!({"registered":true})))
}
pub(super) fn routes() -> Router<Arc<AdminApiState>> {
    Router::new()
        .route("/admin/api/pool-packages", post(begin))
        .route("/admin/api/pool-packages/{id}", get(status).post(register))
}
