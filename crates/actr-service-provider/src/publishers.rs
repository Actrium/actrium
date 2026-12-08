use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use reqwest::{Client, Response, Url};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    catalog::{Catalog, validate_digest, verify_front_selection},
    protocol::{Artifact, Package, PublishedRelease},
};

const MAX_CATALOG_BYTES: usize = 2 * 1024 * 1024;
const MAX_DESCRIPTOR_BYTES: usize = 1024 * 1024;

/// The embedding host owns Publisher identity pins and key rotation policy.
#[async_trait::async_trait]
pub trait PublisherTrust: Send + Sync {
    async fn accept_profile(
        &self,
        domain: &str,
        descriptor: &[u8],
        allow_new: bool,
    ) -> Result<TrustedKey>;

    async fn package_key(&self, domain: &str, key_id: &str) -> Result<TrustedKey>;

    async fn refresh_registered_domain(&self, domain: &str) -> Result<()>;
}

pub struct TrustedKey {
    pub key_id: String,
    pub public_key: String,
}

#[derive(Clone, Serialize)]
pub struct PublisherSummary {
    pub id: Uuid,
    pub name: String,
    pub url: Url,
    pub key_id: String,
}

pub struct Publisher {
    pub summary: PublisherSummary,
    pub public_key: String,
    pub token: String,
}

#[derive(Deserialize)]
pub struct RegisterPublisher {
    pub name: String,
    pub url: Url,
    pub token: String,
}

pub(crate) fn validate_access_token(token: &str) -> Result<()> {
    ensure!(!token.is_empty(), "Publisher access token is required");
    ensure!(
        token.len() <= 1024 && token.bytes().all(|b| b.is_ascii_graphic()),
        "Publisher access token must contain at most 1024 non-space ASCII characters"
    );
    Ok(())
}

impl RegisterPublisher {
    pub fn validate(self) -> Result<Publisher> {
        let name = self.name.trim();
        ensure!(
            !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control),
            "Publisher name must contain 1 to 128 bytes"
        );
        ensure!(
            self.url.scheme() == "https"
                && self.url.host_str().is_some()
                && self.url.path() == "/"
                && self.url.username().is_empty()
                && self.url.password().is_none()
                && self.url.query().is_none()
                && self.url.fragment().is_none(),
            "Publisher URL must be an HTTPS origin without credentials, a path, or a query"
        );
        validate_access_token(&self.token)?;
        Ok(Publisher {
            summary: PublisherSummary {
                id: Uuid::new_v4(),
                name: name.into(),
                url: self.url,
                key_id: String::new(),
            },
            public_key: String::new(),
            token: self.token,
        })
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Release {
    #[serde(rename = "type")]
    pub actor_type: String,
    pub sha256: String,
    pub profile: String,
    pub size: u64,
    pub signing_key_id: String,
}

impl Release {
    fn is_service(&self) -> bool {
        matches!(
            self.profile.as_str(),
            "actr.component/1" | "actr.container/1" | "actr.native/1"
        )
    }

    fn is_front(&self) -> bool {
        self.profile == "keel.guest/1"
    }

    fn validate(&self) -> Result<()> {
        validate_digest(&self.sha256)?;
        actr_protocol::ActrType::from_string_repr(&self.actor_type)?;
        ensure!(
            self.signing_key_id
                .strip_prefix("actr-pub-")
                .is_some_and(|suffix| suffix.len() == 16
                    && suffix
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
            "invalid package signing key ID"
        );
        ensure!(
            self.size > 0 && self.size <= self.limit(),
            "released archive size exceeds the Workload Profile limit"
        );
        Ok(())
    }

    fn limit(&self) -> u64 {
        if self.profile == "actr.container/1" {
            actr_pack::oci::OciLimits::default().archive_bytes
        } else {
            actr_pack::DEFAULT_MAX_VERIFIED_ENTRY_BYTES as u64
        }
    }
}

pub struct ConsolePublishers {
    client: Client,
    trust: Arc<dyn PublisherTrust>,
}

impl ConsolePublishers {
    pub fn new(trust: Arc<dyn PublisherTrust>) -> Result<Self> {
        Ok(Self {
            client: Client::builder()
                .use_rustls_tls()
                .connect_timeout(Duration::from_secs(8))
                .timeout(Duration::from_secs(120))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            trust,
        })
    }

    async fn accept_origin(&self, publisher: &Publisher, allow_new: bool) -> Result<TrustedKey> {
        let domain = publisher
            .summary
            .url
            .host_str()
            .context("Publisher origin has no host")?;
        let endpoint = publisher.summary.url.join(".well-known/actr")?;
        let response = self
            .client
            .get(endpoint)
            .timeout(Duration::from_secs(12))
            .send()
            .await?
            .error_for_status()?;
        let descriptor = read_bounded(response, MAX_DESCRIPTOR_BYTES).await?;
        self.trust
            .accept_profile(domain, &descriptor, allow_new)
            .await
    }

    pub async fn connect(&self, publisher: &mut Publisher) -> Result<()> {
        self.releases(publisher).await?;
        let key = self.accept_origin(publisher, true).await?;
        publisher.summary.key_id = key.key_id;
        publisher.public_key = key.public_key;
        Ok(())
    }

