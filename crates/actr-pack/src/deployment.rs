//! Signed workload parameters and their instance-level bindings.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::egress::{EgressPermissions, HttpScheme, validate_destination};
use crate::{ActrPackageManifest, COMPONENT_PROFILE_V1, PackError, WorkloadDescriptor};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigType {
    String,
    Integer,
    Boolean,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigField {
    #[serde(rename = "type")]
    pub kind: ConfigType,
    #[serde(default)]
    pub required: bool,
    /// Render this string as a masked deployment input.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sensitive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpBinding {
    pub url_param: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_param: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProfileField {
    pub name: String,
    #[serde(flatten)]
    pub field: ConfigField,
    pub input: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub constraints: Option<UrlConstraints>,
}

#[derive(Clone, Debug, Serialize)]
pub struct UrlConstraints {
    pub allowed_schemes: Vec<HttpScheme>,
}

#[derive(Default)]
pub struct ResolvedConfig {
    pub guest: BTreeMap<String, toml::Value>,
    pub http: BTreeMap<String, ResolvedHttp>,
}

pub struct ResolvedHttp {
    pub url: String,
    pub credential: Option<String>,
}

fn invalid(message: impl Into<String>) -> PackError {
    PackError::InvalidPackage(message.into())
}

pub(crate) fn validate_fields(workload: &WorkloadDescriptor) -> Result<(), PackError> {
    if workload.config.is_empty() && workload.http.is_empty() {
        return Ok(());
    }
    if !matches!(
        workload.profile.as_str(),
        COMPONENT_PROFILE_V1 | crate::oci::CONTAINER_PROFILE | "actr.native/1"
    ) {
        return Err(invalid(
            "workload configuration requires a Component, OCI, or Native workload",
        ));
    }
    if workload.profile == "actr.native/1" && !workload.http.is_empty() {
        return Err(invalid(
            "Native workloads do not support managed HTTP terminal bindings",
        ));
    }
    if workload.config.len() > 128 {
        return Err(invalid("too many workload configuration fields"));
    }
    for (name, field) in &workload.config {
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(invalid("invalid workload configuration field name"));
        }
        if field.sensitive && field.kind != ConfigType::String {
            return Err(invalid(format!(
                "sensitive workload field `{name}` must be a string"
            )));
        }
    }
    let mut urls = BTreeSet::new();
    let mut credentials = BTreeSet::new();
    for (alias, binding) in &workload.http {
        for name in std::iter::once(&binding.url_param).chain(binding.credential_param.iter()) {
            if !workload
                .config
                .get(name)
                .is_some_and(|field| field.required && field.kind == ConfigType::String)
            {
                return Err(invalid(format!(
                    "terminal `{alias}` must reference a required string field"
                )));
            }
        }
        urls.insert(&binding.url_param);
        if let Some(key) = &binding.credential_param {
            credentials.insert(key);
        }
    }
    if urls.iter().any(|key| credentials.contains(key)) {
        return Err(invalid("a credential field cannot also be a URL field"));
    }
    Ok(())
}

pub(crate) fn validate_terminals(
    workload: &WorkloadDescriptor,
    egress: Option<&EgressPermissions>,
) -> Result<(), PackError> {
    let mut url_schemes = BTreeMap::new();
    for (alias, binding) in &workload.http {
        let rule = egress
            .and_then(|rules| rules.https.get(alias))
            .ok_or_else(|| {
                invalid(format!(
                    "workload terminal `{alias}` requires a signed Privacy Contract rule"
                ))
            })?;
        if rule.query_policy.is_some() || rule.is_origin() {
            return Err(invalid(
                "dynamic HTTPS terminal cannot use a deployment URL",
            ));
        }
        let scheme = rule.http_scheme();
        if url_schemes
            .insert(&binding.url_param, scheme)
            .is_some_and(|previous| previous != scheme)
        {
            return Err(invalid(
                "a URL field cannot bind terminals with different schemes",
            ));
        }
        if binding.credential_param.is_some() != rule.bearer {
            return Err(invalid(format!(
                "credential binding does not match terminal `{alias}`"
            )));
        }
    }
    if let Some(egress) = egress {
        for (alias, rule) in &egress.https {
            if (rule.destination.is_some()
                || rule.http_scheme() == HttpScheme::Http
                || (rule.bearer && !rule.streaming))
                && !workload.http.contains_key(alias)
            {
                return Err(invalid(format!(
                    "terminal `{alias}` requires a workload HTTP binding"
                )));
            }
        }
    }
    Ok(())
}

pub fn profile_fields(
    manifest: &ActrPackageManifest,
    egress: Option<&EgressPermissions>,
) -> Vec<ProfileField> {
    manifest
        .workload
        .config
        .iter()
        .map(|(name, field)| {
            let mut constraints = None;
            let mut input = match field.kind {
                ConfigType::String if field.sensitive => "password",
                ConfigType::String => "text",
                ConfigType::Integer => "number",
                ConfigType::Boolean => "checkbox",
            };
            for (alias, binding) in &manifest.workload.http {
                if binding.url_param == *name {
                    if !field.sensitive {
                        input = "url";
                    }
                    constraints = egress.and_then(|rules| rules.https.get(alias)).map(|rule| {
                        UrlConstraints {
                            allowed_schemes: vec![rule.http_scheme()],
                        }
                    });
                } else if binding.credential_param.as_ref() == Some(name) {
                    input = "password";
                }
            }
            ProfileField {
                name: name.clone(),
                field: field.clone(),
                input,
                constraints,
            }
        })
        .collect()
}

pub fn resolve(
    manifest: &ActrPackageManifest,
    egress: Option<&EgressPermissions>,
    values: BTreeMap<String, toml::Value>,
) -> Result<ResolvedConfig, PackError> {
    validate_terminals(&manifest.workload, egress)?;
    let string_bytes = values
        .values()
        .filter_map(toml::Value::as_str)
        .map(str::len)
        .sum::<usize>();
    if string_bytes > 128 * 1024 || values.len() > 128 {
        return Err(invalid("workload configuration exceeds its size limit"));
    }
    for (name, value) in &values {
        let field = manifest
            .workload
            .config
            .get(name)
            .ok_or_else(|| invalid("unknown workload configuration field"))?;
        let matches = match field.kind {
            ConfigType::String => value.as_str().is_some_and(|value| value.len() <= 16 * 1024),
            ConfigType::Integer => value
                .as_integer()
                .is_some_and(|value| value.unsigned_abs() < (1u64 << 53)),
            ConfigType::Boolean => value.is_bool(),
        };
        if !matches {
            return Err(invalid(format!(
                "invalid value for workload field `{name}`"
            )));
        }
    }
    for (name, field) in &manifest.workload.config {
        if field.required && !values.contains_key(name) {
            return Err(invalid(format!("missing required workload field `{name}`")));
        }
    }

    let mut resolved = ResolvedConfig {
        guest: values,
        http: BTreeMap::new(),
    };
    for (alias, binding) in &manifest.workload.http {
        let rule = &egress.expect("validated terminal rule").https[alias];
        let url = read_string(&resolved.guest, &binding.url_param)?;
        let parsed = validate_destination(&url, rule.http_scheme())
            .map_err(|_| invalid(format!("invalid URL for terminal `{alias}`")))?;
        if rule.destination.is_none()
            && validate_destination(&rule.url, rule.http_scheme())? != parsed
        {
            return Err(invalid(format!(
                "URL does not match the signed terminal `{alias}`"
            )));
        }
        let credential = binding
            .credential_param
            .as_ref()
            .map(|name| read_string(&resolved.guest, name))
            .transpose()?;
        if credential
            .as_ref()
            .is_some_and(|key| key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_graphic()))
        {
            return Err(invalid(format!(
                "invalid credential for terminal `{alias}`"
            )));
        }
        resolved.http.insert(
            alias.clone(),
            ResolvedHttp {
                url: parsed.to_string(),
                credential,
            },
        );
    }
    for binding in manifest.workload.http.values() {
        resolved.guest.remove(&binding.url_param);
        if let Some(key) = &binding.credential_param {
            resolved.guest.remove(key);
        }
    }
    Ok(resolved)
}

