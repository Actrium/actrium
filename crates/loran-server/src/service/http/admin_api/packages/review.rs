//! Bind approval to the final manifest, signer and immutable signing snapshot.

use std::sync::Arc;

use actr_pack::{PackageFileEntry, oci::delta::valid_digest};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use platform::storage::db::get_database;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    AdminApiState, ApiError, PackageCatalog, ReleaseView, SigningRequest, archive, catalog, error,
    find, internal, list_local_published, missing, upload,
};

#[derive(Serialize)]
pub(super) struct Review {
    review_sha256: String,
    changes: Vec<String>,
    files: Vec<PackageFileEntry>,
    version_conflict: bool,
}

#[derive(Deserialize)]
pub(super) struct Approval {
    review_sha256: String,
}

pub(super) async fn load(id: i64) -> Result<SigningRequest, ApiError> {
    sqlx::query_as(
        "SELECT actr_type, publisher, manifest, manifest_sha256, signing_key_id, approved,
                signature, staged_sha256, COALESCE(v.changes, '[]') AS changes, approved_sha256
         FROM publisher_signing_request r
         LEFT JOIN publisher_signing_artifact a ON a.request_id = r.id
         LEFT JOIN publisher_signing_review v ON v.request_id = r.id
         WHERE r.id = ?",
    )
    .bind(id)
    .fetch_optional(get_database().get_pool())
    .await
    .map_err(internal)?
    .ok_or_else(missing)
}

fn changed() -> ApiError {
    error(
        StatusCode::CONFLICT,
        "Signing files or key changed. Upload the files and review again.",
    )
}

pub(super) fn version_conflict() -> ApiError {
    error(
        StatusCode::CONFLICT,
        "This package version is already signed or published.",
    )
}

pub(super) async fn conflict(
    state: &AdminApiState,
    actr_type: &str,
    id: i64,
) -> Result<bool, ApiError> {
    let reserved: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM publisher_signing_request
                       WHERE actr_type = ? AND id != ? AND signature IS NOT NULL)",
    )
    .bind(actr_type)
    .bind(id)
    .fetch_one(get_database().get_pool())
    .await
    .map_err(internal)?;
    Ok(reserved
        || list_local_published(state)
            .await?
            .iter()
            .any(|item| item.actr_type == actr_type))
}

impl SigningRequest {
    fn binding(&self) -> Result<String, ApiError> {
        let staged = self
            .staged_sha256
            .as_deref()
            .filter(|s| valid_digest(s))
            .ok_or_else(changed)?;
        if hex::encode(Sha256::digest(&self.manifest)) != self.manifest_sha256 {
            return Err(changed());
        }
        let data = serde_json::to_vec(&(
            &self.manifest_sha256,
            staged,
            &self.publisher,
            &self.signing_key_id,
            &self.actr_type,
        ))
        .map_err(internal)?;
        Ok(hex::encode(Sha256::digest(data)))
    }

    pub(super) fn check_approval(&self) -> Result<(), ApiError> {
        let binding = self.binding()?;
        // A legacy detached signature can only be reattached to its original
        // manifest. The normal package verifier checks that signature again.
        if (self.signature.is_none() || self.approved_sha256.is_some())
            && self.approved_sha256.as_ref() != Some(&binding)
        {
            return Err(changed());
        }
        Ok(())
    }

    pub(super) async fn check_signer(&self, catalog: &PackageCatalog) -> Result<(), ApiError> {
        if catalog
            .release_signer(&self.publisher)
            .await?
            .signing_key_id
            != self.signing_key_id
        {
            return Err(changed());
        }
        Ok(())
    }

    async fn review(&self, state: &AdminApiState, id: i64) -> Result<Review, ApiError> {
        let review_sha256 = self.binding()?;
        let manifest = upload::check_manifest(self.manifest.clone())?.manifest;
        if manifest.actr_type() != self.actr_type
            || manifest.actr.publisher != self.publisher
            || manifest.signature.key_id != self.signing_key_id
        {
            return Err(changed());
        }
        self.check_signer(catalog(state)?).await?;
        Ok(Review {
            review_sha256,
            changes: serde_json::from_str(&self.changes).map_err(internal)?,
            files: manifest.files,
            version_conflict: conflict(state, &self.actr_type, id).await?,
        })
    }
}

pub(super) async fn details(
    State(state): State<Arc<AdminApiState>>,
    Path(id): Path<i64>,
) -> Result<Json<Review>, ApiError> {
    Ok(Json(load(id).await?.review(&state, id).await?))
}

pub(super) async fn approve(
    State(state): State<Arc<AdminApiState>>,
    Path(id): Path<i64>,
    approval: Option<Json<Approval>>,
) -> Result<Json<ReleaseView>, ApiError> {
    let catalog = catalog(&state)?;
    let request = load(id).await?;
    let review = request.review(&state, id).await?;
    if review.version_conflict {
        return Err(version_conflict());
    }
    // Keep ID-only approvals for existing, fully specified folders.
    match approval {
        Some(Json(input)) if input.review_sha256 == review.review_sha256 => {}
        None if review.changes.is_empty() => {}
        _ => return Err(changed()),
    }
    let staged = request.staged_sha256.ok_or_else(changed)?;
    archive::prepare(
        catalog.archive_directory(),
        staged.clone(),
        request.manifest_sha256.clone(),
    )
    .await?
    .ok_or_else(changed)?;

    let mut tx = get_database().get_pool().begin().await.map_err(internal)?;
    let updated = sqlx::query(
        "UPDATE publisher_signing_request SET approved = 1
         WHERE id = ? AND manifest_sha256 = ? AND signing_key_id = ? AND signature IS NULL
         AND EXISTS (SELECT 1 FROM publisher_signing_artifact WHERE request_id = ? AND staged_sha256 = ?)",
    )
    .bind(id)
    .bind(request.manifest_sha256)
    .bind(request.signing_key_id)
    .bind(id)
    .bind(staged)
    .execute(&mut *tx).await.map_err(internal)?;
    if updated.rows_affected() != 1 {
        return Err(changed());
    }
    sqlx::query(
        "INSERT INTO publisher_signing_review (request_id, changes, approved_sha256)
         VALUES (?, ?, ?) ON CONFLICT(request_id) DO UPDATE SET approved_sha256 = excluded.approved_sha256",
    )
    .bind(id)
    .bind(request.changes)
    .bind(review.review_sha256)
    .execute(&mut *tx).await.map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    Ok(Json(
        catalog.view(find(id).await?, state.package_uploads.as_deref()),
    ))
}
