//! Validation and encryption of instance configuration held by ASP.

use std::{collections::BTreeMap, fs::File, path::Path};

use actr_protocol::managed_egress::ManagedHttpTerminal;
use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, AeadCore, OsRng, Payload},
};
use anyhow::{Context as _, Result, ensure};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;

use crate::protocol::WorkloadConfig;

// Seal the exact grants with the submitted values. A terminal URL can itself be sensitive.
#[derive(Default, Deserialize, Serialize)]
pub(crate) struct PreparedConfig {
    pub(crate) values: WorkloadConfig,
    pub(crate) terminals: BTreeMap<String, ManagedHttpTerminal>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct SealedConfig {
    nonce: [u8; 12],
    ciphertext: Vec<u8>,
}

pub(crate) struct ConfigKey {
    encryption: Aes256Gcm,
    hmac_key: [u8; 32],
}

impl ConfigKey {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        let key = hex::decode(std::fs::read_to_string(path)?.trim())?;
        ensure!(
            key.len() == 32,
            "ASP workload configuration key must be 32 bytes in hex"
        );
        let derivation = Hkdf::<Sha256>::new(Some(b"actr-asp-workload-config-v1"), &key);
        let mut encryption_key = [0; 32];
        let mut hmac_key = [0; 32];
        derivation
            .expand(b"encryption", &mut encryption_key)
            .expect("valid HKDF length");
        derivation
            .expand(b"request-fingerprint", &mut hmac_key)
            .expect("valid HKDF length");
        Ok(Self {
            encryption: Aes256Gcm::new((&encryption_key).into()),
            hmac_key,
        })
    }

    pub(crate) fn fingerprint(&self, request: &impl Serialize) -> Result<String> {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&self.hmac_key)?;
        mac.update(&serde_json::to_vec(request)?);
        Ok(format!(
            "hmac-sha256:{}",
            hex::encode(mac.finalize().into_bytes())
        ))
    }

    pub(crate) fn seal(
        &self,
        service: Uuid,
        digest: &str,
        config: &PreparedConfig,
    ) -> Result<SealedConfig> {
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let aad = format!("workload-config/v1/{service}/{digest}");
        let data = serde_json::to_vec(config)?;
        let ciphertext = self
            .encryption
            .encrypt(
                &nonce,
                Payload {
                    msg: &data,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| anyhow::anyhow!("could not encrypt workload configuration"))?;
        Ok(SealedConfig {
            nonce: nonce.into(),
            ciphertext,
        })
    }

    pub(crate) fn open(
        &self,
        service: Uuid,
        digest: &str,
        sealed: &SealedConfig,
    ) -> Result<PreparedConfig> {
        let aad = format!("workload-config/v1/{service}/{digest}");
        let plaintext = self
            .encryption
            .decrypt(
                Nonce::from_slice(&sealed.nonce),
                Payload {
                    msg: &sealed.ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| anyhow::anyhow!("could not decrypt workload configuration"))?;
        serde_json::from_slice(&plaintext).context("invalid sealed workload configuration")
    }
}

pub(crate) fn normalize_grants(
    grants: &mut actr_protocol::managed_egress::ManagedHttpGrants,
) -> Result<()> {
    use actr_pack::egress::{HttpScheme, validate_destination};

    for packages in grants.values_mut() {
        for (digest, terminals) in packages {
            asp_protocol::artifact::validate_digest(digest)?;
            for (alias, grant) in terminals {
                let scheme = if grant.url.starts_with("http://") {
                    HttpScheme::Http
                } else {
                    HttpScheme::Https
                };
                ensure!(
                    !grant.bearer || scheme == HttpScheme::Https,
                    "HTTP resource pool grants cannot carry credentials"
                );
                grant.url = validate_destination(&grant.url, scheme)
                    .with_context(|| format!("invalid resource pool URL for terminal `{alias}`"))?
                    .to_string();
            }
        }
    }
    Ok(())
}

pub(crate) fn validate(
    file: &File,
    values: &WorkloadConfig,
    grants: Option<&BTreeMap<String, ManagedHttpTerminal>>,
) -> Result<BTreeMap<String, ManagedHttpTerminal>> {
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
    resolved
        .http
        .into_iter()
        .map(|(alias, binding)| {
            let signed = &rules.expect("validated terminal").https[&alias];
            let grant = grants
                .and_then(|rules| rules.get(&alias))
                .filter(|grant| {
                    grant.url == binding.url
                        && grant.method == signed.method
                        && grant.data_classes == signed.data_classes
                        && grant.bearer == signed.bearer
                })
                .with_context(|| format!("no exact resource pool grant for terminal `{alias}`"))?;
            Ok((alias, grant.clone()))
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn test_config() -> PreparedConfig {
    let url = "https://search.example.com/private-endpoint";
    PreparedConfig {
        values: WorkloadConfig(BTreeMap::from([
            ("url".into(), url.into()),
            ("token".into(), "test-credential".into()),
        ])),
        terminals: BTreeMap::from([(
            "search".into(),
            ManagedHttpTerminal {
                url: url.into(),
                method: "GET".into(),
                data_classes: vec!["public".into()],
                bearer: true,
            },
        )]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_is_encrypted_and_bound_to_its_service_and_package() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("key");
        std::fs::write(&path, "ab".repeat(32)).unwrap();
        let key = ConfigKey::read(&path).unwrap();
        let service = Uuid::new_v4();
        let config = test_config();
        let sealed = key.seal(service, "package", &config).unwrap();
        let stored = serde_json::to_string(&sealed).unwrap();
        assert!(!stored.contains("test-credential"));
        assert!(!stored.contains("private-endpoint"));
        let opened = key.open(service, "package", &sealed).unwrap();
        assert_eq!(opened.values.0, config.values.0);
        assert_eq!(opened.terminals, config.terminals);
        assert!(key.open(Uuid::new_v4(), "package", &sealed).is_err());
        assert!(key.open(service, "other", &sealed).is_err());
        assert_eq!(
            key.fingerprint(&config.values).unwrap(),
            key.fingerprint(&config.values).unwrap()
        );
    }
}
