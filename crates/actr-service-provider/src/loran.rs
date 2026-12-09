use std::{path::Path, time::Duration};

use actr_protocol::{
    app_profile::{AppProfile, AppStatus, MembershipMode},
    authority::RealmSigningKeys,
    realm_membership::RealmClientKeyFile,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{Client, Response, StatusCode, Url};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    catalog::{Catalog, validate_digest, verify_front_selection},
    protocol::{Artifact, Deployment, Package, PublishedRelease, StartPublished},
    store::{Service, Store},
};

pub struct Loran {
    client: Client,
    admin: Url,
    password: String,
    realm_signers: RealmSigningKeys,
    provider: String,
    asp_url: Url,
}

impl Loran {
    pub fn new(
        admin: Url,
        password: String,
        publisher_ca: Option<&Path>,
        realm_signers: RealmSigningKeys,
        provider: String,
        asp_url: Url,
    ) -> Result<Self> {
        ensure!(
            admin.scheme() == "https" && asp_url.scheme() == "https",
            "Loran and ASP URLs must use HTTPS"
        );
        let mut client = Client::builder()
            .use_rustls_tls()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(path) = publisher_ca {
            for cert in reqwest::Certificate::from_pem_bundle(&std::fs::read(path)?)? {
                client = client.add_root_certificate(cert);
            }
        }
        Ok(Self {
            client: client.build()?,
            admin,
            password,
            realm_signers,
            provider,
            asp_url,
        })
    }

