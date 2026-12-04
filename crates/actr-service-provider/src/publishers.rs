use std::{collections::HashMap, sync::Mutex, time::Duration};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::VerifyingKey;
use reqwest::{Client, Response, StatusCode, Url, header};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    catalog::{Catalog, validate_digest, verify_front_selection},
    protocol::{Artifact, Package, PublishedRelease},
};

const MAX_CATALOG_BYTES: usize = 2 * 1024 * 1024;
const MAX_LOGIN_BYTES: usize = 128 * 1024;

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
    pub password: String,
}

#[derive(Deserialize)]
pub struct RegisterPublisher {
    pub name: String,
    pub url: Url,
    pub public_key: String,
    pub password: String,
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
        ensure!(self.password.len() <= 1024, "Console password is too long");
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
            password: self.password,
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
    sessions: Mutex<HashMap<Uuid, String>>,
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
            sessions: Mutex::default(),
        })
    }

    fn cached_session(&self, id: Uuid) -> Result<Option<String>> {
        Ok(self
            .sessions
            .lock()
            .map_err(|_| anyhow::anyhow!("Publisher session lock failed"))?
            .get(&id)
            .cloned())
    }

    pub async fn releases(&self, publisher: &Publisher) -> Result<Vec<Release>> {
        let endpoint = publisher.summary.url.join("api/packages")?;
        let id = publisher.summary.id;
        let request = || {
            self.client
                .get(endpoint.clone())
                .timeout(Duration::from_secs(12))
        };
        let mut response = match self.cached_session(id)? {
            Some(session) => request().header(header::COOKIE, session).send().await?,
            None => request().send().await?,
        };
        if response.status() == StatusCode::UNAUTHORIZED && !publisher.password.is_empty() {
            let session = self.sign_in(publisher).await?;
            response = request().header(header::COOKIE, &session).send().await?;
            if response.status().is_success() {
                self.sessions
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Publisher session lock failed"))?
                    .insert(id, session);
            }
        }
        ensure!(
            response.status().is_success(),
            "Console package inventory returned HTTP {}",
            response.status()
        );
        let releases: Vec<Release> =
            serde_json::from_slice(&read_bounded(response, MAX_CATALOG_BYTES).await?)
                .context("Console returned an invalid release inventory")?;
        let releases = releases
            .into_iter()
            .filter(|release| release.is_service() || release.is_front())
            .collect::<Vec<_>>();
        for release in &releases {
            release.validate()?;
        }
        Ok(releases)
    }

    async fn sign_in(&self, publisher: &Publisher) -> Result<String> {
        let url = publisher.summary.url.join("auth/login")?;
        let origin = publisher.summary.url.origin().ascii_serialization();
        let form = self
            .client
            .get(url.clone())
            .timeout(Duration::from_secs(12))
            .send()
            .await?
            .error_for_status()?;
        let cookie = response_cookie(&form, "aa_login")
            .context("Console did not provide its sign-in cookie")?;
        let body = String::from_utf8(read_bounded(form, MAX_LOGIN_BYTES).await?)?;
        let csrf = body
            .split_once(r#"name="state" value=""#)
            .and_then(|(_, right)| right.split_once('"').map(|(value, _)| value))
            .filter(|value| (16..=128).contains(&value.len()) && value.bytes().all(nonce_character))
            .context("Console did not provide a compatible local sign-in form")?;
        let reply = self
            .client
            .post(url)
            .timeout(Duration::from_secs(12))
            .header(header::COOKIE, cookie)
            .header(header::ORIGIN, origin)
            .form(&[("state", csrf), ("password", publisher.password.as_str())])
            .send()
            .await?;
        ensure!(
            reply.status() == StatusCode::SEE_OTHER,
            "Console sign-in returned HTTP {}",
            reply.status()
        );
        response_cookie(&reply, "aa_session").context("Console rejected the sign-in")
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
            .join(&format!("packages/{}.actr", release.sha256))?;
        catalog
            .cache_release(
                PublishedRelease {
                    artifact: expected,
                    profile: release.profile.clone(),
                    size: release.size,
                },
                self.client.get(href),
            )
            .await
    }
}

fn nonce_character(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
}

fn response_cookie(response: &Response, name: &str) -> Option<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|line| line.to_str().ok()?.split(';').next()?.split_once('='))
        .find(|(key, value)| {
            *key == name && !value.is_empty() && value.bytes().all(nonce_character)
        })
        .map(|(key, value)| format!("{key}={value}"))
}

async fn read_bounded(mut response: Response, limit: usize) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= limit.saturating_sub(body.len()),
            "Console response exceeds its size limit"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
