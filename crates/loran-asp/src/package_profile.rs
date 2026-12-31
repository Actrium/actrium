//! Publisher-signed deployment fields for a specific Service release.
//! Preview needs only trusted release metadata. Prepare also checks the verified archive.
use std::{fs::File, path::PathBuf};

use actr_pack::{
    PackError,
    deployment::{profile_fields, read_verified},
};
use actr_protocol::app_profile::jcs;
use anyhow::{Context, Result, ensure};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::{Value, json};

use crate::protocol::Artifact;

pub fn path(digest: &str) -> String {
    format!("/actr/publisher/v1/packages/{digest}/profile")
}

/// Derive the unsigned v1 document only from an already verified archive.
pub fn document(file: &File, digest: &str) -> Result<(Value, String, String), PackError> {
    let (manifest, privacy, manifest_sha256) = read_verified(file)?;
    let payload = from_manifest(&manifest, privacy.as_ref(), &manifest_sha256, digest);
    Ok((payload, manifest.actr.publisher, manifest.signature.key_id))
}

/// Derive the unsigned v1 document directly from a verified OCI package.
pub fn document_from_oci(
    verified: &actr_pack::oci::VerifiedOciPackage,
    digest: &str,
) -> Result<(Value, String, String), PackError> {
    use sha2::{Digest as _, Sha256};

    let manifest = verified.manifest();
    let privacy = verified.privacy_contract()?;
    let manifest_sha256 = hex::encode(Sha256::digest(&verified.verification().manifest_raw));
    let payload = from_manifest(manifest, privacy.as_ref(), &manifest_sha256, digest);
    Ok((
        payload,
        manifest.actr.publisher.clone(),
        manifest.signature.key_id.clone(),
    ))
}
pub(crate) fn from_manifest(
    manifest: &actr_pack::ActrPackageManifest,
    privacy: Option<&actr_pack::egress::PackagePrivacyContract>,
    manifest_sha256: &str,
    digest: &str,
) -> Value {
    let fields = profile_fields(manifest, privacy.map(|contract| &contract.egress));
    json!({
        "kind": "actr.package.profile",
        "schema_version": 1,
        "package": {
            "actr_type": manifest.actr_type(), "sha256": digest,
            "workload_profile": manifest.workload.profile
        },
        "manifest_sha256": manifest_sha256,
        "fields": fields,
    })
}

pub fn verify(
    profile: &Value,
    digest: &str,
    actor_type: &str,
    runtime: &str,
    key_id: &str,
    key: &VerifyingKey,
) -> Result<()> {
    let mut payload = profile.clone();
    let signature = payload
        .as_object_mut()
        .and_then(|object| object.remove("signature"))
        .context("Missing Package Profile signature")?;
    ensure!(
        payload["kind"] == "actr.package.profile"
            && payload["schema_version"] == 1
            && payload["package"]["sha256"] == digest
            && payload["package"]["actr_type"] == actor_type
            && payload["package"]["workload_profile"] == runtime
            && payload["fields"].is_array()
            && payload["manifest_sha256"]
                .as_str()
                .is_some_and(actr_pack::oci::delta::valid_digest)
            && signature["algorithm"] == "ed25519"
            && signature["key_id"] == key_id
            && actr_pack::compute_key_id(key.as_bytes()) == key_id,
        "Package Profile does not match the selected release"
    );
    let bytes = URL_SAFE_NO_PAD.decode(
        signature["value"]
            .as_str()
            .context("Missing signature value")?,
    )?;
    key.verify_strict(jcs(&payload).as_bytes(), &Signature::from_slice(&bytes)?)
        .context("Invalid Package Profile signature")
}

pub(crate) struct VerifiedProfile(Value);

impl VerifiedProfile {
    pub(crate) async fn fetch(
        request: reqwest::RequestBuilder,
        artifact: &Artifact,
        runtime: &str,
    ) -> Result<Self> {
        let response = request.send().await?.error_for_status().context(
            "Service requires a signed Package Profile. Republish it with the release key.",
        )?;
        let bytes =
            crate::publishers::read_bounded(response, crate::publishers::MAX_CATALOG_BYTES).await?;
        let profile = serde_json::from_slice(&bytes).context("Invalid Package Profile")?;
        let key: [u8; 32] = STANDARD
            .decode(&artifact.public_key)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("Invalid Publisher key length"))?;
        verify(
            &profile,
            &artifact.sha256,
            &artifact.actor_type,
            runtime,
            &artifact.key_id,
            &VerifyingKey::from_bytes(&key)?,
        )?;
        Ok(Self(profile))
    }

    pub(crate) fn into_document(self) -> Value {
        self.0
    }

    /// Compare the entire projection, including the privacy contract's field constraints,
    /// even on a cache hit. A valid signature alone cannot establish this relationship.
    pub(crate) async fn check_archive(mut self, path: PathBuf, digest: String) -> Result<()> {
        tokio::task::spawn_blocking(move || {
            let (expected, _, key_id) = document(&File::open(path)?, &digest)?;
            let signature = self
                .0
                .as_object_mut()
                .and_then(|profile| profile.remove("signature"))
                .context("Missing Package Profile signature")?;
            ensure!(
                signature["key_id"] == key_id && self.0 == expected,
                "Signed Package Profile does not match the verified archive"
            );
            Ok(())
        })
        .await?
    }
}
