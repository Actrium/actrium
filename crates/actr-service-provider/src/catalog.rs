use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::VerifyingKey;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::protocol::{Artifact, Package, PublishedRelease};

#[derive(Default)]
pub struct Catalog {
    directory: Option<PathBuf>,
    cache: Option<PathBuf>,
    pub packages: BTreeMap<String, Package>,
}

impl Catalog {
    pub fn load(directory: PathBuf) -> Result<Self> {
        let entries: Vec<Package> =
            serde_json::from_slice(&fs::read(directory.join("catalog.json"))?)?;
        let mut packages = BTreeMap::new();
        for package in entries {
            ensure!(
                matches!(
                    package.profile.as_str(),
                    "actr.component/1" | "actr.container/1" | "actr.native/1"
                ),
                "unsupported Service profile"
            );
            let front = package
                .front
                .as_ref()
                .context("built-in package must include a Front")?;
            ensure!(
                package.service.actor_type != front.actor_type,
                "Service and Front must have distinct Actor types"
            );
            ensure!(
                !packages.contains_key(&package.name),
                "duplicate catalog name {}",
                package.name
            );
            packages.insert(package.name.clone(), package);
        }
        ensure!(!packages.is_empty(), "empty package catalog");
        Ok(Self {
            directory: Some(directory),
            cache: None,
            packages,
        })
    }

    pub fn with_cache(mut self, cache: PathBuf) -> Result<Self> {
        fs::create_dir_all(&cache)?;
        self.cache = Some(cache);
        Ok(self)
    }

    pub fn cache(&self) -> Result<&Path> {
        self.cache
            .as_deref()
            .context("external package cache is not configured")
    }

    pub fn path(&self, digest: &str) -> Result<PathBuf> {
        validate_digest(digest)?;
        let filename = format!("{digest}.actr");
        if self.packages.values().any(|package| {
            package.service.sha256 == digest
                || package
                    .front
                    .as_ref()
                    .is_some_and(|front| front.sha256 == digest)
        }) {
            return Ok(self
                .directory
                .as_ref()
                .context("built-in package directory is not configured")?
                .join(filename));
        }
        let path = self.cache()?.join(filename);
        ensure!(path.is_file(), "artifact is not in the catalog");
        Ok(path)
    }

    pub fn verify(&self, package: &Package) -> Result<()> {
        verify_artifact(
            &self.path(&package.service.sha256)?,
            &package.service,
            Some(&package.profile),
        )?;
        if let Some(front) = &package.front {
            let path = self.path(&front.sha256)?;
            verify_artifact(&path, front, None)?;
            verify_front_selection(&path, &package.service)?;
        }
        Ok(())
    }

    pub(crate) async fn cache_release(
        &self,
        release: PublishedRelease,
        download: reqwest::RequestBuilder,
    ) -> Result<Artifact> {
        let PublishedRelease {
            artifact,
            profile,
            size,
        } = release;
        validate_digest(&artifact.sha256)?;
        let limit = if profile == "actr.container/1" {
            actr_pack::oci::OciLimits::default().archive_bytes
        } else {
            actr_pack::DEFAULT_MAX_VERIFIED_ENTRY_BYTES as u64
        };
        ensure!(
            size > 0 && size <= limit,
            "released archive size exceeds the Workload Profile limit"
        );
        let target = self.cache()?.join(format!("{}.actr", artifact.sha256));
        if let Ok(path) = self.path(&artifact.sha256) {
            let verify = artifact.clone();
            tokio::task::spawn_blocking(move || verify_artifact(&path, &verify, Some(&profile)))
                .await??;
            return Ok(artifact);
        }
        let mut response = download.send().await?.error_for_status()?;
        let staged = tempfile::NamedTempFile::new_in(self.cache()?)?;
        let mut output = tokio::fs::File::from_std(staged.reopen()?);
        let mut bytes = 0;
        while let Some(chunk) = response.chunk().await? {
            bytes += chunk.len() as u64;
            ensure!(
                bytes <= size,
                "download exceeded the published archive size"
            );
            output.write_all(&chunk).await?;
        }
        ensure!(
            bytes == size,
            "archive size does not match the release inventory"
        );
        output.sync_all().await?;
        drop(output);
        let verify = artifact.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            verify_artifact(staged.path(), &verify, Some(&profile))?;
            match staged.persist_noclobber(&target) {
                Ok(_) => Ok(()),
                Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                    verify_artifact(&target, &verify, Some(&profile))
                }
                Err(error) => Err(error.error.into()),
            }
        })
        .await??;
        Ok(artifact)
    }

    pub fn service_manifest_digest(&self, package: &Package) -> Result<[u8; 32]> {
        let path = self.path(&package.service.sha256)?;
        service_manifest_digest_from_path(&path, &package.profile)
    }
}

