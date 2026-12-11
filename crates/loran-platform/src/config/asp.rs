//! Configuration for the ASP listener hosted by Loran.

use std::{collections::BTreeMap, net::SocketAddr, path::PathBuf};

use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AspServiceConfig {
    pub listen: SocketAddr,
    pub public_url: String,
    pub database: PathBuf,
    pub catalog: Option<PathBuf>,
    pub tls_certificate: PathBuf,
    pub tls_private_key: PathBuf,
    pub agent_ca: PathBuf,
    pub agent_ca_key: PathBuf,
    pub loran_url: String,
    pub loran_password_file: PathBuf,
    pub loran_ca: Option<PathBuf>,
    pub realm_signing_keys: PathBuf,
    /// Exact Service digest to allowed public HTTPS aliases and URLs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub public_https: BTreeMap<String, BTreeMap<String, String>>,
    pub workload_config_key_file: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub http_terminals: actr_protocol::managed_egress::ManagedHttpGrants,
}

impl AspServiceConfig {
    pub(super) fn validate(&self, errors: &mut Vec<String>) {
        for (name, value) in [
            ("public_url", &self.public_url),
            ("loran_url", &self.loran_url),
        ] {
            if !Url::parse(value).is_ok_and(|url| {
                url.scheme() == "https"
                    && url.host().is_some()
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && url.username().is_empty()
                    && url.password().is_none()
            }) {
                errors.push(format!("services.asp.{name} must be an HTTPS origin"));
            }
        }
        for (digest, terminals) in &self.public_https {
            if digest.len() != 64
                || !digest
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            {
                errors.push(
                    "services.asp.public_https keys must be lowercase SHA-256 digests".into(),
                );
            }
            for (alias, address) in terminals {
                if alias.is_empty()
                    || alias.trim() != alias
                    || !Url::parse(address).is_ok_and(|url| {
                        url.scheme() == "https"
                            && matches!(url.host(), Some(url::Host::Domain(_)))
                            && url.port_or_known_default() == Some(443)
                            && url.fragment().is_none()
                            && url.username().is_empty()
                            && url.password().is_none()
                    })
                {
                    errors.push(format!(
                        "invalid public HTTPS grant for Service {digest}, alias {alias}"
                    ));
                }
            }
        }
        if self.listen.port() == 0 {
            errors.push("services.asp.listen requires a fixed port".into());
        }
    }
}
