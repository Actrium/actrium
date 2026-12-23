//! Shared signed projections for protected VM execution. A launcher verifies
//! these against the actual ASP assignment before sending any evidence.
use super::{
    context::{Context, Purpose},
    proofs::{CurrentResult, ResultClaims},
    receipt::{Assessment, Receipt},
};
use crate::{
    app_profile::MAX_EXACT_INTEGER,
    verifier::{ActrStateRef, canonical_actr_id, hash_bytes, hash_json},
};
use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

/// Static operator-approved inputs. Keep the live generation and endpoint
/// keys out of this digest to avoid a circular dependence on an assignment.
#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Deployment {
    pub package_ref: String,
    pub realm: String,
    pub service: Uuid,
    pub pool: Uuid,
    pub release: [u8; 32],
    pub profile: [u8; 32],
    pub profile_sequence: u64,
    pub archive: [u8; 32],
    pub manifest: [u8; 32],
    pub model: [u8; 32],
    pub guest: [u8; 32],
    pub reference: [u8; 32],
    pub hardware_profile: [u8; 32],
    pub inventory: [u8; 32],
    pub device: [u8; 32],
    pub launcher: [u8; 32],
    pub verifier: [u8; 32],
    pub generation: u64,
}

impl Deployment {
    pub fn signing_input(&self) -> Result<Vec<u8>, &'static str> {
        if !crate::uri::is_realm_id(&self.package_ref)
            || self.pool.is_nil()
            || self.service.is_nil()
            || self.profile_sequence == 0
            || self.generation == 0
            || self.generation >= 1 << 53
            || self.profile_sequence >= 1 << 53
            || crate::uri::parse_realm_name(&self.realm).is_err()
            || [
                self.release,
                self.profile,
                self.archive,
                self.manifest,
                self.model,
                self.guest,
                self.reference,
                self.hardware_profile,
                self.inventory,
                self.device,
            ]
            .contains(&[0; 32])
            || self.verifier == self.launcher
        {
            return Err("incomplete compute deployment");
        }
        for raw in [&self.launcher, &self.verifier] {
            if VerifyingKey::from_bytes(raw)
                .map_err(|_| "bad execution key")?
                .is_weak()
            {
                return Err("weak execution key");
            }
        }
        Ok(crate::app_profile::jcs(&json!(["actrium/compute-deployment/4", self])).into_bytes())
    }
    pub fn digest(&self) -> Result<[u8; 32], &'static str> {
        Ok(hash_bytes(&self.signing_input()?))
    }
    pub fn verify(
        &self,
        operator: &VerifyingKey,
        sig: &[u8],
        _now: u64,
    ) -> Result<(), &'static str> {
        if operator.is_weak() || [self.launcher, self.verifier].contains(operator.as_bytes()) {
            return Err("untrusted deployment");
        }
        crate::verifier::check_proof(operator, &self.signing_input()?, sig)
            .map_err(|_| "invalid deployment signature")
    }
}

/// The OS supervisor authenticates these observations before registration.
#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    pub actor: String,
    pub operation: Uuid,
    pub revision: u64,
    pub generation: u64,
    pub instance: Uuid,
    pub deployment: [u8; 32],
    pub inventory: [u8; 32],
    pub entry: [u8; 32],
    pub applied_config: [u8; 32],
    pub guest_sign: [u8; 32],
    pub guest_dh: [u8; 32],
    pub sandbox: String,
    /// Set by the measured launcher after checking the live private network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_network_syd_policy: Option<[u8; 32]>,
    /// Effective Guest-log capture. Missing observations cannot prove closure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_log_capture: Option<bool>,
}

impl Launch {
    pub fn digest(&self, approved: &Deployment) -> Result<[u8; 32], &'static str> {
        if self.deployment != approved.digest()?
            || self.inventory != approved.inventory
            || self.entry != approved.guest
            || self.operation.is_nil()
            || self.instance.is_nil()
            || self.revision == 0
            || self.generation == 0
            || self.revision >= 1 << 53
            || self.generation >= 1 << 53
            || self.guest_sign == self.guest_dh
            || self.guest_dh == [0; 32]
            || self.applied_config == [0; 32]
            || self.closed_network_syd_policy == Some([0; 32])
            || self.sandbox != "syd-oci/1"
            || canonical_actr_id(&self.actor)
                .map_err(|_| "bad managed Actr")?
                .realm
                != approved.realm
            || VerifyingKey::from_bytes(&self.guest_sign)
                .map_err(|_| "bad Guest key")?
                .is_weak()
        {
            return Err("invalid protected launch");
        }
        Ok(hash_json("actrium/compute-launch/1", json!(self)))
    }
}

