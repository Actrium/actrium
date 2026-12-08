use std::time::Duration;

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::VerifyingKey;
use reqwest::{Client, Response, Url};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    catalog::{Catalog, validate_digest, verify_front_selection},
    protocol::{Artifact, Package, PublishedRelease},
};

const MAX_CATALOG_BYTES: usize = 2 * 1024 * 1024;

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
    pub public_key: String,
    pub token: String,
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
        ensure!(
            self.token.len() <= 1024 && self.token.bytes().all(|b| b.is_ascii_graphic()),
            "Publisher token is invalid"
        );
        let raw: [u8; 32] = STANDARD
            .decode(self.public_key.trim())
            .context("Publisher key must be base64-encoded")?
            .try_into()
            .map_err(|_| anyhow::anyhow!("Publisher public key must be 32 bytes"))?;
        VerifyingKey::from_bytes(&raw).context("invalid Ed25519 public key")?;
        Ok(Publisher {
            summary: PublisherSummary {
                id: Uuid::new_v4(),
                name: name.into(),
                url: self.url,
                key_id: actr_pack::compute_key_id(&raw),
            },
            public_key: STANDARD.encode(raw),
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
}

impl ConsolePublishers {
    pub fn new() -> Result<Self> {
        Ok(Self {
            client: Client::builder()
                .use_rustls_tls()
                .connect_timeout(Duration::from_secs(8))
                .timeout(Duration::from_secs(120))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
        })
    }

    pub async fn releases(&self, publisher: &Publisher) -> Result<Vec<Release>> {
        let endpoint = publisher.summary.url.join("actr/publisher/v1/packages")?;
        let mut request = self.client.get(endpoint).timeout(Duration::from_secs(12));
        if !publisher.token.is_empty() {
            request = request.bearer_auth(&publisher.token);
        }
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
        let expected = Artifact {
            sha256: release.sha256.clone(),
            actor_type: release.actor_type.clone(),
            public_key: publisher.public_key.clone(),
            key_id: publisher.summary.key_id.clone(),
        };
        let href = publisher
            .summary
            .url
            .join(&format!("actr/publisher/v1/packages/{}", release.sha256))?;
        let mut request = self.client.get(href);
        if !publisher.token.is_empty() {
            request = request.bearer_auth(&publisher.token);
        }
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
