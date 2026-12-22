//! Authenticated preparation of one pool-local OCI release.
//! Mount this opt-in router behind the host administrator's access control.
//! The host selects the allowed operator, deployment policy, pool and profile.
use crate::{protocol::local::SignedRelease, store::Store};
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    routing::post,
};
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone)]
pub struct Policy {
    pub operator: VerifyingKey,
    pub audience: String,
    pub pool: Uuid,
    pub policy: String,
    pub hardware_profile: [u8; 32],
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Preparation {
    pub approval: SignedRelease,
    pub manifest: String,
    pub manifest_signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_lock: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct Prepared {
    pub service_id: Uuid,
    pub pool_id: Uuid,
    pub release: String,
}

impl Policy {
    /// The operator-signed release digest is the idempotency key. Neither
    /// application secrets nor a user-supplied storage path enter the store.
    /// Signature, metadata, lock and pool readiness checks execute once inside
    /// `Store::prepare_local`'s placement transaction.
    pub fn prepare(&self, store: &Store, input: Preparation) -> Result<Prepared> {
        let r = &input.approval.release;
        ensure!(
            r.pool_id == self.pool
                && r.audience == self.audience
                && r.policy == actr_protocol::verifier::compute::POLICY_VERSION
                && r.policy == self.policy
                && r.hardware_profile_sha256 == hex::encode(self.hardware_profile)
                && input.manifest.len() <= actr_pack::MAX_REGISTRATION_MANIFEST_BYTES
                && input.manifest_signature.len() == 128,
            "local release outside approved policy"
        );
        let manifest_signature = hex::decode(&input.manifest_signature)?;
        let release = hex::encode(r.digest()?);
        let service = store.prepare_local(
            &input.approval,
            &self.operator,
            &input.manifest,
            &manifest_signature,
            input.manifest_lock.as_deref(),
        )?;
        Ok(Prepared {
            service_id: service.id,
            pool_id: self.pool,
            release,
        })
    }
}

#[derive(Clone)]
struct LocalState {
    store: Arc<Store>,
    policy: Policy,
}

fn prepare_status(error: anyhow::Error) -> StatusCode {
    let transient = error.chain().any(|cause| {
        cause.is::<std::io::Error>()
            || cause
                .downcast_ref::<rusqlite::Error>()
                .is_some_and(|sql| !matches!(sql, rusqlite::Error::QueryReturnedNoRows))
    });
    if transient {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    }
}

async fn prepare(
    State(state): State<LocalState>,
    Json(input): Json<Preparation>,
) -> Result<Json<Prepared>, StatusCode> {
    tokio::task::spawn_blocking(move || state.policy.prepare(&state.store, input))
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .map(Json)
        .map_err(prepare_status)
}

pub fn management_router(store: Arc<Store>, policy: Policy) -> Router {
    Router::new()
        .route("/services/local", post(prepare))
        .layer(DefaultBodyLimit::max(
            4 * actr_pack::MAX_REGISTRATION_MANIFEST_BYTES + 65536,
        ))
        .with_state(LocalState { store, policy })
}
