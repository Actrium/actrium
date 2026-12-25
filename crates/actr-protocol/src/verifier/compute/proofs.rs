//! Detached Ed25519 signatures over canonical compute transcripts.
//!
//! Reconstruct the expected context from trusted state and select keys from
//! the accepted Profile, registration and launch record. The
//! verifier owns atomic challenge consumption, live policy and revocation.
//! No lab subject, fixture key or hardware-specific interpretation lives here.

use super::{Binding, MAX_CHALLENGE_TTL_MS, NO_EXPIRY_MS, context::Context, is_expired};
use crate::{
    app_profile::{MAX_EXACT_INTEGER, jcs},
    verifier::{MAX_ISSUED_AT_SKEW_MS, check_proof, hash_bytes, tagged_json},
};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use serde_json::json;

fn check(key: &VerifyingKey, input: &[u8], signature: &[u8]) -> Result<(), &'static str> {
    if key.is_weak() {
        return Err("weak compute signer");
    }
    check_proof(key, input, signature).map_err(|_| "invalid compute signature")
}

fn challenge_bytes(binding: &Binding) -> Vec<u8> {
    tagged_json(
        "actrium/compute-challenge/1",
        json!(hex::encode(binding.context)),
    )
}

/// Input for the existing Realm signer. Deliver the canonical context array
/// alongside the detached signature. The signer never receives a raw quote.
pub fn challenge_input(expected: &Context, now_ms: u64) -> Result<Vec<u8>, &'static str> {
    let binding = expected.verify(&expected.fields()?, now_ms)?;
    if expected.expires_at_ms.saturating_sub(now_ms) > MAX_CHALLENGE_TTL_MS {
        return Err("challenge validity exceeds maximum TTL");
    }
    Ok(challenge_bytes(&binding))
}

/// A challenge verified against the expected authority and the local context.
pub struct VerifiedChallenge<'a> {
    expected: &'a Context,
    binding: Binding,
}

/// Require exact v1 wire bytes before allowing a participant to sign.
pub fn verify_challenge<'a>(
    expected: &'a Context,
    wire: &[u8],
    issuer: &VerifyingKey,
    signature: &[u8],
    now_ms: u64,
) -> Result<VerifiedChallenge<'a>, &'static str> {
    let binding = expected.verify_bytes(wire, now_ms)?;
    // Allow bounded clock lag behind the issuer so a freshly issued max-TTL challenge is accepted.
    if expected.expires_at_ms.saturating_sub(now_ms)
        > MAX_CHALLENGE_TTL_MS.saturating_add(MAX_ISSUED_AT_SKEW_MS)
    {
        return Err("challenge validity exceeds maximum TTL");
    }
    check(issuer, &challenge_bytes(&binding), signature)?;
    Ok(VerifiedChallenge { expected, binding })
}

/// The launcher commits to the original evidence. For Guest possession,
/// the caller must select both `guest_sign` and `agreement_key` from the
/// authenticated live `Launch` record (`launch.guest_sign`, `launch.guest_dh`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Possession {
    Actr,
    Launcher {
        evidence_digest: [u8; 32],
    },
    Guest {
        guest_sign: [u8; 32],
        agreement_key: [u8; 32],
    },
}

