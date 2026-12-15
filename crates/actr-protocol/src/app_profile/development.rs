//! App-scoped development authority. A grant is meaningful only inside an
//! authenticated App Profile, never as a Publisher trust anchor.
use super::{AppPackageSelection, AppProfilePackage, BASE64, LocalRealmFront};
use crate::{KeyStatus, PackageSigningKey, package_key_id};
use base64::Engine;
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

pub const DEVELOPMENT_PUBLISHER: &str = "dev.actr.invalid";

pub fn is_development_name(name: &str) -> bool {
    name.trim_end_matches('.')
        .eq_ignore_ascii_case(DEVELOPMENT_PUBLISHER)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevelopmentGrant {
    pub public_key: String,
    pub expires_at: String,
}

impl DevelopmentGrant {
    pub fn deadline(&self) -> Result<i64, String> {
        chrono::DateTime::parse_from_rfc3339(&self.expires_at)
            .map(|time| time.timestamp())
            .map_err(|_| "invalid development expiry".into())
    }

    pub fn public_bytes(&self) -> Result<[u8; 32], String> {
        let invalid = || "invalid development Ed25519 key".to_owned();
        let bytes: [u8; 32] = BASE64
            .decode(&self.public_key)
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or_else(invalid)?;
        let key = VerifyingKey::from_bytes(&bytes).map_err(|_| invalid())?;
        if key.is_weak() || BASE64.encode(bytes) != self.public_key {
            return Err(invalid());
        }
        Ok(bytes)
    }

    /// Ephemeral verification input. Do not import it into the Publisher store.
    pub fn package_key(&self) -> Result<PackageSigningKey, String> {
        Ok(PackageSigningKey {
            id: package_key_id(&self.public_bytes()?),
            algorithm: super::SIGNATURE_ALGORITHM.into(),
            public_key: self.public_key.clone(),
            status: KeyStatus::Active,
            not_before: None,
            not_after: Some(self.expires_at.clone()),
        })
    }
}

impl AppProfilePackage {
    pub fn development(&self) -> Option<&DevelopmentGrant> {
        self.local_path.as_ref()?.development.as_ref()
    }

    pub(super) fn check_development(&self, publisher: &str) -> Result<(), String> {
        match self.development() {
            None if !is_development_name(publisher) => Ok(()),
            Some(grant) if publisher == DEVELOPMENT_PUBLISHER && !self.href.contains('/') => {
                // Parsing an expired Profile is necessary for retirement and cleanup.
                // Consumers check the clock at each use, including replay.
                grant.deadline()?;
                let id = package_key_id(&grant.public_bytes()?);
                if self
                    .local_path
                    .as_ref()
                    .is_some_and(|p| p.allow_rebuild && p.signing_key_id == id)
                {
                    return Ok(());
                }
                Err("development Front key or rebuild policy mismatch".into())
            }
            _ => Err(
                "development authorization requires the reserved local Front and a filename".into(),
            ),
        }
    }
}

/// The authenticated management request may replace only the source and
/// publisher of the selected Front. The Service graph is never caller-supplied.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevelopmentFront {
    pub filename: String,
    pub expected_template_front_type: String,
    pub grant: DevelopmentGrant,
}

impl AppPackageSelection {
    pub fn development_grant(&self) -> Option<&DevelopmentGrant> {
        self.packages.get(&self.front_package)?.development()
    }

    pub fn with_development_front(&self, input: &DevelopmentFront) -> Result<Self, String> {
        self.check()?;
        let mut result = self.clone();
        let front = result
            .packages
            .get_mut(&self.front_package)
            .ok_or("missing Front")?;
        if front.local_path.is_some() || front.r#type != input.expected_template_front_type {
            return Err("expected a matching downloadable template Front".into());
        }
        let mut ty = front.actr_type()?;
        ty.publisher = DEVELOPMENT_PUBLISHER.to_owned();
        front.r#type = ty.to_program_identity();
        front.href.clone_from(&input.filename);
        front.sha256.clear();
        front
            .dependencies
            .insert("service".into(), self.primary_package.clone());
        front.local_path = Some(LocalRealmFront {
            signing_key_id: package_key_id(&input.grant.public_bytes()?),
            allow_rebuild: true,
            development: Some(input.grant.clone()),
        });
        result.check()?;
        Ok(result)
    }
}
