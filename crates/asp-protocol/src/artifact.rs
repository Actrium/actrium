use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::VerifyingKey;
use sha2::{Digest, Sha256};

use crate::{Artifact, WorkloadConfig};
use actr_protocol::managed_egress::{ManagedHttpTerminal, ManagedHttpsStream};

pub fn validate_digest(digest: &str) -> Result<()> {
    ensure!(
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "invalid SHA-256"
    );
    Ok(())
}

/// A signed alias cannot name an arbitrary Host environment variable.
fn stream_bearer_env(package_sha256: &str, alias: &str) -> String {
    format!(
        "ACTR_BEARER_{package_sha256}_{}",
        hex::encode(Sha256::digest(alias.as_bytes()))
    )
}

pub fn verify_artifact(
    path: &Path,
    expected: &Artifact,
    expected_profile: Option<&str>,
) -> Result<()> {
    let key_bytes: [u8; 32] = STANDARD
        .decode(&expected.public_key)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid Publisher public key length"))?;
    let key = VerifyingKey::from_bytes(&key_bytes)?;
    ensure!(
        actr_pack::compute_key_id(&key_bytes) == expected.key_id,
        "Publisher key ID mismatch"
    );
    let file = fs::File::open(path).with_context(|| format!("open package {}", path.display()))?;
    ensure!(
        file.metadata()?.len() <= actr_pack::MAX_ARCHIVE_BYTES,
        "package exceeds archive size limit"
    );
    if expected_profile == Some("actr.container/1") {
        let archive = actr_pack::oci::OciArchive::snapshot(file, Default::default())?;
        let verified = archive.verify(&key, None)?;
        ensure!(
            hex::encode(verified.archive_digest()) == expected.sha256,
            "archive SHA-256 mismatch"
        );
        ensure!(
            verified.manifest().actr_type() == expected.actor_type,
            "Actor type mismatch"
        );
        ensure!(
            verified.manifest().workload.profile == "actr.container/1",
            "Workload Profile mismatch"
        );
        return Ok(());
    }
    let len = file.metadata()?.len();
    let bytes = actr_pack::archive::Snapshot::capture(file, len)?;
    ensure!(
        hex::encode(Sha256::digest(&bytes)) == expected.sha256,
        "archive SHA-256 mismatch"
    );
    let verified = actr_pack::verify_runtime_package_bounded(
        &bytes,
        &key,
        actr_pack::archive::addressable_limit(),
    )?;
    ensure!(
        verified.manifest.actr_type().to_string_repr() == expected.actor_type,
        "Actor type mismatch"
    );
    if let Some(profile) = expected_profile {
        let actr_pack::RuntimePackageManifest::V2(manifest) = verified.manifest;
        ensure!(
            manifest.workload.profile == profile,
            "Workload Profile mismatch"
        );
    }
    Ok(())
}

#[derive(Default)]
pub struct NetworkGrants {
    pub public_https: BTreeMap<String, String>,
    pub streaming_https: BTreeMap<String, ManagedHttpsStream>,
    pub http_terminals: BTreeMap<String, ManagedHttpTerminal>,
}

/// Resolve only signed terminals. Configured destinations must first pass the
/// package's scheme, exact URL and credential-binding checks.
pub fn network_grants(file: &File, values: &WorkloadConfig, digest: &str) -> Result<NetworkGrants> {
    let (manifest, privacy, _) = actr_pack::deployment::read_verified(file)?;
    let ingress = values
        .0
        .iter()
        .map(|(name, value)| {
            let value = match value {
                serde_json::Value::String(value) => toml::Value::String(value.clone()),
                serde_json::Value::Number(value) => toml::Value::Integer(
                    value
                        .as_i64()
                        .context("workload configuration number must be an integer")?,
                ),
                serde_json::Value::Bool(value) => toml::Value::Boolean(*value),
                _ => anyhow::bail!(
                    "workload configuration values must be strings, integers, or booleans"
                ),
            };
            Ok((name.clone(), value))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let rules = privacy.as_ref().map(|contract| &contract.egress);
    let resolved = actr_pack::deployment::resolve(&manifest, rules, ingress)?;
    let mut grants = NetworkGrants::default();
    if let Some(rules) = rules {
        for (alias, rule) in &rules.https {
            if let Some(binding) = resolved.http.get(alias) {
                grants.http_terminals.insert(
                    alias.clone(),
                    ManagedHttpTerminal {
                        url: binding.url.clone(),
                        method: rule.method.clone(),
                        data_classes: rule.data_classes.clone(),
                        bearer: rule.bearer,
                    },
                );
            } else if rule.streaming {
                grants.streaming_https.insert(
                    alias.clone(),
                    ManagedHttpsStream {
                        url: rule.url.clone(),
                        method: rule.method.clone(),
                        data_classes: rule.data_classes.clone(),
                        bearer_token_env: rule.bearer.then(|| stream_bearer_env(digest, alias)),
                    },
                );
            } else if rule.method == "GET" && rule.data_classes == ["public"] {
                grants.public_https.insert(alias.clone(), rule.url.clone());
            }
        }
    }
    Ok(grants)
}