    fn admin_url(&self, segments: &[&str]) -> Result<Url> {
        let mut url = self.admin.clone();
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("invalid Loran admin URL"))?
            .clear()
            .extend(["admin", "api"])
            .extend(segments.iter().copied());
        Ok(url)
    }

    async fn token(&self) -> Result<String> {
        let response = self
            .client
            .post(self.admin_url(&["auth", "login"])?)
            .json(&json!({"password":self.password}))
            .send()
            .await?
            .error_for_status()?;
        let body: Value = response.json().await?;
        Ok(body["token"]
            .as_str()
            .context("Loran login response has no token")?
            .to_owned())
    }

    fn package(&self, artifact: &Artifact) -> Result<Value> {
        Ok(json!({
            "type": artifact.actor_type,
            "sha256": artifact.sha256,
            "href": self.asp_url.join(&format!("packages/{}.actr", artifact.sha256))?,
        }))
    }

    pub async fn prepare_published(
        &self,
        input: &StartPublished,
        catalog: &Catalog,
    ) -> Result<Package> {
        self.prepare_package(&input.service_digest, Some(&input.front_digest), catalog)
            .await
    }

    pub async fn prepare_package(
        &self,
        service_digest: &str,
        front_digest: Option<&str>,
        catalog: &Catalog,
    ) -> Result<Package> {
        validate_digest(service_digest)?;
        let token = self.token().await?;
        let service = self.published_release(&token, service_digest).await?;
        ensure!(
            matches!(
                service.profile.as_str(),
                "actr.component/1" | "actr.container/1" | "actr.native/1"
            ),
            "selected release is not a supported Service"
        );
        let profile = service.profile.clone();
        let service = self.cache_published(service, catalog).await?;
        let front = if let Some(digest) = front_digest {
            validate_digest(digest)?;
            let release = self.published_release(&token, digest).await?;
            ensure!(
                release.profile == "keel.guest/1",
                "selected release is not a Front"
            );
            let artifact = self.cache_published(release, catalog).await?;
            let path = catalog.path(&artifact.sha256)?;
            let verify = service.clone();
            tokio::task::spawn_blocking(move || verify_front_selection(&path, &verify)).await??;
            Some(artifact)
        } else {
            None
        };
        Ok(Package {
            name: service.actor_type.clone(),
            profile,
            service,
            front,
            publisher_id: None,
        })
    }

    async fn published_release(&self, token: &str, digest: &str) -> Result<PublishedRelease> {
        let release = self
            .client
            .get(self.admin_url(&["services", "asp", "published", digest])?)
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?
            .json::<PublishedRelease>()
            .await?;
        ensure!(
            release.artifact.sha256 == digest,
            "Loran returned a different release digest"
        );
        Ok(release)
    }

    async fn cache_published(
        &self,
        release: PublishedRelease,
        catalog: &Catalog,
    ) -> Result<Artifact> {
        let download = self
            .client
            .get(self.admin.join("/actr/packages/artifact")?)
            .query(&[("sha256", release.artifact.sha256.as_str())])
            .timeout(Duration::from_secs(15 * 60));
        catalog.cache_release(release, download).await
    }

    pub async fn provision(
        &self,
        service: &Service,
        open: bool,
        store: &Store,
        catalog: &Catalog,
        dependencies: std::collections::BTreeMap<
            String,
            actr_protocol::managed_egress::ManagedActrBinding,
        >,
        public_https: std::collections::BTreeMap<String, String>,
    ) -> Result<(Deployment, Option<RealmClientKeyFile>)> {
        let realm = service.realm.as_deref().context("missing intended Realm")?;
        let token = self.token().await?;
        let membership = if open {
            MembershipMode::Open
        } else {
            MembershipMode::InviteOnly
        };
        let signed = service
            .application
            .as_ref()
            .and_then(|app| app.signed_profile.as_ref());
        let (profile, signed_profile) = if let Some(document) = signed {
            (self.verify_profile(document, realm)?, document.clone())
        } else {
            let front_artifact = service
                .package
                .front
                .as_ref()
                .context("standalone Realm creation requires a matching Front")?;
            let service_package = self.package(&service.package.service)?;
            let mut front = self.package(front_artifact)?;
            front["dependencies"] = json!({"service":"echo"});
            match self.profile(realm, &token).await? {
                Some(profile) => profile,
                None => {
                    let mut template = Sha256::new();
                    template.update(service.package.service.sha256.as_bytes());
                    template.update(front_artifact.sha256.as_bytes());
                    let template_id = format!("asp-{}", hex::encode(&template.finalize()[..20]));
                    let response = self.client.post(self.admin_url(&["apps"])?).bearer_auth(&token)
                        .json(&json!({
                            "app_id":realm, "display_name":service.name, "policy":{"membership":membership.as_str()},
                            "application_template_id":template_id,
                            "primary_package":"echo", "front_package":"front",
                            "packages":{"echo":service_package,"front":front},
                        })).send().await?;
                    let created = require_success(response, "create Realm").await?;
                    if !open {
                        if let Some(invite) = created["owner_invite"].as_str() {
                            store.record_owner_invite(service.id, invite)?;
                        }
                    }
                    self.profile(realm, &token)
                        .await?
                        .context("Loran has not published the Realm Profile")?
                }
            }
        };
        ensure!(
            profile.app.status == AppStatus::Active && profile.policy.membership == membership,
            "Realm is not active with the selected admission policy"
        );
        ensure!(
            profile.provider.id == self.provider,
            "Realm Profile points to the wrong AFP"
        );
        let selection = profile
            .selection
            .as_ref()
            .context("Realm Profile has no package selection")?;
        let package = selection
            .packages
            .iter()
            .filter(|(reference, _)| **reference != selection.front_package)
            .map(|(_, package)| package)
            .find(|package| {
                package.fixed_digest() == Some(service.package.service.sha256.as_str())
                    && package.r#type == service.package.service.actor_type
            })
            .context("Realm does not select the deployed Service package")?;
        if signed.is_none() {
            ensure!(
                package.href
                    == self.package(&service.package.service)?["href"]
                        .as_str()
                        .context("missing Service URL")?,
                "Realm selected a different package origin"
            );
        }
        let realm_client = if open {
            None
        } else {
            if store.owner_invite(service.id)?.is_none() {
                let members = self
                    .client
                    .get(self.admin_url(&["apps", realm, "members"])?)
                    .bearer_auth(&token)
                    .send()
                    .await?;
                let members = require_success(members, "read Realm members").await?;
                let members = members["members"]
                    .as_array()
                    .context("Loran did not return Realm members")?;
                if !members
                    .iter()
                    .any(|member| member["role"] == "owner" && member["status"] == "active")
                {
                    let invite = self
                        .client
                        .post(self.admin_url(&["apps", realm, "owner-invite"])?)
                        .bearer_auth(&token)
                        .send()
                        .await?;
                    let invite =
                        require_success(invite, "recover initial Owner invitation").await?;
                    store.record_owner_invite(
                        service.id,
                        invite["owner_invite"]
                            .as_str()
                            .context("Loran did not return an Owner invitation")?,
                    )?;
                }
            }
            let key = store.service_key(service.id)?;
            let package_path = catalog.path(&service.package.service.sha256)?;
            let package_profile = service.package.profile.clone();
            let manifest_digest = tokio::task::spawn_blocking(move || {
                crate::catalog::service_manifest_digest_from_path(&package_path, &package_profile)
            })
            .await
            .context("manifest digest task failed")??;
            let response = self
                .client
                .post(self.admin_url(&["apps", realm, "managed-service-client"])?)
                .bearer_auth(&token)
                .json(&json!({
                    "profile_sequence": profile.sequence,
                    "actor_type": package.r#type, "package_digest": package.sha256,
                    "manifest_digest": STANDARD.encode(manifest_digest),
                    "public_key": STANDARD.encode(key.verifying_key().to_bytes()),
                }))
                .send()
                .await?;
            let reply = require_success(response, "enroll managed Service client").await?;
            let file = RealmClientKeyFile::new(realm, &self.provider, &profile.issuer.url, &key);
            ensure!(
                reply["key_id"] == file.key_id,
                "Loran returned a different managed client key"
            );
            Some(file)
        };
        let signaling = profile
            .provider
            .signaling
            .into_iter()
            .min_by_key(|endpoint| endpoint.priority)
            .context("Realm Profile has no signaling endpoint")?;
        let resources = service.prepared_resources();
        Ok((
            Deployment {
                package: service.package.clone(),
                realm: realm.into(),
                issuer: profile.issuer.url,
                signaling: signaling.url,
                ice_urls: profile
                    .provider
                    .ice
                    .into_iter()
                    .flat_map(|endpoint| endpoint.urls)
                    .collect(),
                service_href: package.href.clone(),
                dependencies,
                public_https,
                generate_peer_acl: service
                    .application
                    .as_ref()
                    .is_some_and(|app| app.generate_peer_acl),
                open_join: open,
                profile_sequence: profile.sequence,
                realm_profile: Some(signed_profile),
                cpu_millis: resources.cpu_millis,
                memory_bytes: resources.memory_bytes,
                storage_bytes: resources.storage_bytes,
            },
            realm_client,
        ))
    }

    async fn profile(&self, realm: &str, token: &str) -> Result<Option<(AppProfile, String)>> {
        let response = self
            .client
            .get(self.admin_url(&["apps", realm, "profile"])?)
            .query(&[("optional", "true")])
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?;
        let body: Value = response.json().await?;
        let Some(profile) = body.get("profile").filter(|profile| !profile.is_null()) else {
            return Ok(None);
        };
        let document = serde_json::to_string(profile)?;
        Ok(Some((self.verify_profile(&document, realm)?, document)))
    }

    pub(crate) fn verify_profile(&self, document: &str, realm: &str) -> Result<AppProfile> {
        let profile = AppProfile::verify(document.as_bytes(), realm, &self.realm_signers)?;
        ensure!(
            profile.provider.id == self.provider,
            "Realm Profile points to the wrong AFP"
        );
        Ok(profile)
    }

    pub async fn retire(&self, realm: &str) -> Result<()> {
        let token = self.token().await?;
        if self
            .profile(realm, &token)
            .await?
            .is_some_and(|(profile, _)| profile.app.status == AppStatus::Retired)
        {
            return Ok(());
        }
        let response = self
            .client
            .post(self.admin_url(&["apps", realm, "retire"])?)
            .bearer_auth(&token)
            .send()
            .await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }
        require_success(response, "retire Realm").await.map(drop)
    }
}

async fn require_success(response: Response, operation: &str) -> Result<Value> {
    let status = response.status();
    ensure!(
        status.is_success() && status != StatusCode::NO_CONTENT,
        "Loran {operation} returned {status}"
    );
    let body: Value = response.json().await?;
    ensure!(
        body["success"].as_bool() == Some(true),
        "Loran refused to {operation}"
    );
    Ok(body)
}
