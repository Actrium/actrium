//! Fresh confirmation of a compute release approval for Discovery.
use actr_protocol::app_profile::jcs;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub(super) const PATH: &str = "/verifier/v1/release-baseline-status";
pub(super) const MAX_RESPONSE: usize = 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub receipt: [u8; 16],
    pub nonce: [u8; 32],
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Response {
    pub deadline_ms: u64,
    pub authority_digest: [u8; 32],
    pub signature: String,
}

pub(super) fn input(
    realm: &str,
    request: &Request,
    commitment: &[u8; 32],
    authority_digest: &[u8; 32],
    deadline_ms: u64,
) -> Vec<u8> {
    jcs(&json!([
        "actrium/discovery-release-status/2",
        realm,
        hex::encode(request.receipt),
        hex::encode(request.nonce),
        hex::encode(commitment),
        hex::encode(authority_digest),
        deadline_ms.to_string()
    ]))
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use actr_protocol::verifier::check_proof;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn signed_status_cannot_be_replayed_or_reassigned() {
        let key = SigningKey::from_bytes(&[11; 32]);
        let realm = "demo@example.test";
        let valid = Request {
            receipt: [1; 16],
            nonce: [2; 32],
        };
        let signed = input(realm, &valid, &[3; 32], &[4; 32], 1000);
        let signature = key.sign(&signed).to_bytes();
        let valid_proof =
            |bytes: &[u8]| check_proof(&key.verifying_key(), bytes, &signature).is_ok();
        assert!(valid_proof(&signed));
        for wrong in [
            input(
                realm,
                &Request {
                    nonce: [4; 32],
                    ..valid
                },
                &[3; 32],
                &[4; 32],
                1000,
            ),
            input(
                realm,
                &Request {
                    receipt: [4; 16],
                    ..valid
                },
                &[3; 32],
                &[4; 32],
                1000,
            ),
            input(realm, &valid, &[5; 32], &[4; 32], 1000),
            input(realm, &valid, &[3; 32], &[5; 32], 1000),
            input(realm, &valid, &[3; 32], &[4; 32], 1001),
            input("other@example.test", &valid, &[3; 32], &[4; 32], 1000),
        ] {
            assert!(!valid_proof(&wrong));
        }
    }
}
