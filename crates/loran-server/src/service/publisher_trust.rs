//! Publisher Profile verification for the embedded ASP.

use actr_protocol::{AuthorityDescriptor, uri::ActrUri};
use actr_service_provider::publishers::{PublisherTrust, TrustedKey};
use anyhow::{Context, Result, ensure};
use loran_publisher_registry::{PublisherRegistryManager, manager::PackageSigningKey};
use sqlx::SqlitePool;

pub(super) struct LoranPublisherTrust {
    pool: SqlitePool,
    max_publishers: u32,
}

impl LoranPublisherTrust {
    pub(super) fn new(pool: SqlitePool, max_publishers: u32) -> Self {
        Self {
            pool,
            max_publishers,
        }
    }

    fn registry(&self) -> PublisherRegistryManager {
        PublisherRegistryManager::new(self.pool.clone()).with_max_publishers(self.max_publishers)
    }
}

#[async_trait::async_trait]
impl PublisherTrust for LoranPublisherTrust {
    async fn accept_profile(
        &self,
        domain: &str,
        descriptor: &[u8],
        allow_new: bool,
    ) -> Result<TrustedKey> {
        let canonical = loran_publisher_registry::reserved::canonical_publisher_domain(domain)?;
        ensure!(canonical == domain, "Publisher domain is not canonical");
        let descriptor: AuthorityDescriptor =
            serde_json::from_slice(descriptor).context("invalid Publisher authority descriptor")?;
        let authority = ActrUri::from_domain(domain).map_err(anyhow::Error::msg)?;
        descriptor
            .validate_for(&authority)
            .context("Publisher authority does not match the requested domain")?;
        let profile = descriptor
            .publisher
            .context("Publisher does not publish a signed Publisher Profile")?;
        let keys = profile
            .verify(domain, chrono::Utc::now())
            .context("Publisher Profile verification failed")?;
        let manager = self.registry();
        let record = if allow_new {
            manager.register_publisher(domain, &profile, &keys).await?
        } else {
            manager.refresh_publisher(domain, &profile, &keys).await?
        };
        Ok(TrustedKey {
            key_id: record.key_id,
            public_key: record.public_key,
        })
    }

    async fn package_key(&self, domain: &str, key_id: &str) -> Result<TrustedKey> {
        let manager = self.registry();
        let key = match manager.package_signing_key(domain, key_id).await? {
            PackageSigningKey::Trusted(key) => key,
            PackageSigningKey::Untrusted => {
                anyhow::bail!("Package Publisher {domain} is not registered in Publisher Registry")
            }
        };
        let profile = key
            .profile
            .context("Publisher has no accepted Publisher Profile")?;
        let profile: actr_protocol::PublisherProfile = serde_json::from_value(profile)?;
        profile
            .verify(domain, chrono::Utc::now())
            .context("Accepted Publisher Profile is no longer valid")?;
        Ok(TrustedKey {
            key_id: key.key_id,
            public_key: key.public_key,
        })
    }