impl VerifiedChallenge<'_> {
    pub fn context(&self) -> &Context {
        self.expected
    }

    pub fn binding(&self) -> &Binding {
        &self.binding
    }

    /// Sign only after checking the local role, endpoint key and challenge.
    /// A managed Actor can pass these bytes to its existing identity signer.
    pub fn proof_input(
        &self,
        role: Possession,
        signer: &VerifyingKey,
        now_ms: u64,
    ) -> Result<Vec<u8>, &'static str> {
        let ctx = self.expected;
        if now_ms >= ctx.expires_at_ms || signer.is_weak() {
            return Err("expired challenge or weak compute signer");
        }
        let input = match role {
            Possession::Actr => {
                if hash_bytes(signer.as_bytes()) != ctx.actr_key_digest {
                    return Err("different Actr credential");
                }
                json!([
                    "actrium/compute-actr-proof/1",
                    hex::encode(self.binding.context),
                    hex::encode(signer.as_bytes()),
                    serde_json::Value::Null,
                ])
            }
            Possession::Launcher { evidence_digest } => {
                if hash_bytes(signer.as_bytes()) != ctx.recipient_key_digest {
                    return Err("different admission recipient");
                }
                if evidence_digest == [0; 32] {
                    return Err("missing proof commitment");
                }
                json!([
                    "actrium/compute-launcher-proof/1",
                    hex::encode(self.binding.context),
                    hex::encode(signer.as_bytes()),
                    hex::encode(evidence_digest),
                ])
            }
            Possession::Guest {
                guest_sign,
                agreement_key,
            } => {
                if signer.as_bytes() != &guest_sign {
                    return Err("different Guest credential");
                }
                if agreement_key == [0; 32] || guest_sign == agreement_key {
                    return Err("invalid Guest key pair");
                }
                json!([
                    "actrium/guest-proof/2",
                    ctx.instance_id,
                    hex::encode(self.binding.context),
                    hex::encode(guest_sign),
                    hex::encode(agreement_key),
                    ctx.purpose.as_str(),
                    hex::encode(ctx.model_digest),
                ])
            }
        };
        Ok(jcs(&input).into_bytes())
    }

    /// Sign with a local participant key. Never pass a Realm signer here.
    pub fn sign(
        &self,
        role: Possession,
        key: &SigningKey,
        now_ms: u64,
    ) -> Result<[u8; 64], &'static str> {
        let input = self.proof_input(role, &key.verifying_key(), now_ms)?;
        Ok(key.sign(&input).to_bytes())
    }

    /// Supply the authorized role and key from the live launch record.
    /// Trusting a key supplied alongside its signature defeats possession checks.
    pub fn verify(
        &self,
        role: Possession,
        key: &VerifyingKey,
        signature: &[u8],
        now_ms: u64,
    ) -> Result<(), &'static str> {
        check(key, &self.proof_input(role, key, now_ms)?, signature)
    }
}

/// Result fields outside the 24-field context. Compute the assessment digest
/// from the exact approved projection of provider versions, coverage, findings
/// and decision. Derive the evidence digest from the submitted evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultClaims {
    pub id: [u8; 16],
    pub revocation_generation: u64,
    pub issued_at_ms: u64,
    pub not_after_ms: u64,
    pub evidence_digest: [u8; 32],
    pub assessment_digest: [u8; 32],
}

/// Independently resolved current result pointer and earliest deadline
/// across the active lease, policy, collateral and prerequisite authorizations.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurrentResult {
    pub id: [u8; 16],
    pub revocation_generation: u64,
    pub deadline_ms: u64,
}