/// This state is resolved by Loran from signed registrations and durable
/// revision history. The launcher independently checks the Actr credential.
#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    pub principal: String,
    pub actor_key: [u8; 32],
    pub state: [u8; 32],
    pub revision: u64,
    pub policy: [u8; 32],
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Challenge {
    pub id: [u8; 16],
    pub nonce: [u8; 32],
    pub expires_ms: u64,
}

impl Challenge {
    pub fn context(
        &self,
        d: &Deployment,
        l: &Launch,
        r: &Registration,
    ) -> Result<Context, &'static str> {
        let launch_digest = l.digest(d)?;
        if self.id == [0; 16]
            || self.nonce == [0; 32]
            || self.expires_ms == 0
            || self.expires_ms > MAX_EXACT_INTEGER
            || r.revision == 0
            || r.revision > MAX_EXACT_INTEGER
            || VerifyingKey::from_bytes(&r.actor_key)
                .map_err(|_| "bad registered key")?
                .is_weak()
        {
            return Err("invalid challenge");
        }
        let channel = json!(["control", l.instance, hex::encode(d.launcher)]);
        let ctx = Context {
            challenge_id: self.id,
            nonce: self.nonce,
            realm: d.realm.clone(),
            subject: ActrStateRef {
                actr_id: l.actor.clone(),
                principal_id: r.principal.clone(),
                revision: r.revision,
                actr_state_digest: r.state.to_vec().into(),
            },
            actr_key_digest: hash_bytes(&r.actor_key),
            instance_id: l.instance,
            service_id: d.service,
            deployment_revision: l.revision,
            lease_generation: l.generation,
            profile_sequence: d.profile_sequence,
            policy_digest: r.policy,
            deployment_digest: l.deployment,
            reference_digest: d.reference,
            launch_digest,
            audience: "runtime-verifier".to_owned(),
            purpose: Purpose::RuntimeAdmission,
            model_digest: d.model,
            archive_digest: d.archive,
            recipient_key_digest: hash_bytes(&d.launcher),
            channel_digest: hash_bytes(crate::app_profile::jcs(&channel).as_bytes()),
            expires_at_ms: self.expires_ms,
        };
        ctx.fields()?;
        Ok(ctx)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub challenge: Challenge,
    pub claims: ResultClaims,
    pub assessment: Assessment,
    /// Hint only: not covered by `signature`. Callers must resolve the trusted
    /// `CurrentResult` independently before calling `Receipt::verify_default`.
    pub current: CurrentResult,
    pub signature: String,
    /// A second signed projection understood by the isolated OCI Guest.
    /// Rejects duplicate JSON object members when deserialized directly.
    #[serde(deserialize_with = "crate::signed_json::deserialize")]
    pub ticket: Value,
}