    pub async fn releases(&self, publisher: &Publisher) -> Result<Vec<Release>> {
        validate_access_token(&publisher.token)?;
        let endpoint = publisher.summary.url.join("actr/publisher/v1/packages")?;
        let request = self
            .client
            .get(endpoint)
            .timeout(Duration::from_secs(12))
            .bearer_auth(&publisher.token);
        let response = request.send().await?;
        ensure!(
            response.status().is_success(),
            "Publisher package inventory returned HTTP {}",
            response.status()
        );
        let releases: Vec<Release> =
            serde_json::from_slice(&read_bounded(response, MAX_CATALOG_BYTES).await?)
                .context("Publisher returned an invalid release inventory")?;
        let releases = releases
            .into_iter()
            .filter(|release| release.is_service() || release.is_front())
            .collect::<Vec<_>>();
        for release in &releases {
            release.validate()?;
        }
        Ok(releases)
    }

    pub async fn prepare(
        &self,
        publisher: &Publisher,
        service_digest: &str,
        front_digest: Option<&str>,
        catalog: &Catalog,
    ) -> Result<Package> {
        validate_digest(service_digest)?;
        if let Some(digest) = front_digest {
            validate_digest(digest)?;
        }
        let releases = self.releases(publisher).await?;
        let service = releases
            .iter()
            .find(|release| release.sha256 == service_digest && release.is_service())
            .context("selected Service release is no longer available from this Publisher")?;
        let service_artifact = self.cache_release(publisher, service, catalog).await?;
        let front = if let Some(digest) = front_digest {
            let release = releases
                .iter()
                .find(|release| release.sha256 == digest && release.is_front())
                .context("selected Front release is no longer available from this Publisher")?;
            let artifact = self.cache_release(publisher, release, catalog).await?;
            let path = catalog.path(&artifact.sha256)?;
            let service = service_artifact.clone();
            tokio::task::spawn_blocking(move || verify_front_selection(&path, &service)).await??;
            Some(artifact)
        } else {
            None
        };
        Ok(Package {
            name: service.actor_type.clone(),
            profile: service.profile.clone(),
            service: service_artifact,
            front,
            publisher_id: Some(publisher.summary.id),
        })
    }

    async fn cache_release(
        &self,
        publisher: &Publisher,
        release: &Release,
        catalog: &Catalog,
    ) -> Result<Artifact> {
        let actor_type = actr_protocol::ActrType::from_string_repr(&release.actor_type)?;
        if publisher.summary.url.host_str() == Some(actor_type.publisher.as_str()) {
            // Refresh under the original registry pins before resolving rotated keys.
            self.accept_origin(publisher, false).await?;
        } else {
            // A distribution endpoint may host packages from other Publishers.
            // Those identities must already be trusted by the embedding host.
            self.trust
                .refresh_registered_domain(&actor_type.publisher)
                .await?;
        }
        let key = self
            .trust
            .package_key(&actor_type.publisher, &release.signing_key_id)
            .await?;
        ensure!(
            key.key_id == release.signing_key_id,
            "Publisher signing key ID mismatch"
        );
        let expected = Artifact {
            sha256: release.sha256.clone(),
            actor_type: release.actor_type.clone(),
            public_key: key.public_key,
            key_id: key.key_id,
        };
        let href = publisher
            .summary
            .url
            .join(&format!("actr/publisher/v1/packages/{}", release.sha256))?;
        let request = self.client.get(href).bearer_auth(&publisher.token);
        catalog
            .cache_release(
                PublishedRelease {
                    artifact: expected,
                    profile: release.profile.clone(),
                    size: release.size,
                },
                request,
            )
            .await
    }
}

async fn read_bounded(mut response: Response, limit: usize) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= limit.saturating_sub(body.len()),
            "Publisher response exceeds its size limit"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publisher_registration_requires_no_manual_key() -> Result<()> {
        let input: RegisterPublisher = serde_json::from_value(serde_json::json!({
            "name": "Example Publisher", "url": "https://publisher.example/", "token": "read-token"
        }))?;
        let publisher = input.validate()?;
        assert_eq!(publisher.summary.name, "Example Publisher");
        assert!(publisher.public_key.is_empty());
        assert!(publisher.summary.key_id.is_empty());
        Ok(())
    }

    #[test]
    fn publisher_access_token_is_required_and_must_be_valid() {
        assert!(validate_access_token("").is_err());
        assert!(validate_access_token("   ").is_err());
        assert!(validate_access_token("token with spaces").is_err());
        assert!(validate_access_token(&"a".repeat(1025)).is_err());
        assert!(validate_access_token("apt_valid-token_123").is_ok());
        let input = serde_json::json!({
            "name": "Example Publisher", "url": "https://publisher.example/", "token": ""
        });
        let publisher: RegisterPublisher = serde_json::from_value(input).unwrap();
        assert!(publisher.validate().is_err());
    }

    #[test]
    fn release_requires_a_canonical_signing_key_id() -> Result<()> {
        let mut release = Release {
            actor_type: "publisher.example/service@1.0.0".into(),
            sha256: "a".repeat(64),
            profile: "actr.component/1".into(),
            size: 1,
            signing_key_id: "actr-pub-0123456789abcdef".into(),
        };
        release.validate()?;
        release.signing_key_id = "invalid".into();
        assert!(release.validate().is_err());
        Ok(())
    }
}
