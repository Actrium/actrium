use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use reqwest::{Client, Response, Url};
use serde::{Deserialize, Serialize};
use url::Host;
use uuid::Uuid;

use asp_protocol::artifact::validate_digest;

use crate::{
    catalog::{Catalog, verify_front_selection},
    package_profile::{self, VerifiedProfile},
    protocol::{Artifact, Package, PublishedRelease},
};

pub(crate) const MAX_CATALOG_BYTES: usize = 2 * 1024 * 1024;
const MAX_DESCRIPTOR_BYTES: usize = 1024 * 1024;
const PACKAGE_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);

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
}

#[derive(Deserialize)]
pub struct RegisterPublisher {
    pub name: String,
    pub url: Url,
}

impl RegisterPublisher {
    pub fn validate(self) -> Result<Publisher> {
        let name = self.name.trim();
        ensure!(
            !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control),
            "Publisher name must contain 1 to 128 bytes"
        );
        let Some(Host::Domain(domain)) = self.url.host() else {
            anyhow::bail!("Publisher URL must use a DNS domain name");
        };
        let domain_lower = domain.trim_end_matches('.').to_ascii_lowercase();
        ensure!(
            self.url.scheme() == "https"
                && self.url.port().is_none_or(|port| port == 443)
                && self.url.path() == "/"
                && self.url.username().is_empty()
                && self.url.password().is_none()
                && self.url.query().is_none()
                && self.url.fragment().is_none()
                && domain_lower != "localhost"
                && !domain_lower.ends_with(".localhost")
                && !domain_lower.ends_with(".local")
                && !domain_lower.ends_with(".internal"),
            "Publisher URL must be a public HTTPS origin without credentials, custom port, path, or query"
        );
        Ok(Publisher {
            summary: PublisherSummary {
                id: Uuid::new_v4(),
                name: name.into(),
                url: self.url,
                key_id: String::new(),
            },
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_href: Option<String>,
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
            self.size > 0 && self.size <= actr_pack::MAX_ARCHIVE_BYTES,
            "released archive size exceeds the Workload Profile limit"
        );
        Ok(())
    }
}

pub struct ConsolePublishers {
    trust: Arc<dyn PublisherTrust>,
}

impl ConsolePublishers {
    pub fn new(trust: Arc<dyn PublisherTrust>) -> Result<Self> {
        Ok(Self { trust })
    }

    async fn pinned_client(&self, url: &Url, timeout: Duration) -> Result<Client> {
        #[cfg(test)]
        if url.scheme() == "http" && url.host_str() == Some("127.0.0.1") {
            return Ok(Client::builder().no_proxy().timeout(timeout).build()?);
        }
        ensure!(
            url.scheme() == "https" && url.username().is_empty() && url.password().is_none(),
            "Publisher URL must use credential-free HTTPS"
        );
        let port = url.port_or_known_default().unwrap_or(443);
        let (domain, addresses) = match url.host() {
            Some(Host::Domain(domain)) => {
                let mut addresses: Vec<IpAddr> = tokio::net::lookup_host((domain, port))
                    .await
                    .with_context(|| format!("DNS lookup of {domain} failed"))?
                    .map(|addr| addr.ip())
                    .collect();
                addresses.sort_unstable();
                addresses.dedup();
                (domain, addresses)
            }
            _ => anyhow::bail!("Publisher URL must use a DNS domain name"),
        };
        ensure!(
            !addresses.is_empty(),
            "Publisher host {domain} has no address records"
        );
        let allowed = |ip: IpAddr| {
            #[cfg(test)]
            if ip.is_loopback() {
                return true;
            }
            !actr_protocol::uri::is_forbidden_address(ip)
        };
        ensure!(
            addresses.iter().all(|ip| allowed(*ip)),
            "Publisher host {domain} resolves to a non-public address"
        );
        let resolved: Vec<SocketAddr> = addresses
            .into_iter()
            .map(|ip| SocketAddr::new(ip, port))
            .collect();
        Ok(Client::builder()
            .use_rustls_tls()
            .https_only(true)
            .no_proxy()
            .connect_timeout(Duration::from_secs(8))
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(domain, &resolved)
            .build()?)
    }

    async fn accept_origin(&self, publisher: &Publisher, allow_new: bool) -> Result<TrustedKey> {
        let domain = publisher
            .summary
            .url
            .host_str()
            .context("Publisher origin has no host")?;
        let endpoint = publisher.summary.url.join(".well-known/actr")?;
        let client = self
            .pinned_client(&endpoint, Duration::from_secs(12))
            .await?;
        let response = client.get(endpoint).send().await?.error_for_status()?;
        let descriptor = read_bounded(response, MAX_DESCRIPTOR_BYTES).await?;
        self.trust
            .accept_profile(domain, &descriptor, allow_new)
            .await
    }

    pub async fn connect(&self, publisher: &mut Publisher) -> Result<()> {
        self.releases(publisher).await?;
        let key = self.accept_origin(publisher, true).await?;
        publisher.summary.key_id = key.key_id;
        Ok(())
    }