    async fn refresh_registered_domain(&self, domain: &str) -> Result<()> {
        let canonical = loran_publisher_registry::reserved::canonical_publisher_domain(domain)?;
        // Check registration before making an outbound request for a release's publisher.
        self.registry()
            .resolve_by_name(&canonical)
            .await
            .context("Package Publisher is not registered in Publisher Registry")?;
        let url = format!("https://{canonical}/.well-known/actr");
        let descriptor = platform::net::fetch_public_json(&url, 0).await?;
        self.accept_profile(&canonical, &descriptor, false).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::SigningKey;
    use serde_json::{Value, json};

    fn descriptor(
        domain: &str,
        sequence: u64,
        root: &SigningKey,
        package_keys: &[(&SigningKey, &str)],
    ) -> Vec<u8> {
        let member = |id: String, key: &SigningKey, status: &str| {
            json!({
                "id": id, "algorithm": "Ed25519", "public_key": STANDARD.encode(key.verifying_key().to_bytes()), "status": status,
            })
        };
        let now = chrono::Utc::now();
        let mut profile = json!({
            "schema": "actr.publisher/v1", "sequence": sequence, "domain": domain,
            "profile_signing_keys": [member("root".into(), root, "active")],
            "keys": package_keys.iter().map(|(key, status)| member(actr_pack::compute_key_id(&key.verifying_key().to_bytes()), key, status)).collect::<Vec<_>>(),
            "profile_issued_at": (now - chrono::Duration::minutes(1)).to_rfc3339(),
            "profile_expires_at": (now + chrono::Duration::days(1)).to_rfc3339(),
        });
        actr_protocol::app_profile::sign_document(&mut profile, "root", root);
        serde_json::to_vec(&json!({
            "version": 1, "authority": format!("actr://{domain}"),
            "services": [{"rel":"contracts", "href":format!("https://{domain}/contracts")}],
            "publisher":profile,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn pins_profiles_resolves_rotated_keys_and_rejects_identity_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let database = platform::storage::db::Database::new(dir.path()).await?;
        let trust = LoranPublisherTrust::new(database.get_pool().clone(), 10);
        let root = SigningKey::from_bytes(&[1; 32]);
        let other_root = SigningKey::from_bytes(&[2; 32]);
        let first = SigningKey::from_bytes(&[3; 32]);
        let second = SigningKey::from_bytes(&[4; 32]);
        let domain = "publisher.example";
        let first_id = actr_pack::compute_key_id(&first.verifying_key().to_bytes());
        let second_id = actr_pack::compute_key_id(&second.verifying_key().to_bytes());
        let initial = descriptor(domain, 1, &root, &[(&first, "active")]);
        assert_eq!(
            trust.accept_profile(domain, &initial, true).await?.key_id,
            first_id
        );
        assert_eq!(trust.package_key(domain, &first_id).await?.key_id, first_id);
        assert!(trust.package_key(domain, &second_id).await.is_err());
        assert!(
            trust
                .accept_profile("other.example", &initial, true)
                .await
                .is_err()
        );

        let mut tampered: Value = serde_json::from_slice(&initial)?;
        tampered["publisher"]["sequence"] = json!(2);
        assert!(
            trust
                .accept_profile(domain, &serde_json::to_vec(&tampered)?, false)
                .await
                .is_err()
        );
        let mut expired: Value = serde_json::from_slice(&initial)?;
        expired["publisher"]["profile_expires_at"] =
            json!((chrono::Utc::now() - chrono::Duration::minutes(1)).to_rfc3339());
        actr_protocol::app_profile::sign_document(&mut expired["publisher"], "root", &root);
        assert!(
            trust
                .accept_profile(domain, &serde_json::to_vec(&expired)?, false)
                .await
                .is_err()
        );
        let rotated = descriptor(
            domain,
            2,
            &root,
            &[(&first, "retired"), (&second, "active")],
        );
        trust.accept_profile(domain, &rotated, false).await?;
        assert_eq!(
            trust.package_key(domain, &second_id).await?.key_id,
            second_id
        );
        assert_eq!(trust.package_key(domain, &first_id).await?.key_id, first_id);
        assert!(trust.accept_profile(domain, &initial, false).await.is_err());
        let revoked = descriptor(domain, 3, &root, &[(&second, "active")]);
        trust.accept_profile(domain, &revoked, false).await?;
        assert!(trust.package_key(domain, &first_id).await.is_err());
        let changed = descriptor(domain, 4, &other_root, &[(&second, "active")]);
        assert!(trust.accept_profile(domain, &changed, false).await.is_err());
        assert_eq!(
            trust.package_key(domain, &second_id).await?.key_id,
            second_id
        );
        assert!(
            trust
                .accept_profile(
                    "unknown.example",
                    &descriptor("unknown.example", 1, &root, &[(&first, "active")]),
                    false
                )
                .await
                .is_err()
        );
        Ok(())
    }
}
