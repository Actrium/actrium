use std::{fs, path::Path};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::VerifyingKey;
use sha2::{Digest, Sha256};

use crate::Artifact;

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
    ensure!(
        file.metadata()?.len() <= actr_pack::MAX_ARCHIVE_BYTES,
        "package exceeds archive size limit"
    );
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
    let len = file.metadata()?.len();
    let bytes = actr_pack::archive::Snapshot::capture(file, len)?;
    ensure!(
        hex::encode(Sha256::digest(&bytes)) == expected.sha256,
        "archive SHA-256 mismatch"
    );
    let verified = actr_pack::verify_runtime_package_bounded(
        &bytes,
        &key,
        actr_pack::archive::addressable_limit(),
    )?;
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
