//! A pool operator stages an ordinary Publisher-signed OCI archive on a VM.
//! The filename is private to the authenticated management and worker interfaces.
use actr_pack::{ActrPackageManifest, egress::PackagePrivacyContract};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use uuid::Uuid;

pub const PREFIX: &str = "/actr/pool-packages/";
pub const MAX_METADATA: usize = 4 * 1024 * 1024;

pub fn check_filename(name: &str) -> Result<()> {
    ensure!(
        name.len() > 5
            && name.len() <= 255
            && name.ends_with(".actr")
            && !name.starts_with('.')
            && !name.contains("..")
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b)),
        "expected a single .actr filename"
    );
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Inspection {
    pub id: Uuid,
    pub filename: String,
    pub publisher: String,
    pub key: [u8; 32],
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Metadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standard_gpu: Option<StandardGpu>,
    pub sha256: String,
    pub size: u64,
    pub manifest: String,
    pub signature: String,
    pub contracts: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
pub struct Report {
    pub id: Uuid,
    pub metadata: Option<Metadata>,
    pub missing: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct StandardGpu {
    pub model: String,
    pub memory_mib: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PoolPackage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standard_gpu: Option<StandardGpu>,
    pub size: u64,
    pub pool_id: Uuid,
    pub href: String,
    pub artifact: crate::Artifact,
    pub profile: serde_json::Value,
}

impl Metadata {
    pub fn manifest_digest(&self) -> [u8; 32] {
        Sha256::digest(self.manifest.as_bytes()).into()
    }
    pub fn verify(&self, request: &Inspection) -> Result<crate::Artifact> {
        crate::artifact::validate_digest(&self.sha256)?;
        ensure!(
            (1..=actr_pack::MAX_ARCHIVE_BYTES).contains(&self.size)
                && self.manifest.len() <= actr_pack::MAX_REGISTRATION_MANIFEST_BYTES,
            "invalid local archive size"
        );
        let key = VerifyingKey::from_bytes(&request.key)?;
        key.verify_strict(
            self.manifest.as_bytes(),
            &Signature::from_slice(&STANDARD.decode(&self.signature)?)?,
        )?;
        let (m, _) = self.parse()?;
        m.validate()?;
        let requested = m
            .host
            .required_capabilities
            .iter()
            .any(|c| c == actr_pack::oci::STANDARD_CUDA);
        ensure!(
            requested == self.standard_gpu.is_some(),
            "GPU inspection does not match the manifest"
        );
        if let Some(gpu) = &self.standard_gpu {
            ensure!(
                gpu.memory_mib > 0 && !gpu.model.is_empty() && gpu.model.len() <= 96,
                "invalid GPU inventory"
            );
        }
        let key_id = actr_pack::compute_key_id(&request.key);
        ensure!(
            m.signature.key_id == key_id
                && m.actr.publisher == request.publisher
                && m.workload.profile == actr_pack::oci::CONTAINER_PROFILE,
            "unexpected local package identity"
        );
        Ok(crate::Artifact {
            sha256: self.sha256.clone(),
            actor_type: m.actr_type(),
            key_id,
            public_key: STANDARD.encode(request.key),
        })
    }
    pub fn parse(&self) -> Result<(ActrPackageManifest, Option<PackagePrivacyContract>)> {
        let m = ActrPackageManifest::from_toml(&self.manifest)?;
        let privacy = m.read_privacy_contract_with(|path| {
            let data = self
                .contracts
                .get(path)
                .and_then(|s| STANDARD.decode(s).ok())
                .ok_or_else(|| {
                    actr_pack::PackError::InvalidPackage("missing signed contract".into())
                })?;
            Ok(data)
        })?;
        Ok((m, privacy))
    }
}

pub fn package_url(origin: &str, digest: &str) -> Result<String> {
    crate::artifact::validate_digest(digest)?;
    ensure!(origin.starts_with("https://"), "expected HTTPS origin");
    Ok(format!("{}{PREFIX}{digest}", origin.trim_end_matches('/')))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_leaf_archives() {
        for bad in [
            "../a.actr",
            "a/b.actr",
            "a\\b.actr",
            "a.zip",
            ".actr",
            "/etc/x.actr",
            "%2f.actr",
            "a..b.actr",
        ] {
            assert!(check_filename(bad).is_err());
        }
        check_filename("qwen3-32b_v2.0.actr").unwrap();
    }
}
