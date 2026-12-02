use std::fmt::Write;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Fingerprints measured by the Service Host for one completed workload start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorStateFingerprints {
    pub package: [u8; 32],
    pub instance_configuration: [u8; 32],
    pub effective_capabilities: [u8; 32],
    pub workload: ActorStateWorkload,
}

/// Workload-specific facts supplied by the Host for the running instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "fingerprints", rename_all = "lowercase")]
pub enum ActorStateWorkload {
    /// A WASM Service run.
    Wasm,
    /// An OCI Service run with measured image and isolation facts.
    Oci(OciActorStateFingerprints),
}

/// OCI facts measured for the exact image and sandbox used by this run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OciActorStateFingerprints {
    /// Digest of the verified OCI image manifest selected by the package.
    pub image_manifest: [u8; 32],
    /// Fingerprint of the effective OCI launch configuration.
    pub runtime_configuration: [u8; 32],
    /// Fingerprint of the Syd policy applied to this run.
    pub sandbox_policy: [u8; 32],
    /// Fingerprint of the Host environment on which isolation depends.
    pub host_environment: [u8; 32],
}

impl ActorStateFingerprints {
    pub(crate) fn is_complete(&self) -> bool {
        let present = |value: &[u8; 32]| *value != [0; 32];
        present(&self.package)
            && present(&self.instance_configuration)
            && present(&self.effective_capabilities)
            && match self.workload {
                ActorStateWorkload::Wasm => true,
                ActorStateWorkload::Oci(oci) => {
                    present(&oci.image_manifest)
                        && present(&oci.runtime_configuration)
                        && present(&oci.sandbox_policy)
                        && present(&oci.host_environment)
                }
            }
    }

    /// Hash the versioned state encoding documented in the Actor state profile.
    pub fn digest(&self, actor_id: &str, revision: u64) -> [u8; 32] {
        let mut fields = vec![
            "actrium.actor-state/2".to_owned(),
            actor_id.to_owned(),
            revision.to_string(),
            hex_digest(&self.package),
            hex_digest(&self.instance_configuration),
            hex_digest(&self.effective_capabilities),
        ];
        match self.workload {
            ActorStateWorkload::Wasm => fields.push("wasm".to_owned()),
            ActorStateWorkload::Oci(oci) => {
                fields.extend([
                    "oci".to_owned(),
                    hex_digest(&oci.image_manifest),
                    hex_digest(&oci.runtime_configuration),
                    hex_digest(&oci.sandbox_policy),
                    hex_digest(&oci.host_environment),
                ]);
            }
        }
        let encoded = serde_json::to_vec(&fields).expect("serializing JSON strings cannot fail");
        Sha256::digest(encoded).into()
    }
}

pub(crate) fn hex_digest(bytes: &[u8; 32]) -> String {
    let mut encoded = String::with_capacity(64);
    for byte in bytes {
        write!(encoded, "{byte:02x}").expect("writing to a String cannot fail");
    }
    encoded
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ActorStateCommit {
    pub(crate) revision: u64,
    pub(crate) fingerprints: ActorStateFingerprints,
    pub(crate) digest: [u8; 32],
    pub(crate) running_instance: Option<String>,
}

impl ActorStateCommit {
    pub(crate) fn is_valid_for(&self, actor_id: &str) -> bool {
        self.revision != 0
            && self.fingerprints.is_complete()
            && self.digest == self.fingerprints.digest(actor_id, self.revision)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ActorStateCommit, ActorStateFingerprints, ActorStateWorkload, OciActorStateFingerprints,
    };

    fn oci_fingerprints() -> ActorStateFingerprints {
        ActorStateFingerprints {
            package: [1; 32],
            instance_configuration: [2; 32],
            effective_capabilities: [3; 32],
            workload: ActorStateWorkload::Oci(OciActorStateFingerprints {
                image_manifest: [4; 32],
                runtime_configuration: [5; 32],
                sandbox_policy: [6; 32],
                host_environment: [7; 32],
            }),
        }
    }

    #[test]
    fn oci_digest_matches_profile_vector() {
        let digest = oci_fingerprints().digest("actor-1", 1);
        assert_eq!(
            super::hex_digest(&digest),
            "b22ada055d98cc8b02d6743edc2b49d6c58c616537f69242df0f37748e7a5f66"
        );
    }

    #[test]
    fn oci_digest_binds_each_isolation_fingerprint() {
        let original = oci_fingerprints();
        let digest = original.digest("actor-1", 1);
        for index in 0..4 {
            let mut changed = original;
            let ActorStateWorkload::Oci(oci) = &mut changed.workload else {
                unreachable!();
            };
            let field = match index {
                0 => &mut oci.image_manifest,
                1 => &mut oci.runtime_configuration,
                2 => &mut oci.sandbox_policy,
                _ => &mut oci.host_environment,
            };
            field[0] ^= 1;
            assert_ne!(digest, changed.digest("actor-1", 1));
        }

        let mut wasm = original;
        wasm.workload = ActorStateWorkload::Wasm;
        assert_ne!(digest, wasm.digest("actor-1", 1));
        assert_ne!(digest, original.digest("actor-1", 2));
    }

    #[test]
    fn persisted_oci_commit_rejects_changed_fingerprints() {
        let fingerprints = oci_fingerprints();
        let commit = ActorStateCommit {
            revision: 1,
            digest: fingerprints.digest("actor-1", 1),
            fingerprints,
            running_instance: Some("run-1".into()),
        };
        let encoded = serde_json::to_vec(&commit).unwrap();
        let mut decoded: ActorStateCommit = serde_json::from_slice(&encoded).unwrap();
        assert!(decoded.is_valid_for("actor-1"));
        let ActorStateWorkload::Oci(oci) = &mut decoded.fingerprints.workload else {
            unreachable!();
        };
        oci.sandbox_policy[0] ^= 1;
        assert!(!decoded.is_valid_for("actor-1"));
    }

    #[test]
    fn oci_commit_rejects_missing_measurements() {
        let mut fingerprints = oci_fingerprints();
        let ActorStateWorkload::Oci(oci) = &mut fingerprints.workload else {
            unreachable!();
        };
        oci.host_environment = [0; 32];
        let commit = ActorStateCommit {
            revision: 1,
            digest: fingerprints.digest("actor-1", 1),
            fingerprints,
            running_instance: Some("run-1".into()),
        };
        assert!(!commit.is_valid_for("actor-1"));
    }
}