pub(crate) fn service_manifest_digest_from_path(path: &Path, profile: &str) -> Result<[u8; 32]> {
    let manifest = if profile == "actr.container/1" {
        let archive =
            actr_pack::oci::OciArchive::snapshot(fs::File::open(path)?, Default::default())?;
        archive.metadata().manifest_raw.clone()
    } else {
        actr_pack::inspect_actr_package(&fs::read(path)?)?.manifest_raw
    };
    Ok(Sha256::digest(&manifest).into())
}

pub(crate) fn verify_front_selection(path: &Path, service: &Artifact) -> Result<()> {
    let archive = fs::read(path)?;
    let manifest = actr_pack::inspect_actr_package(&archive)?.manifest;
    let service_type = actr_protocol::ActrType::from_string_repr(&service.actor_type)?;
    actr_hyper::actrium::front_session_metadata(
        &archive,
        &manifest,
        &service_type,
        &hex::decode(&service.sha256)?,
    )
    .context("selected Front does not match this Service release")?;
    Ok(())
}

pub fn validate_digest(digest: &str) -> Result<()> {
    ensure!(
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "invalid SHA-256"
    );
    Ok(())
}

pub fn verify_artifact(
    path: &Path,
    expected: &Artifact,
    expected_profile: Option<&str>,
) -> Result<()> {
    let key_bytes: [u8; 32] = STANDARD
        .decode(&expected.public_key)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid Publisher public key length"))?;
    let key = VerifyingKey::from_bytes(&key_bytes)?;
    ensure!(
        actr_pack::compute_key_id(&key_bytes) == expected.key_id,
        "Publisher key ID mismatch"
    );
    let file = fs::File::open(path).with_context(|| format!("open package {}", path.display()))?;
    if expected_profile == Some("actr.container/1") {
        let archive = actr_pack::oci::OciArchive::snapshot(file, Default::default())?;
        let verified = archive.verify(&key, None)?;
        ensure!(
            hex::encode(verified.archive_digest()) == expected.sha256,
            "archive SHA-256 mismatch"
        );
        ensure!(
            verified.manifest().actr_type() == expected.actor_type,
            "Actor type mismatch"
        );
        ensure!(
            verified.manifest().workload.profile == "actr.container/1",
            "Workload Profile mismatch"
        );
        return Ok(());
    }
    let limit = actr_pack::DEFAULT_MAX_VERIFIED_ENTRY_BYTES;
    ensure!(
        file.metadata()?.len() <= limit as u64,
        "package exceeds archive size limit"
    );
    let bytes = fs::read(path)?;
    ensure!(
        hex::encode(Sha256::digest(&bytes)) == expected.sha256,
        "archive SHA-256 mismatch"
    );
    let verified = actr_pack::verify_runtime_package_bounded(&bytes, &key, limit)?;
    ensure!(
        verified.manifest.actr_type().to_string_repr() == expected.actor_type,
        "Actor type mismatch"
    );
    if let Some(profile) = expected_profile {
        let actr_pack::RuntimePackageManifest::V2(manifest) = verified.manifest;
        ensure!(
            manifest.workload.profile == profile,
            "Workload Profile mismatch"
        );
    }
    Ok(())
}