impl Grant {
    /// Build a receipt over `claims`, `assessment`, and `signature`.
    /// Resolve `current` from authoritative live state; do not trust `self.current`.
    pub fn receipt<'a>(&'a self, signature: &'a [u8; 64]) -> Receipt<'a> {
        Receipt {
            claims: &self.claims,
            assessment: &self.assessment,
            signature,
        }
    }
    pub fn signature_bytes(&self) -> Result<[u8; 64], &'static str> {
        let mut bytes = [0; 64];
        hex::decode_to_slice(&self.signature, &mut bytes).map_err(|_| "bad result signature")?;
        if self.signature != hex::encode(bytes) {
            return Err("noncanonical signature");
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn key(byte: u8) -> SigningKey {
        SigningKey::from_bytes(&[byte; 32])
    }

    fn fixture() -> (Deployment, Launch, Registration, Challenge) {
        let deployment = Deployment {
            package_ref: "model".into(),
            realm: "fixture@example.test".into(),
            service: Uuid::from_u128(2),
            pool: Uuid::from_u128(3),
            release: [1; 32],
            profile: [2; 32],
            profile_sequence: 7,
            archive: [4; 32],
            manifest: [5; 32],
            model: [6; 32],
            guest: [7; 32],
            reference: [8; 32],
            hardware_profile: [9; 32],
            inventory: [10; 32],
            device: [11; 32],
            launcher: key(18).verifying_key().to_bytes(),
            verifier: key(19).verifying_key().to_bytes(),
            generation: 9,
        };
        let launch = Launch {
            actor: "1.fixture@example.test".into(),
            operation: Uuid::from_u128(4),
            revision: 27,
            generation: 9,
            instance: Uuid::from_u128(1),
            deployment: deployment.digest().unwrap(),
            inventory: deployment.inventory,
            entry: deployment.guest,
            applied_config: [12; 32],
            guest_sign: key(20).verifying_key().to_bytes(),
            guest_dh: [21; 32],
            sandbox: "syd-oci/1".into(),
            closed_network_syd_policy: Some([22; 32]),
            guest_log_capture: Some(false),
        };
        let registration = Registration {
            principal: "ab".repeat(32),
            actor_key: key(23).verifying_key().to_bytes(),
            state: [24; 32],
            revision: 12,
            policy: [25; 32],
        };
        let challenge = Challenge {
            id: [1; 16],
            nonce: [2; 32],
            expires_ms: 1_800_000_000_000,
        };
        (deployment, launch, registration, challenge)
    }

    #[test]
    fn deployment_is_signed_under_new_domain_and_rejects_legacy_peer() {
        let (deployment, _, _, challenge) = fixture();
        let operator = key(40);
        let input = deployment.signing_input().unwrap();
        assert_eq!(
            input,
            crate::app_profile::jcs(&json!(["actrium/compute-deployment/4", deployment]))
                .into_bytes()
        );
        let signature = operator.sign(&input).to_bytes();
        deployment
            .verify(&operator.verifying_key(), &signature, 1)
            .unwrap();
        assert!(
            deployment
                .verify(&key(41).verifying_key(), &signature, 1)
                .is_err()
        );
        assert!(
            deployment
                .verify(&key(18).verifying_key(), &signature, 1)
                .is_err()
        );
        assert!(
            deployment
                .verify(&key(19).verifying_key(), &signature, 1)
                .is_err()
        );
        let mut altered = deployment.clone();
        altered.guest = [31; 32];
        assert!(
            altered
                .verify(&operator.verifying_key(), &signature, 1)
                .is_err()
        );
        altered.verifier = altered.launcher;
        assert!(altered.signing_input().is_err());
        altered.verifier = [0; 32];
        assert!(altered.signing_input().is_err());

        let mut legacy = json!(deployment);
        legacy["peer"] = json!(key(21).verifying_key().to_bytes());
        let legacy_input =
            crate::app_profile::jcs(&json!(["actrium/compute-deployment/3", legacy]));
        let legacy_signature = operator.sign(legacy_input.as_bytes()).to_bytes();
        assert!(
            deployment
                .verify(&operator.verifying_key(), &legacy_signature, 1)
                .is_err()
        );
        assert!(serde_json::from_value::<Deployment>(legacy).is_err());
        for peer_dh in [json!(null), json!(vec![21u8; 32])] {
            let mut legacy = json!(challenge);
            legacy["peer_dh"] = peer_dh;
            assert!(serde_json::from_value::<Challenge>(legacy).is_err());
        }
    }

    #[test]
    fn runtime_context_preserves_launcher_guest_and_assignment_bindings() {
        let (deployment, launch, registration, challenge) = fixture();
        let context = challenge
            .context(&deployment, &launch, &registration)
            .unwrap();
        assert_eq!(context.purpose, Purpose::RuntimeAdmission);
        assert_eq!(context.audience, "runtime-verifier");
        assert_eq!(
            context.recipient_key_digest,
            hash_bytes(&deployment.launcher)
        );
        assert_eq!(
            context.channel_digest,
            hash_bytes(
                crate::app_profile::jcs(&json!([
                    "control",
                    launch.instance,
                    hex::encode(deployment.launcher)
                ]))
                .as_bytes()
            )
        );
        let fields = context.fields().unwrap();
        assert_eq!(fields.len(), 24);
        assert!(context.verify(&fields, challenge.expires_ms - 1).is_ok());
        assert!(context.verify(&fields, challenge.expires_ms).is_err());

        for changed in [
            Launch {
                guest_sign: key(22).verifying_key().to_bytes(),
                ..launch.clone()
            },
            Launch {
                guest_dh: [22; 32],
                ..launch.clone()
            },
            Launch {
                instance: Uuid::from_u128(8),
                ..launch.clone()
            },
            Launch {
                generation: launch.generation + 1,
                ..launch.clone()
            },
            Launch {
                applied_config: [30; 32],
                ..launch.clone()
            },
        ] {
            let other = challenge
                .context(&deployment, &changed, &registration)
                .unwrap();
            assert_ne!(context.launch_digest, other.launch_digest);
            assert!(other.verify(&fields, challenge.expires_ms - 1).is_err());
        }
        let mut changed_challenge = challenge.clone();
        changed_challenge.nonce[0] ^= 1;
        let other = changed_challenge
            .context(&deployment, &launch, &registration)
            .unwrap();
        assert!(other.verify(&fields, challenge.expires_ms - 1).is_err());
        changed_challenge = challenge.clone();
        changed_challenge.id[0] ^= 1;
        let other = changed_challenge
            .context(&deployment, &launch, &registration)
            .unwrap();
        assert!(other.verify(&fields, challenge.expires_ms - 1).is_err());

        let mut invalid_launch = launch.clone();
        invalid_launch.guest_dh = [0; 32];
        assert!(
            challenge
                .context(&deployment, &invalid_launch, &registration)
                .is_err()
        );
        invalid_launch = launch.clone();
        invalid_launch.guest_sign = [0; 32];
        assert!(
            challenge
                .context(&deployment, &invalid_launch, &registration)
                .is_err()
        );
        let mut invalid_challenge = challenge.clone();
        invalid_challenge.id = [0; 16];
        assert!(
            invalid_challenge
                .context(&deployment, &launch, &registration)
                .is_err()
        );
        invalid_challenge = challenge.clone();
        invalid_challenge.nonce = [0; 32];
        assert!(
            invalid_challenge
                .context(&deployment, &launch, &registration)
                .is_err()
        );
        let mut invalid_registration = registration.clone();
        invalid_registration.actor_key = [0; 32];
        assert!(
            challenge
                .context(&deployment, &launch, &invalid_registration)
                .is_err()
        );
        invalid_registration = registration.clone();
        invalid_registration.revision = 0;
        assert!(
            challenge
                .context(&deployment, &launch, &invalid_registration)
                .is_err()
        );
        invalid_registration.revision = MAX_EXACT_INTEGER + 1;
        assert!(
            challenge
                .context(&deployment, &launch, &invalid_registration)
                .is_err()
        );
    }

    #[test]
    fn grant_ticket_rejects_duplicate_json_keys() {
        let (_, _, _, challenge) = fixture();
        let grant_json = format!(
            r#"{{
                "challenge": {},
                "claims": {{"id":{},"revocation_generation":1,"issued_at_ms":100,"not_after_ms":200,"evidence_digest":{},"assessment_digest":{}}},
                "assessment": {{"permission":"ALLOW","policy_version":"default-v1","tcb":"UpToDate","advisories":[],"warnings":[],"coverage":{{"cpu":"verified","boot":"verified","accelerator":"verified","attachment":"unknown"}},"profile_digest":{},"findings_digest":{},"previous":null,"admission":null}},
                "current": {{"id":{},"revocation_generation":1,"deadline_ms":200}},
                "signature": "{}",
                "ticket": {{"a":1,"a":2}}
            }}"#,
            serde_json::to_string(&challenge).unwrap(),
            serde_json::to_string(&[1u8; 16]).unwrap(),
            serde_json::to_string(&[2u8; 32]).unwrap(),
            serde_json::to_string(&[3u8; 32]).unwrap(),
            serde_json::to_string(&[4u8; 32]).unwrap(),
            serde_json::to_string(&[5u8; 32]).unwrap(),
            serde_json::to_string(&[1u8; 16]).unwrap(),
            "00".repeat(64),
        );
        assert!(serde_json::from_str::<Grant>(&grant_json).is_err());
    }
}
