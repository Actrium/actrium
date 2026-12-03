//! Checks and prepares an uploaded actr-package/2 for Publisher signing.

use std::{
    cell::RefCell,
    fs::File,
    io::{self, Seek, Write},
    path::Path,
};

use ed25519_dalek::{Signature, VerifyingKey};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::{
    ActorPackageManifest, PackError, RuntimePackageManifest, ValidatedActorIdentity,
    compute_key_id, egress,
    oci::{CONTAINER_PROFILE, OciLimits, archive, validate_package_image},
    util::read_zip_entry_bounded,
};

pub struct ReleaseCandidate {
    archive: ZipArchive<File>,
    manifest: ActorPackageManifest,
}

impl ReleaseCandidate {
    /// Check the manifest and declared payloads. An uploader's signature is optional
    /// and has no bearing on Publisher approval.
    pub fn inspect(
        file: File,
        limits: OciLimits,
        staging_parent: &Path,
    ) -> Result<Self, PackError> {
        if file.metadata()?.len() > limits.archive_bytes {
            return Err(PackError::InvalidPackage(
                "package size limit exceeded".into(),
            ));
        }
        let mut zip = archive::open_zip(file)?;
        let (manifest, _) = archive::read_manifest(&mut zip)?;
        ValidatedActorIdentity::from_actor_type(manifest.actor_type())
            .map_err(|error| PackError::InvalidPackage(error.to_string()))?;
        let RuntimePackageManifest::V2(manifest) = manifest else {
            return Err(PackError::InvalidPackage(
                "Publisher Releases require actr-package/2".into(),
            ));
        };
        let has_signature = zip.index_for_name("manifest.sig").is_some();
        archive::verify_entries(&mut zip, &manifest, has_signature)?;
        if has_signature && read_zip_entry_bounded(&mut zip, "manifest.sig", 64)?.len() != 64 {
            return Err(PackError::InvalidPackage(
                "manifest.sig must contain 64 bytes".into(),
            ));
        }
        if manifest.workload.profile == CONTAINER_PROFILE {
            let staging = tempfile::tempdir_in(staging_parent)?;
            archive::verify_payloads(
                &mut zip,
                &manifest,
                limits.archive_bytes,
                Some(staging.path()),
            )?;
            validate_package_image(&manifest, staging.path(), limits.unpacked_layer_bytes)?;
        } else {
            archive::verify_payloads(
                &mut zip,
                &manifest,
                crate::DEFAULT_MAX_VERIFIED_ENTRY_BYTES as u64,
                None,
            )?;
        }
        {
            let zip = RefCell::new(&mut zip);
            egress::validate_privacy_contract(&manifest, |path| {
                read_zip_entry_bounded(
                    &mut **zip.borrow_mut(),
                    path,
                    crate::DEFAULT_MAX_VERIFIED_ENTRY_BYTES,
                )
            })?;
        }
        Ok(Self {
            archive: zip,
            manifest: *manifest,
        })
    }

    pub fn manifest(&self) -> &ActorPackageManifest {
        &self.manifest
    }

    pub fn signing_manifest(&self, key: &VerifyingKey) -> Result<String, PackError> {
        let mut manifest = self.manifest.clone();
        manifest.signature.key_id = compute_key_id(&key.to_bytes());
        let document = manifest.to_toml()?;
        if document.len() > archive::MAX_MANIFEST {
            return Err(PackError::InvalidPackage(
                "package manifest exceeds 1 MiB".into(),
            ));
        }
        Ok(document)
    }

    /// Write the same declared payloads under the Publisher's signature.
    pub fn write_signed<W: Write + Seek>(
        mut self,
        target: W,
        key: &VerifyingKey,
        signature: &[u8],
    ) -> Result<W, PackError> {
        let manifest = self.signing_manifest(key)?;
        let signature = Signature::from_slice(signature)
            .map_err(|error| PackError::SignatureVerificationFailed(error.to_string()))?;
        key.verify_strict(manifest.as_bytes(), &signature)
            .map_err(|error| PackError::SignatureVerificationFailed(error.to_string()))?;

        let mut zip = ZipWriter::new(target);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("manifest.toml", stored)?;
        zip.write_all(manifest.as_bytes())?;
        zip.start_file("manifest.sig", stored)?;
        zip.write_all(&signature.to_bytes())?;
        for entry in &self.manifest.files {
            zip.start_file(
                &entry.path,
                stored.large_file(entry.size >= u32::MAX as u64),
            )?;
            io::copy(&mut self.archive.by_name(&entry.path)?, &mut zip)?;
        }
        Ok(zip.finish()?)
    }
}
