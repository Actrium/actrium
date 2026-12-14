use std::{collections::BTreeMap, fs::File, path::Path, sync::Arc};

use actr_pack::deployment::{profile_fields, read_verified};
use actr_protocol::app_profile::jcs;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, VerifyingKey};
use issuer::signer_client_wrapper::{SignerClientWrapper, create_signer_client};
use platform::config::LoranConfig;
use serde_json::{Value, json};

use super::{ApiError, PackageUploads, error, internal, invalid_package};
use axum::http::StatusCode;

pub(super) struct ProfileSigner {
    signer: SignerClientWrapper,
    signer_id: u32,
    key: tokio::sync::OnceCell<VerifyingKey>,
}

impl ProfileSigner {
    pub(super) async fn configured(config: &LoranConfig) -> anyhow::Result<Option<Self>> {
        let Some(signer_id) = config
            .services
            .packages
            .as_ref()
            .and_then(|config| config.package_profile_signer)
        else {
            return Ok(None);
        };
        anyhow::ensure!(
            !config.services.packages.as_ref().is_some_and(|packages| {
                packages
                    .release_signers
                    .values()
                    .any(|key| *key == signer_id)
            }),
            "the Package Profile signer must be separate from Publisher package signers"
        );
        let signer_config = config
            .services
            .issuer
            .as_ref()
            .and_then(|config_issuer| config_issuer.get_signer_client_config(config))
            .ok_or_else(|| anyhow::anyhow!("Package Profile signing requires the Loran Signer"))?;
        let signer = create_signer_client(&signer_config, &config.loran_shared_key).await?;
        Ok(Some(Self {
            signer,
            signer_id,
            key: Default::default(),
        }))
    }

    // The Admin router is constructed before an embedded Signer starts serving
    // RPCs. Cache only successful lookups so a transient outage is retryable.
    async fn verifying_key(&self) -> Result<&VerifyingKey, ApiError> {
        self.key
            .get_or_try_init(|| async {
                let bytes = self
                    .signer
                    .get_verifying_key(self.signer_id)
                    .await
                    .map_err(internal)?;
                VerifyingKey::from_bytes(&bytes).map_err(internal)
            })
            .await
    }

    async fn public_key(&self) -> Result<Value, ApiError> {
        let key = self.verifying_key().await?;
        Ok(
            json!({"key_id": actr_pack::compute_key_id(key.as_bytes()), "public_key": URL_SAFE_NO_PAD.encode(key.as_bytes())}),
        )
    }

    async fn sign(&self, mut profile: Value) -> Result<Value, ApiError> {
        let key = self.verifying_key().await?;
        let payload = jcs(&profile);
        let signature = self
            .signer
            .sign(self.signer_id, payload.as_bytes())
            .await
            .map_err(internal)?;
        let signature = Signature::from_slice(&signature).map_err(internal)?;
        key.verify_strict(payload.as_bytes(), &signature)
            .map_err(internal)?;
        profile["signature"] = json!({
            "algorithm": "ed25519",
            "key_id": actr_pack::compute_key_id(key.as_bytes()),
            "value": URL_SAFE_NO_PAD.encode(signature.to_bytes()),
        });
        Ok(profile)
    }
}

pub(super) fn document(file: &File, package_sha256: &str) -> Result<Value, ApiError> {
    let (manifest, privacy, manifest_sha256) = read_verified(file).map_err(invalid_package)?;
    let fields = profile_fields(&manifest, privacy.as_ref().map(|contract| &contract.egress));
    Ok(json!({
        "kind": "actr.package.profile",
        "schema_version": 1,
        "package": {
            "actr_type": manifest.actr_type(), "sha256": package_sha256,
            "workload_profile": manifest.workload.profile
        },
        "manifest_sha256": manifest_sha256,
        "fields": fields,
    }))
}

fn read_profile(path: &Path) -> Result<Option<Value>, ApiError> {
    match File::open(path) {
        Ok(file) => serde_json::from_reader(file).map(Some).map_err(internal),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(internal(error)),
    }
}