    pub async fn releases(&self, publisher: &Publisher) -> Result<Vec<Release>> {
        let endpoint = publisher.summary.url.join("actr/publisher/v1/packages")?;
        let client = self
            .pinned_client(&endpoint, Duration::from_secs(12))
            .await?;
        let response = client.get(endpoint).send().await?;
        ensure!(
            response.status().is_success(),
            "Publisher package inventory returned HTTP {}",
            response.status()
        );
        let releases: Vec<Release> =
            serde_json::from_slice(&read_bounded(response, MAX_CATALOG_BYTES).await?)
                .context("Publisher returned an invalid release inventory")?;
        let mut releases = releases
            .into_iter()
            .filter(|release| release.is_service() || release.is_front())
            .collect::<Vec<_>>();
        for release in &mut releases {
            release.validate()?;
            // An advertisement is never an instruction to download from another origin.
            if release
                .profile_href
                .as_ref()
                .is_some_and(|path| path != &package_profile::path(&release.sha256))
            {
                release.profile_href = None;
            }
        }
        Ok(releases)
    }

    /// A preview never obtains a Catalog or requests an archive.
    pub(crate) async fn preview(
        &self,
        publisher: &Publisher,
        digest: &str,
    ) -> Result<serde_json::Value> {
        validate_digest(digest)?;
        let releases = self.releases(publisher).await?;
        let (_, profile) = self.service_profile(publisher, &releases, digest).await?;
        Ok(profile.into_document())
    }

    async fn service_profile(
        &self,
        publisher: &Publisher,
        releases: &[Release],
        digest: &str,
    ) -> Result<(PublishedRelease, VerifiedProfile)> {
        let service = releases
            .iter()
            .find(|release| release.sha256 == digest && release.is_service())
            .context("selected Service release is no longer available from this Publisher")?;
        ensure!(
            service.profile_href.is_some(),
            "This Service has no signed Package Profile. Ask the Publisher to republish it."
        );
        let release = self.trusted_release(publisher, service).await?;
        let url = publisher.summary.url.join(&package_profile::path(digest))?;
        let client = self.pinned_client(&url, Duration::from_secs(12)).await?;
        let profile =
            VerifiedProfile::fetch(client.get(url), &release.artifact, &release.profile).await?;
        Ok((release, profile))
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
        let (service, profile) = self
            .service_profile(publisher, &releases, service_digest)
            .await?;
        let runtime = service.profile.clone();
        let service_artifact = self.cache_release(publisher, service, catalog).await?;
        profile
            .check_archive(catalog.path(service_digest)?, service_digest.to_owned())
            .await?;
        let front = if let Some(digest) = front_digest {
            let release = releases
                .iter()
                .find(|release| release.sha256 == digest && release.is_front())
                .context("selected Front release is no longer available from this Publisher")?;
            let release = self.trusted_release(publisher, release).await?;
            let artifact = self.cache_release(publisher, release, catalog).await?;
            let path = catalog.path(&artifact.sha256)?;
            let service = service_artifact.clone();
            tokio::task::spawn_blocking(move || verify_front_selection(&path, &service)).await??;
            Some(artifact)
        } else {
            None
        };
        Ok(Package {
            name: service_artifact.actor_type.clone(),
            profile: runtime,
            service: service_artifact,
            front,
            publisher_id: Some(publisher.summary.id),
        })
    }

    async fn trusted_release(
        &self,
        publisher: &Publisher,
        release: &Release,
    ) -> Result<PublishedRelease> {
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
        Ok(PublishedRelease {
            artifact: expected,
            profile: release.profile.clone(),
            size: release.size,
        })
    }

    async fn cache_release(
        &self,
        publisher: &Publisher,
        release: PublishedRelease,
        catalog: &Catalog,
    ) -> Result<Artifact> {
        let href = publisher.summary.url.join(&format!(
            "actr/publisher/v1/packages/{}",
            release.artifact.sha256
        ))?;
        let client = self.pinned_client(&href, PACKAGE_DOWNLOAD_TIMEOUT).await?;
        catalog.cache_release(release, client.get(href)).await
    }
}

pub(crate) async fn read_bounded(mut response: Response, limit: usize) -> Result<Vec<u8>> {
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
    fn publisher_registration_requires_no_manual_key_or_token() -> Result<()> {
        let input: RegisterPublisher = serde_json::from_value(serde_json::json!({
            "name": "Example Publisher", "url": "https://publisher.example/"
        }))?;
        let publisher = input.validate()?;
        assert_eq!(publisher.summary.name, "Example Publisher");
        assert!(publisher.summary.key_id.is_empty());
        assert!(
            serde_json::from_value::<RegisterPublisher>(serde_json::json!({
                "name": "Local", "url": "https://127.0.0.1/"
            }))?
            .validate()
            .is_err()
        );
        assert!(
            serde_json::from_value::<RegisterPublisher>(serde_json::json!({
                "name": "Custom Port", "url": "https://publisher.example:8443/"
            }))?
            .validate()
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn release_requires_a_canonical_signing_key_id() -> Result<()> {
        let mut release = Release {
            actor_type: "publisher.example/service@1.0.0".into(),
            sha256: "a".repeat(64),
            profile: "actr.component/1".into(),
            size: 1,
            signing_key_id: "actr-pub-0123456789abcdef".into(),
            profile_href: None,
        };
        release.validate()?;
        release.signing_key_id = "invalid".into();
        assert!(release.validate().is_err());
        Ok(())
    }
}

#[cfg(test)]
#[path = "publisher_profile_tests.rs"]
mod profile_tests;
