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
use actr_pack::egress::{HttpScheme, HttpsPermission};
use actr_protocol::managed_egress::{ManagedHttpTerminal, ManagedHttpsStream, StreamBinding};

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

fn publisher_key(expected: &Artifact) -> Result<VerifyingKey> {
    let key_bytes: [u8; 32] = STANDARD
        .decode(&expected.public_key)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid Publisher public key length"))?;
    let key = VerifyingKey::from_bytes(&key_bytes)?;
    ensure!(
        actr_pack::compute_key_id(&key_bytes) == expected.key_id,
        "Publisher key ID mismatch"
    );
    Ok(key)
}

/// Verify a pre-opened OCI archive against the current deployment binding.
pub fn verify_oci_artifact(
    archive: actr_pack::oci::OciArchive,
    expected: &Artifact,
) -> Result<actr_pack::oci::VerifiedOciPackage> {
    verify_oci(archive, expected, &publisher_key(expected)?)
}

fn verify_oci(
    archive: actr_pack::oci::OciArchive,
    expected: &Artifact,
    key: &VerifyingKey,
) -> Result<actr_pack::oci::VerifiedOciPackage> {
    let verified = archive.verify(key, None)?;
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
    Ok(verified)
}

pub fn verify_artifact(
    path: &Path,
    expected: &Artifact,
    expected_profile: Option<&str>,
) -> Result<()> {
    let key = publisher_key(expected)?;
    let file = fs::File::open(path).with_context(|| format!("open package {}", path.display()))?;
    ensure!(
        file.metadata()?.len() <= actr_pack::MAX_ARCHIVE_BYTES,
        "package exceeds archive size limit"
    );
    if expected_profile == Some("actr.container/1") {
        let archive = actr_pack::oci::OciArchive::snapshot(file, Default::default())?;
        verify_oci(archive, expected, &key)?;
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
    grants_from_manifest(&manifest, privacy.as_ref(), values, digest)
}
pub fn grants_from_manifest(
    manifest: &actr_pack::ActrPackageManifest,
    privacy: Option<&actr_pack::egress::PackagePrivacyContract>,
    values: &WorkloadConfig,
    digest: &str,
) -> Result<NetworkGrants> {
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
    let rules = privacy.map(|contract| &contract.egress);
    let resolved = actr_pack::deployment::resolve(manifest, rules, ingress)?;
    let mut grants = NetworkGrants::default();
    if let Some(rules) = rules {
        for (alias, rule) in &rules.https {
            let bound_url = resolved.http.get(alias).map(|binding| binding.url.as_str());
            grants.add_terminal(alias, rule, bound_url, digest)?;
        }
    }
    Ok(grants)
}

impl NetworkGrants {
    fn add_terminal(
        &mut self,
        alias: &str,
        rule: &HttpsPermission,
        bound_url: Option<&str>,
        digest: &str,
    ) -> Result<()> {
        let url = if let Some(url) = bound_url {
            url
        } else if rule.destination.is_some()
            || rule.http_scheme() != HttpScheme::Https
            || (rule.bearer && !rule.streaming)
        {
            ensure!(
                !rule.required,
                "required terminal `{alias}` has no usable workload HTTP binding"
            );
            return Ok(());
        } else {
            &rule.url
        };
        if rule.streaming {
            let stream_binding = bound_url.map(|_| StreamBinding::for_terminal(rule.bearer));
            self.streaming_https.insert(
                alias.into(),
                ManagedHttpsStream {
                    url: url.into(),
                    method: rule.method.clone(),
                    data_classes: rule.data_classes.clone(),
                    stream_binding,
                    bearer_token_env: (stream_binding.is_none() && rule.bearer)
                        .then(|| stream_bearer_env(digest, alias)),
                },
            );
            return Ok(());
        }
        if rule.query_policy.is_none()
            && bound_url.is_none()
            && rule.method == "GET"
            && rule.data_classes == ["public"]
        {
            self.public_https.insert(alias.into(), rule.url.clone());
            return Ok(());
        }
        self.http_terminals.insert(
            alias.into(),
            ManagedHttpTerminal {
                query_policy_sha256: rule.query_policy.as_ref().map(|policy| policy.digest()),
                url: url.into(),
                method: rule.method.clone(),
                data_classes: rule.data_classes.clone(),
                bearer: rule.bearer,
            },
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bound_streams_never_inherit_an_environment_or_unary_grant() -> Result<()> {
        let mut rule: HttpsPermission = toml::from_str(
            r#"
            scheme = "https"
            destination = "deployment"
            method = "GET"
            data_classes = ["public"]
            required = true
            streaming = true
        "#,
        )?;
        for bearer in [false, true] {
            rule.bearer = bearer;
            for url in ["https://a.example.org/feed", "https://b.example.org/feed"] {
                let mut grants = NetworkGrants::default();
                grants.add_terminal("events", &rule, Some(url), "digest")?;
                let grant = &grants.streaming_https["events"];
                assert_eq!(grant.url, url);
                assert_eq!(
                    grant.stream_binding,
                    Some(StreamBinding::for_terminal(bearer))
                );
                assert!(grant.bearer_token_env.is_none());
                assert!(grants.http_terminals.is_empty() && grants.public_https.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn fixed_https_post_needs_no_workload_binding() -> Result<()> {
        let mut rule: HttpsPermission = toml::from_str(
            r#"
                url = "https://example.org/send"
                method = "POST"
                data_classes = ["public"]
                required = true
            "#,
        )?;
        for required in [true, false] {
            rule.required = required;
            let mut grants = NetworkGrants::default();
            grants.add_terminal("send", &rule, None, "digest")?;
            let grant = &grants.http_terminals["send"];
            assert_eq!(grant.url, rule.url);
            assert_eq!(grant.method, "POST");
            assert_eq!(grant.data_classes, ["public"]);
            assert!(!grant.bearer);
            assert!(grants.public_https.is_empty() && grants.streaming_https.is_empty());
        }

        // An unresolved credential must never turn into an anonymous grant.
        rule.bearer = true;
        let mut grants = NetworkGrants::default();
        grants.add_terminal("send", &rule, None, "digest")?;
        rule.required = true;
        let error = grants
            .add_terminal("send", &rule, None, "digest")
            .unwrap_err();
        assert!(error.to_string().contains("`send`"));
        assert!(
            grants.http_terminals.is_empty()
                && grants.public_https.is_empty()
                && grants.streaming_https.is_empty()
        );
        Ok(())
    }
}