fn write_profile(path: &Path, profile: &Value) -> Result<(), ApiError> {
    let parent = path.parent().expect("profile storage directory");
    std::fs::create_dir_all(parent).map_err(internal)?;
    let temporary = tempfile::NamedTempFile::new_in(parent).map_err(internal)?;
    serde_json::to_writer(temporary.as_file(), profile).map_err(internal)?;
    temporary.as_file().sync_all().map_err(internal)?;
    temporary.persist(path).map_err(internal)?;
    Ok(())
}

pub(super) type ProfileJobs = tokio::sync::Mutex<BTreeMap<String, Option<Result<Value, ApiError>>>>;

impl PackageUploads {
    pub(in crate::service::http::admin_api) async fn profile_keys(
        &self,
    ) -> Result<Value, ApiError> {
        match &self.profile_signer {
            Some(signer) => Ok(json!({ "keys": [signer.public_key().await?] })),
            None => Ok(json!({ "keys": [] })),
        }
    }

    pub(in crate::service::http::admin_api) async fn package_profile(
        self: &Arc<Self>,
        asp: loran_asp::server::Server,
        digest: String,
        publisher: Option<uuid::Uuid>,
    ) -> Result<Option<Value>, ApiError> {
        let Some(signer) = &self.profile_signer else {
            return Err(error(
                StatusCode::NOT_IMPLEMENTED,
                "Package Profile signing is disabled.",
            ));
        };
        if !actr_pack::oci::delta::valid_digest(&digest) {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "Invalid Service package digest.",
            ));
        }
        let job_id = match publisher {
            Some(id) => format!("{id}-{digest}"),
            None => digest.clone(),
        };
        let path = self
            .directory
            .join("package-profiles")
            .join(format!("{job_id}.json"));
        if (publisher.is_some() || self.store.index(&digest).is_ok())
            && let Some(profile) = read_profile(&path)?
            && profile["signature"]["key_id"]
                == actr_pack::compute_key_id(signer.verifying_key().await?.as_bytes())
        {
            return Ok(Some(profile));
        }
        let mut jobs = self.profile_jobs.lock().await;
        match jobs.get(&job_id) {
            Some(Some(_)) => return jobs.remove(&job_id).unwrap().unwrap().map(Some),
            Some(None) => return Ok(None),
            None => {}
        }
        if jobs.len() >= 32 {
            jobs.retain(|_, result| result.is_none());
        }
        if jobs.len() >= 32 {
            return Err(error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Profile preparation is busy.",
            ));
        }
        jobs.insert(job_id.clone(), None);
        drop(jobs);
        let uploads = Arc::clone(self);
        tokio::spawn(async move {
            let result = async {
                let archive = asp
                    .verified_service_archive(&digest, publisher)
                    .await
                    .map_err(|error| {
                        let (status, message) = error.into_parts();
                        super::error(status, message)
                    })?;
                let document = tokio::task::spawn_blocking(move || {
                    let file = File::open(archive).map_err(internal)?;
                    document(&file, &digest)
                })
                .await
                .map_err(internal)??;
                let profile = uploads
                    .profile_signer
                    .as_ref()
                    .unwrap()
                    .sign(document)
                    .await?;
                write_profile(&path, &profile)?;
                Ok(profile)
            }
            .await;
            let mut jobs = uploads.profile_jobs.lock().await;
            if result.is_ok() && (publisher.is_some() || uploads.store.index(&job_id).is_ok()) {
                jobs.remove(&job_id);
            } else {
                jobs.insert(job_id, Some(result));
            }
        });
        Ok(None)
    }

    pub(super) async fn sign_profile(&self, file: File, digest: String) -> Result<(), ApiError> {
        let signer = self.profile_signer.as_ref().ok_or_else(|| {
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Package Profile signing is not configured.",
            )
        })?;
        let (profile, digest) = tokio::task::spawn_blocking(move || {
            document(&file, &digest).map(|profile| (profile, digest))
        })
        .await
        .map_err(internal)??;
        let profile = signer.sign(profile).await?;
        let path = self
            .directory
            .join("package-profiles")
            .join(format!("{digest}.json"));
        write_profile(&path, &profile)
    }
}