fn read_string(values: &BTreeMap<String, toml::Value>, name: &str) -> Result<String, PackError> {
    match values.get(name) {
        Some(toml::Value::String(value)) => Ok(value.clone()),
        _ => Err(invalid(format!("missing required string field `{name}`"))),
    }
}

/// Read deployment metadata from the same archive already verified by the caller.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_verified(
    file: &std::fs::File,
) -> Result<
    (
        ActrPackageManifest,
        Option<crate::egress::PackagePrivacyContract>,
        String,
    ),
    PackError,
> {
    use sha2::{Digest, Sha256};
    use std::io::Read as _;

    const MAX_METADATA_BYTES: usize = 1024 * 1024;
    let manifest = crate::read_actr_package_file_manifest(file)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut raw = Vec::new();
    archive
        .by_name("manifest.toml")?
        .take(MAX_METADATA_BYTES as u64 + 1)
        .read_to_end(&mut raw)?;
    if raw.len() > MAX_METADATA_BYTES {
        return Err(invalid("deployment manifest exceeds its size limit"));
    }
    let manifest_digest = hex::encode(Sha256::digest(&raw));
    let contract = manifest.read_privacy_contract_with(|path| {
        manifest.read_declared_file_from(file, path, MAX_METADATA_BYTES)
    })?;
    Ok((manifest, contract, manifest_digest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::egress::{DestinationMode, EgressPermissions, HttpsPermission};

    fn fixture() -> (ActrPackageManifest, EgressPermissions) {
        let manifest = ActrPackageManifest::from_toml(&format!(
            "{}\n{}",
            include_str!("../tests/fixtures/registration-v2.toml"),
            r#"
[workload.config]
model_url = { type = "string", required = true }
model_key = { type = "string", required = true }
search_url = { type = "string", required = true }
limit = { type = "integer", required = true }
enabled = { type = "boolean", required = true }

[workload.http.model]
url_param = "model_url"
credential_param = "model_key"

[workload.http.search]
url_param = "search_url"
"#
        ))
        .unwrap();
        let terminal = |scheme, bearer| HttpsPermission {
            json_body: false,
            query_policy: None,
            url: String::new(),
            destination: Some(DestinationMode::Deployment),
            scheme: Some(scheme),
            method: "POST".into(),
            required: true,
            data_classes: vec!["public".into()],
            streaming: false,
            bearer,
        };
        let egress = EgressPermissions {
            https: BTreeMap::from([
                ("model".into(), terminal(HttpScheme::Https, true)),
                ("search".into(), terminal(HttpScheme::Http, false)),
            ]),
            ..Default::default()
        };
        (manifest, egress)
    }

    fn values() -> BTreeMap<String, toml::Value> {
        toml::from_str(
            r#"
model_url = "https://model.example.com/inference"
model_key = "dummy-key"
search_url = "http://search.example.com/query"
limit = 100
enabled = false
"#,
        )
        .unwrap()
    }

    #[test]
    fn native_supports_configuration_without_managed_http_bindings() {
        let (mut manifest, _) = fixture();
        manifest.workload.profile = "actr.native/1".into();

        let error = validate_fields(&manifest.workload).unwrap_err();
        assert!(error.to_string().contains("managed HTTP terminal bindings"));

        manifest.workload.http.clear();
        manifest.workload.config.insert(
            "model_key".into(),
            toml::from_str("type = \"string\"\nrequired = true\nsensitive = true").unwrap(),
        );
        validate_fields(&manifest.workload).unwrap();
        let fields = profile_fields(&manifest, None);
        assert_eq!(
            fields
                .iter()
                .find(|field| field.name == "model_key")
                .unwrap()
                .input,
            "password",
        );
        let resolved = resolve(&manifest, None, values()).unwrap();
        assert_eq!(resolved.guest["enabled"].as_bool(), Some(false));
        assert!(resolved.http.is_empty());
        assert_eq!(resolved.guest["model_key"].as_str(), Some("dummy-key"));
    }

    #[test]
    fn resolves_typed_parameters_and_keeps_credentials_out_of_guest() {
        let (manifest, egress) = fixture();
        let resolved = resolve(&manifest, Some(&egress), values()).unwrap();
        assert_eq!(resolved.guest.len(), 2);
        assert_eq!(resolved.guest["enabled"].as_bool(), Some(false));
        assert_eq!(resolved.guest["limit"].as_integer(), Some(100));
        assert_eq!(
            resolved.http["model"].credential.as_deref(),
            Some("dummy-key")
        );
        assert!(resolved.http["search"].credential.is_none());

        let fields = profile_fields(&manifest, Some(&egress));
        assert_eq!(
            fields
                .iter()
                .find(|field| field.name == "model_key")
                .unwrap()
                .input,
            "password"
        );
        let search = fields
            .iter()
            .find(|field| field.name == "search_url")
            .unwrap();
        assert_eq!(
            search.constraints.as_ref().unwrap().allowed_schemes,
            [HttpScheme::Http]
        );
    }

    #[test]
    fn signed_privacy_contract_requires_a_matching_scheme_and_binding() {
        let (mut manifest, _) = fixture();
        manifest.host.required_capabilities = vec!["net.http".into(), "net.https".into()];
        let privacy = |search_bearer| {
            format!(
                r#"[privacy_contract]
schema_version = 2
release_id = "{}"
[[privacy_contract.actr_role]]
role = "self"
actr_type = "{}"
[[privacy_contract.terminal]]
alias = "model"
source = "self"
destination = "deployment"
scheme = "https"
method = "POST"
required = true
data_classes = ["public"]
bearer = true
[[privacy_contract.terminal]]
alias = "search"
source = "self"
destination = "deployment"
scheme = "http"
method = "POST"
required = true
data_classes = ["public"]
bearer = {search_bearer}
"#,
                manifest.actr_type(),
                manifest.actr_type()
            )
        };
        let good = privacy(false);
        let bad = privacy(true);
        let http_stream = format!("{good}streaming = true\n");
        let package_file = |document: &str| crate::PackageFileEntry {
            path: crate::egress::PRIVACY_CONTRACT_PATH.into(),
            role: "contract".into(),
            media_type: "application/toml".into(),
            size: document.len() as u64,
            sha256: crate::util::sha256_hex(document.as_bytes()),
        };
        manifest.files.push(package_file(&good));
        assert!(
            manifest
                .read_privacy_contract_with(|_| Ok(good.as_bytes().to_vec()))
                .is_ok()
        );
        *manifest.files.last_mut().unwrap() = package_file(&http_stream);
        let err = manifest
            .read_privacy_contract_with(|_| Ok(http_stream.as_bytes().to_vec()))
            .expect_err("HTTP streams must be rejected");
        assert!(err.to_string().contains("requires HTTPS"));
        *manifest.files.last_mut().unwrap() = package_file(&bad);
        assert!(
            manifest
                .read_privacy_contract_with(|_| Ok(bad.as_bytes().to_vec()))
                .is_err()
        );
    }

    #[test]
    fn stream_bindings_use_the_signed_destination_and_keep_secrets_on_the_host() {
        let (mut manifest, mut egress) = fixture();
        egress.https.get_mut("model").unwrap().streaming = true;
        let url = "https://model.example.com/inference";
        for fixed in [false, true] {
            if fixed {
                let rule = egress.https.get_mut("model").unwrap();
                rule.destination = None;
                rule.url = url.into();
            }
            let config = resolve(&manifest, Some(&egress), values()).unwrap();
            assert_eq!(config.http["model"].url, url);
            assert_eq!(
                config.http["model"].credential.as_deref(),
                Some("dummy-key")
            );
            assert!(!config.guest.contains_key("model_url"));
            assert!(!config.guest.contains_key("model_key"));
        }
        let mut wrong = values();
        wrong.insert("model_url".into(), "https://model.example.com/other".into());
        assert!(resolve(&manifest, Some(&egress), wrong).is_err());

        manifest
            .workload
            .http
            .get_mut("model")
            .unwrap()
            .credential_param = None;
        let err = validate_terminals(&manifest.workload, Some(&egress)).unwrap_err();
        assert!(
            err.to_string()
                .contains("credential binding does not match terminal `model`")
        );
        egress.https.get_mut("model").unwrap().bearer = false;
        validate_terminals(&manifest.workload, Some(&egress)).unwrap();
    }

    #[test]
    fn rejects_missing_unknown_or_mismatched_configuration() {
        let (manifest, egress) = fixture();
        let mut configured = values();
        configured.remove("model_key");
        assert!(resolve(&manifest, Some(&egress), configured).is_err());
        let mut configured = values();
        configured.insert("other".into(), toml::Value::Boolean(true));
        assert!(resolve(&manifest, Some(&egress), configured).is_err());
        let mut configured = values();
        configured.insert("limit".into(), toml::Value::String("100".into()));
        assert!(resolve(&manifest, Some(&egress), configured).is_err());
        let mut configured = values();
        configured.insert(
            "model_url".into(),
            toml::Value::String("http://model.example.com/inference".into()),
        );
        assert!(resolve(&manifest, Some(&egress), configured).is_err());
    }
}