impl ResultClaims {
    /// Construct the exact input for Realm signing. The signed context digest
    /// includes the model, archive, key, independent revisions and channel.
    pub fn signing_input(&self, expected: &Context) -> Result<Vec<u8>, &'static str> {
        if self.id == [0; 16]
            || self.revocation_generation > MAX_EXACT_INTEGER
            || self.issued_at_ms == 0
            || self.issued_at_ms > MAX_EXACT_INTEGER
            || (self.not_after_ms != NO_EXPIRY_MS
                && (self.issued_at_ms >= self.not_after_ms
                    || self.not_after_ms > MAX_EXACT_INTEGER))
            || self.evidence_digest == [0; 32]
            || self.assessment_digest == [0; 32]
        {
            return Err("invalid compute result");
        }
        // Issuance must follow a live challenge. The resulting authorization
        // can remain valid after that challenge has been consumed.
        let binding = expected.verify(&expected.fields()?, self.issued_at_ms)?;
        Ok(jcs(&json!([
            "actrium/compute-result/1",
            hex::encode(binding.context),
            hex::encode(self.id),
            self.revocation_generation.to_string(),
            self.issued_at_ms.to_string(),
            self.not_after_ms.to_string(),
            hex::encode(self.evidence_digest),
            hex::encode(self.assessment_digest),
        ]))
        .into_bytes())
    }

    /// Verify the signed projection against the current scope and live state.
    /// A valid signature alone makes no policy decision about the assessment.
    pub fn verify(
        &self,
        expected: &Context,
        current: &CurrentResult,
        issuer: &VerifyingKey,
        signature: &[u8],
        now_ms: u64,
    ) -> Result<(), &'static str> {
        let within_current = current.deadline_ms == NO_EXPIRY_MS
            || (self.not_after_ms != NO_EXPIRY_MS && self.not_after_ms <= current.deadline_ms);
        let live = self.issued_at_ms <= now_ms.saturating_add(MAX_ISSUED_AT_SKEW_MS)
            && !is_expired(self.not_after_ms, now_ms)
            && !is_expired(current.deadline_ms, now_ms);
        if self.id != current.id
            || self.revocation_generation != current.revocation_generation
            || current.revocation_generation > MAX_EXACT_INTEGER
            || current.deadline_ms > MAX_EXACT_INTEGER
            || !within_current
            || !live
        {
            return Err("stale or superseded compute result");
        }
        check(issuer, &self.signing_input(expected)?, signature)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verifier::compute::context::tests::fixture;

    fn key(byte: u8) -> SigningKey {
        SigningKey::from_bytes(&[byte; 32])
    }

    fn challenge(ctx: &Context) -> VerifiedChallenge<'_> {
        let now = ctx.expires_at_ms - 500;
        let wire = jcs(&json!(ctx.fields().unwrap()));
        let sig = key(40).sign(&challenge_input(ctx, now).unwrap());
        verify_challenge(
            ctx,
            wire.as_bytes(),
            &key(40).verifying_key(),
            &sig.to_bytes(),
            now,
        )
        .unwrap()
    }

    #[test]
    fn challenge_is_canonical_scoped_and_expiring() {
        let ctx = fixture();
        let now = ctx.expires_at_ms - 500;
        let issuer = key(40);
        let public = issuer.verifying_key();
        let wire = jcs(&json!(ctx.fields().unwrap()));
        let sig = issuer.sign(&challenge_input(&ctx, now).unwrap()).to_bytes();
        // Independent Ed25519 signature over the synthetic binding vector.
        assert_eq!(
            hex::encode(sig),
            concat!(
                "4b80215c7ea5fed533967fb0af430f24b78acfc3890cd06f73d0f71e98817535",
                "05125e9d51d6f1e0f25d5b5daa07a2fb0275f7b239854b74aa27a948521b2c08"
            )
        );
        let valid = |ctx: &Context, wire: &str, key: &VerifyingKey, sig: &[u8], now| {
            verify_challenge(ctx, wire.as_bytes(), key, sig, now).is_ok()
        };
        assert!(valid(&ctx, &wire, &public, &sig, now));
        assert!(challenge_input(&ctx, ctx.expires_at_ms - MAX_CHALLENGE_TTL_MS).is_ok());
        assert!(challenge_input(&ctx, ctx.expires_at_ms - MAX_CHALLENGE_TTL_MS - 1).is_err());
        assert!(valid(
            &ctx,
            &wire,
            &public,
            &sig,
            ctx.expires_at_ms - MAX_CHALLENGE_TTL_MS - MAX_ISSUED_AT_SKEW_MS
        ));
        assert!(!valid(
            &ctx,
            &wire,
            &public,
            &sig,
            ctx.expires_at_ms - MAX_CHALLENGE_TTL_MS - MAX_ISSUED_AT_SKEW_MS - 1
        ));
        assert!(!valid(&ctx, &wire, &public, &sig, ctx.expires_at_ms));
        assert!(!valid(&ctx, &format!("{wire}\n"), &public, &sig, now));
        assert!(!valid(&ctx, &wire, &public, &sig[..63], now));
        assert!(!valid(&ctx, &wire, &key(41).verifying_key(), &sig, now));
        let mut noncanonical = sig;
        noncanonical[32..].fill(0xff);
        assert!(!valid(&ctx, &wire, &public, &noncanonical, now));
        let legacy = json!({
            "domain": "example/challenge/1",
            "context": ctx.fields().unwrap(),
            "digest": hex::encode(hash_bytes(wire.as_bytes())),
        });
        let legacy_sig = issuer.sign(jcs(&legacy).as_bytes()).to_bytes();
        assert!(!valid(&ctx, &wire, &public, &legacy_sig, now));
        let weak = VerifyingKey::from_bytes(&[0; 32]).unwrap();
        assert!(!valid(&ctx, &wire, &weak, &sig, now));
        for changed in [
            Context {
                channel_digest: [3; 32],
                ..ctx.clone()
            },
            Context {
                model_digest: [4; 32],
                ..ctx.clone()
            },
            Context {
                launch_digest: [5; 32],
                ..ctx.clone()
            },
        ] {
            let other = jcs(&json!(changed.fields().unwrap()));
            assert!(!valid(&changed, &wire, &public, &sig, now));
            assert!(!valid(&changed, &other, &public, &sig, now));
        }
    }

    #[test]
    fn possession_binds_role_credential_and_commitment() {
        let actor = key(11);
        let guest_key = [4; 32];
        let ctx = Context {
            actr_key_digest: hash_bytes(actor.verifying_key().as_bytes()),
            recipient_key_digest: hash_bytes(actor.verifying_key().as_bytes()),
            ..fixture()
        };
        let checked = challenge(&ctx);
        let now = ctx.expires_at_ms - 2;
        let roles = [
            Possession::Actr,
            Possession::Launcher {
                evidence_digest: guest_key,
            },
            Possession::Guest {
                guest_sign: actor.verifying_key().to_bytes(),
                agreement_key: guest_key,
            },
        ];
        // Use the same key and payload to isolate signature domain separation.
        let public = actor.verifying_key();
        let expected_guest_input = jcs(&json!([
            "actrium/guest-proof/2",
            ctx.instance_id,
            hex::encode(checked.binding().context),
            hex::encode(public.as_bytes()),
            hex::encode(guest_key),
            ctx.purpose.as_str(),
            hex::encode(ctx.model_digest),
        ]));
        assert_eq!(
            checked.proof_input(roles[2], &public, now).unwrap(),
            expected_guest_input.as_bytes()
        );
        for role in roles {
            let sig = checked.sign(role, &actor, now).unwrap();
            for other in roles {
                assert_eq!(
                    checked.verify(other, &public, &sig, now).is_ok(),
                    role == other
                );
            }
            assert!(
                checked
                    .verify(role, &key(12).verifying_key(), &sig, now)
                    .is_err()
            );
            assert!(
                checked
                    .verify(role, &public, &sig, ctx.expires_at_ms)
                    .is_err()
            );
            assert!(checked.sign(role, &actor, ctx.expires_at_ms).is_err());
        }
        let sig = checked.sign(roles[1], &actor, now).unwrap();
        assert!(
            checked
                .verify(
                    Possession::Launcher {
                        evidence_digest: [7; 32]
                    },
                    &public,
                    &sig,
                    now
                )
                .is_err()
        );
        assert!(checked.sign(Possession::Actr, &key(12), now).is_err());
        let guest_sig = checked.sign(roles[2], &actor, now).unwrap();
        assert!(
            checked
                .verify(
                    Possession::Guest {
                        guest_sign: public.to_bytes(),
                        agreement_key: [7; 32]
                    },
                    &public,
                    &guest_sig,
                    now,
                )
                .is_err()
        );
        assert!(
            checked
                .verify(
                    Possession::Guest {
                        guest_sign: key(12).verifying_key().to_bytes(),
                        agreement_key: guest_key,
                    },
                    &public,
                    &guest_sig,
                    now,
                )
                .is_err()
        );
        assert!(
            checked
                .sign(
                    Possession::Guest {
                        guest_sign: public.to_bytes(),
                        agreement_key: [0; 32]
                    },
                    &actor,
                    now,
                )
                .is_err()
        );
        assert!(
            checked
                .sign(
                    Possession::Guest {
                        guest_sign: public.to_bytes(),
                        agreement_key: public.to_bytes(),
                    },
                    &actor,
                    now,
                )
                .is_err()
        );
        let admission = Context {
            channel_digest: [33; 32],
            ..ctx
        };
        let checked = challenge(&admission);
        assert!(checked.sign(roles[1], &key(12), now).is_err());
        assert!(checked.verify(roles[1], &public, &sig, now).is_err());
        assert!(checked.sign(roles[1], &actor, now).is_ok());
    }

    #[test]
    fn result_checks_current_pointer_scope_coverage_and_source_deadlines() {
        let ctx = fixture();
        let issuer = key(40);
        let now = ctx.expires_at_ms;
        let claims = ResultClaims {
            id: [0xab; 16],
            revocation_generation: 14,
            issued_at_ms: now - 500,
            not_after_ms: now + 500,
            evidence_digest: [0xbc; 32],
            assessment_digest: [0xcd; 32],
        };
        let current = CurrentResult {
            id: claims.id,
            revocation_generation: 14,
            deadline_ms: now + 500,
        };
        let sig = issuer.sign(&claims.signing_input(&ctx).unwrap()).to_bytes();
        assert_eq!(
            hex::encode(sig),
            concat!(
                "bab79256e82d692997edd5201c2e36ad0cb02c14212fb5ccbdc435ece47b093d",
                "25aed8d56371bba859b368decfb71e97677e6954646c950c61b63f1f69c0f705"
            )
        );
        let valid = |claims: ResultClaims, current: CurrentResult, ctx: &Context, now| {
            claims
                .verify(ctx, &current, &issuer.verifying_key(), &sig, now)
                .is_ok()
        };
        assert!(valid(claims, current, &ctx, now));
        assert!(valid(
            claims,
            current,
            &ctx,
            claims.issued_at_ms - MAX_ISSUED_AT_SKEW_MS
        ));
        assert!(!valid(
            claims,
            current,
            &ctx,
            claims.issued_at_ms - MAX_ISSUED_AT_SKEW_MS - 1
        ));
        assert!(!valid(claims, current, &ctx, now + 500));
        assert!(!valid(
            claims,
            current,
            &Context {
                archive_digest: [5; 32],
                ..ctx.clone()
            },
            now
        ));
        for stale in [
            CurrentResult {
                id: [3; 16],
                ..current
            },
            CurrentResult {
                revocation_generation: 15,
                ..current
            },
            CurrentResult {
                deadline_ms: now + 499,
                ..current
            },
            CurrentResult {
                deadline_ms: u64::MAX,
                ..current
            },
            CurrentResult {
                revocation_generation: MAX_EXACT_INTEGER + 1,
                ..current
            },
        ] {
            assert!(!valid(claims, stale, &ctx, now));
        }
        for invalid in [
            ResultClaims {
                revocation_generation: MAX_EXACT_INTEGER + 1,
                ..claims
            },
            ResultClaims {
                not_after_ms: MAX_EXACT_INTEGER + 1,
                ..claims
            },
            ResultClaims {
                issued_at_ms: MAX_EXACT_INTEGER + 1,
                not_after_ms: MAX_EXACT_INTEGER + 2,
                ..claims
            },
        ] {
            assert!(invalid.signing_input(&ctx).is_err());
        }
        for changed in [
            ResultClaims {
                evidence_digest: [7; 32],
                ..claims
            },
            ResultClaims {
                assessment_digest: [8; 32],
                ..claims
            },
            ResultClaims {
                not_after_ms: now + 499,
                ..claims
            },
        ] {
            assert!(!valid(changed, current, &ctx, now));
        }
        assert!(
            ResultClaims {
                issued_at_ms: now,
                ..claims
            }
            .signing_input(&ctx)
            .is_err()
        );
    }

    #[test]
    fn startup_once_result_has_no_expiry_and_rejects_finite_current_mismatch() {
        let ctx = fixture();
        let issuer = key(40);
        let issued = ctx.expires_at_ms - 500;
        let claims = ResultClaims {
            id: [0xab; 16],
            revocation_generation: 14,
            issued_at_ms: issued,
            not_after_ms: NO_EXPIRY_MS,
            evidence_digest: [0xbc; 32],
            assessment_digest: [0xcd; 32],
        };
        let current = CurrentResult {
            id: claims.id,
            revocation_generation: 14,
            deadline_ms: NO_EXPIRY_MS,
        };
        let sig = issuer.sign(&claims.signing_input(&ctx).unwrap()).to_bytes();
        assert!(
            claims
                .verify(&ctx, &current, &issuer.verifying_key(), &sig, issued)
                .is_ok()
        );
        assert!(
            claims
                .verify(
                    &ctx,
                    &current,
                    &issuer.verifying_key(),
                    &sig,
                    issued + 86_400_000 * 365
                )
                .is_ok()
        );
        assert!(
            claims
                .verify(
                    &ctx,
                    &current,
                    &issuer.verifying_key(),
                    &sig,
                    issued - MAX_ISSUED_AT_SKEW_MS - 1
                )
                .is_err()
        );
        assert!(
            claims
                .verify(
                    &ctx,
                    &CurrentResult {
                        deadline_ms: issued + 500,
                        ..current
                    },
                    &issuer.verifying_key(),
                    &sig,
                    issued,
                )
                .is_err()
        );
        let mut huge_ctx = ctx.clone();
        huge_ctx.expires_at_ms = MAX_EXACT_INTEGER + 10;
        assert!(
            ResultClaims {
                issued_at_ms: MAX_EXACT_INTEGER + 1,
                not_after_ms: NO_EXPIRY_MS,
                ..claims
            }
            .signing_input(&huge_ctx)
            .is_err()
        );
    }
}
