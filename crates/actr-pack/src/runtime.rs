//! Versioned package manifests and full verification for native runtimes.

use actr_protocol::ActrType;
use ed25519_dalek::VerifyingKey;

use crate::{
    ACTR_PACKAGE_FORMAT_V2, ActrPackageManifest, PackError, PackageManifest, ValidatedActrIdentity,
    VerifiedPackage, actr_package::verify_actr_package_bounded, read_manifest_raw, verify_bounded,
};

/// A v2 Actr Package or an unversioned package used by the original loader.
#[derive(Debug, Clone)]
pub enum RuntimePackageManifest {
    V2(Box<ActrPackageManifest>),
    Legacy(Box<PackageManifest>),
}

impl RuntimePackageManifest {
    pub fn as_legacy(&self) -> Option<&PackageManifest> {
        match self {
            Self::V2(_) => None,
            Self::Legacy(manifest) => Some(manifest),
        }
    }

    pub fn actr_type(&self) -> ActrType {
        let (publisher, name, version) = match self {
            Self::V2(manifest) => (
                &manifest.actr.publisher,
                &manifest.actr.name,
                &manifest.actr.version,
            ),
            Self::Legacy(manifest) => (&manifest.publisher, &manifest.name, &manifest.version),
        };
        ActrType {
            publisher: publisher.clone(),
            name: name.clone(),
            version: version.clone(),
        }
    }

    pub fn signing_key_id(&self) -> Option<&str> {
        match self {
            Self::V2(manifest) => Some(&manifest.signature.key_id),
            Self::Legacy(manifest) => manifest.signing_key_id.as_deref(),
        }
    }
}

pub type VerifiedRuntimePackage = VerifiedPackage<RuntimePackageManifest>;

impl From<VerifiedPackage> for VerifiedRuntimePackage {
    fn from(verified: VerifiedPackage) -> Self {
        Self {
            manifest: RuntimePackageManifest::Legacy(Box::new(verified.manifest)),
            manifest_raw: verified.manifest_raw,
            sig_raw: verified.sig_raw,
            signing_public_key: verified.signing_public_key,
        }
    }
}

fn is_v2_manifest(source: &str) -> Result<bool, PackError> {
    let table = toml::from_str::<toml::Table>(source)
        .map_err(|error| PackError::ManifestParseError(error.to_string()))?;
    match table.get("format") {
        Some(format) if format.as_str() == Some(ACTR_PACKAGE_FORMAT_V2) => Ok(true),
        Some(format) => Err(PackError::InvalidPackage(format!(
            "unsupported package format {format}; expected `{ACTR_PACKAGE_FORMAT_V2}`"
        ))),
        None if table
            .get("extensions")
            .and_then(toml::Value::as_table)
            .is_some_and(|extensions| extensions.contains_key("actrium")) =>
        {
            Err(PackError::InvalidPackage(format!(
                "Actrium Product v1 requires format = \"{ACTR_PACKAGE_FORMAT_V2}\""
            )))
        }
        // Mixed manifests with the former identity table are invalid too.
        None if ["actr", "actor", "workload", "host", "signature", "files"]
            .iter()
            .any(|key| table.contains_key(*key)) =>
        {
            Err(PackError::InvalidPackage(format!(
                "versioned manifest requires format = \"{ACTR_PACKAGE_FORMAT_V2}\""
            )))
        }
        None => Ok(false),
    }
}

/// Read a bounded, unverified manifest. An explicit format selects its parser
/// before any legacy fields can be interpreted.
pub fn read_runtime_manifest(bytes: &[u8]) -> Result<RuntimePackageManifest, PackError> {
    let source = read_manifest_raw(bytes)?;
    parse_runtime_manifest(&source)
}

pub(crate) fn parse_runtime_manifest(source: &str) -> Result<RuntimePackageManifest, PackError> {
    if is_v2_manifest(source)? {
        ActrPackageManifest::from_toml(source)
            .map(|manifest| RuntimePackageManifest::V2(Box::new(manifest)))
    } else {
        PackageManifest::from_toml(source)
            .map(|manifest| RuntimePackageManifest::Legacy(Box::new(manifest)))
    }
}

/// Authenticate the exact manifest and verify all payloads within the runtime's
/// per-entry and aggregate limit.
pub fn verify_runtime_package_bounded(
    bytes: &[u8],
    key: &VerifyingKey,
    max_payload_bytes: usize,
) -> Result<VerifiedRuntimePackage, PackError> {
    if is_v2_manifest(&read_manifest_raw(bytes)?)? {
        let verified = verify_actr_package_bounded(bytes, key, max_payload_bytes)?;
        let manifest = RuntimePackageManifest::V2(Box::new(verified.manifest));
        ValidatedActrIdentity::from_actr_type(manifest.actr_type())
            .map_err(|error| PackError::InvalidPackage(error.to_string()))?;
        Ok(VerifiedRuntimePackage {
            manifest,
            manifest_raw: verified.manifest_raw,
            sig_raw: verified.signature_raw,
            signing_public_key: key.to_bytes(),
        })
    } else {
        verify_bounded(bytes, key, max_payload_bytes).map(Into::into)
    }
}
