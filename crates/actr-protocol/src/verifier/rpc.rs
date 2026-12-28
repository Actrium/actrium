//! Verifier grants for authenticated RPC transports.
use super::{RealmVerifier, hash_bytes};
use prost::Message;
pub const PATH: &str = "/rpc-authorization/query";
#[derive(Clone, PartialEq, Eq, Message)]
pub struct Request {
    #[prost(bytes = "vec", tag = "1")]
    pub policy_digest: Vec<u8>,
    #[prost(uint64, tag = "2")]
    pub profile_sequence: u64,
    #[prost(message, optional, tag = "3")]
    pub channel: Option<Channel>,
    #[prost(string, tag = "4")]
    pub route: String,
    #[prost(bytes = "vec", tag = "5")]
    pub nonce: Vec<u8>,
    #[prost(string, tag = "6")]
    pub requester: String,
    #[prost(bytes = "vec", tag = "7")]
    pub invocation_digest: Vec<u8>,
}
#[derive(Clone, PartialEq, Eq, Message)]
pub struct Channel {
    #[prost(string, tag = "1")]
    pub caller: String,
    #[prost(string, tag = "2")]
    pub service: String,
    #[prost(string, tag = "3")]
    pub caller_runtime: String,
    #[prost(string, tag = "4")]
    pub service_runtime: String,
    #[prost(string, tag = "5")]
    pub transport: String,
    #[prost(string, tag = "6")]
    pub channel_id: String,
    #[prost(bytes = "vec", tag = "7")]
    pub caller_key: Vec<u8>,
    #[prost(bytes = "vec", tag = "8")]
    pub service_key: Vec<u8>,
    #[prost(bytes = "vec", tag = "9")]
    pub caller_noise: Vec<u8>,
    #[prost(bytes = "vec", tag = "10")]
    pub service_noise: Vec<u8>,
    #[prost(bytes = "vec", tag = "11")]
    pub handshake_hash: Vec<u8>,
    #[prost(bytes = "vec", tag = "12")]
    pub transcript_digest: Vec<u8>,
    #[prost(bytes = "vec", tag = "13")]
    pub transport_binding: Vec<u8>,
    #[prost(uint64, tag = "14")]
    pub generation: u64,
}
#[derive(Clone, PartialEq, Eq, Message)]
pub struct Claims {
    #[prost(bytes = "vec", tag = "1")]
    pub request_digest: Vec<u8>,
    #[prost(uint64, tag = "2")]
    pub issued_at_ms: u64,
    #[prost(uint64, tag = "3")]
    pub not_after_ms: u64,
    #[prost(bool, tag = "4")]
    pub measured: bool,
    #[prost(bool, tag = "5")]
    pub debug: bool,
    #[prost(string, tag = "6")]
    pub instance: String,
    #[prost(uint64, tag = "7")]
    pub lease_generation: u64,
    #[prost(bytes = "vec", tag = "8")]
    pub admission: Vec<u8>,
    #[prost(bytes = "vec", tag = "9")]
    pub launch_digest: Vec<u8>,
    #[prost(bytes = "vec", tag = "10")]
    pub deployment_digest: Vec<u8>,
    #[prost(bytes = "vec", tag = "11")]
    pub guest_digest: Vec<u8>,
    #[prost(bytes = "vec", tag = "12")]
    pub profile_digest: Vec<u8>,
    #[prost(bytes = "vec", tag = "13")]
    pub authority_digest: Vec<u8>,
}
#[derive(Clone, PartialEq, Eq, Message)]
pub struct Grant {
    #[prost(message, optional, tag = "1")]
    pub claims: Option<Claims>,
    #[prost(bytes = "vec", tag = "2")]
    pub signature: Vec<u8>,
}

fn digest32(bytes: &[u8]) -> bool {
    bytes.len() == 32 && bytes.iter().any(|v| *v != 0)
}
fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && s.bytes().all(|b| b.is_ascii_graphic())
}

impl Request {
    pub fn validate(&self) -> Result<(), String> {
        let c = self
            .channel
            .as_ref()
            .ok_or("missing authenticated channel")?;
        let caller = super::canonical_actr_id(&c.caller)?;
        let service = super::canonical_actr_id(&c.service)?;
        if (self.requester != c.caller && self.requester != c.service)
            || !digest32(&self.invocation_digest)
            || caller.realm != service.realm
            || caller == service
            || self.profile_sequence == 0
            || !valid_name(&self.route)
            || !matches!(c.transport.as_str(), "relay" | "webrtc")
            || ![&c.caller_runtime, &c.service_runtime, &c.channel_id]
                .iter()
                .all(|s| valid_name(s))
            || c.generation == 0
            || c.caller_key == c.service_key
            || c.service_noise == c.caller_noise
            || ![
                &self.policy_digest,
                &self.nonce,
                &c.caller_key,
                &c.service_key,
                &c.caller_noise,
                &c.service_noise,
                &c.handshake_hash,
                &c.transcript_digest,
                &c.transport_binding,
            ]
            .iter()
            .all(|v| digest32(v))
        {
            return Err("invalid RPC authorization scope".into());
        }
        Ok(())
    }
    pub fn digest(&self) -> [u8; 32] {
        hash_bytes(&[b"actrium/rpc-request/1\0".as_slice(), &self.encode_to_vec()].concat())
    }
}
pub fn signing_input(c: &Claims) -> Result<Vec<u8>, String> {
    let fields = [&c.launch_digest, &c.deployment_digest, &c.guest_digest];
    let invalid = if c.measured {
        uuid::Uuid::parse_str(&c.instance)
            .ok()
            .is_none_or(|u| u.is_nil() || u.to_string() != c.instance)
            || c.lease_generation == 0
            || c.admission.len() != 16
            || c.admission == [0; 16]
            || fields.iter().any(|f| !digest32(f))
    } else {
        c.debug
            || !c.instance.is_empty()
            || c.lease_generation != 0
            || !c.admission.is_empty()
            || fields.iter().any(|f| !f.is_empty())
    };
    if invalid
        || !digest32(&c.request_digest)
        || !digest32(&c.authority_digest)
        || !digest32(&c.profile_digest)
        || c.issued_at_ms == 0
        || c.not_after_ms <= c.issued_at_ms
    {
        return Err("invalid RPC authorization claims".into());
    }
    Ok([b"actrium/rpc-grant/1\0".as_slice(), &c.encode_to_vec()].concat())
}

impl Grant {
    pub fn verify(
        &self,
        trust: &RealmVerifier,
        request: &Request,
        now: u64,
    ) -> Result<&Claims, String> {
        request.validate()?;
        let c = self.claims.as_ref().ok_or("missing RPC authorization")?;
        if request.policy_digest != trust.policy_bytes()?
            || c.request_digest != request.digest()
            || c.issued_at_ms > now.saturating_add(1000)
            || c.not_after_ms <= now
            || (c.measured
                && !request
                    .channel
                    .as_ref()
                    .is_some_and(|ch| ch.service_runtime == c.instance))
        {
            return Err("expired or unrelated RPC authorization".into());
        }
        let signature = ed25519_dalek::Signature::from_slice(&self.signature)
            .map_err(|_| "invalid RPC signature")?;
        trust
            .key()?
            .verify_strict(&signing_input(c)?, &signature)
            .map_err(|_| "untrusted RPC authorization")?;
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn fixture() -> (RealmVerifier, Request, Grant) {
        let key = SigningKey::from_bytes(&[42; 32]);
        let trust = RealmVerifier {
            url: "https://test.example/verifier/v1".into(),
            public_key: hex::encode(key.verifying_key().as_bytes()),
            policy_digest: hex::encode([8; 32]),
        };
        let service_runtime = uuid::Uuid::from_u128(1).to_string();
        let ch = Channel {
            caller: "1.demo@example.org".into(),
            service: "2.demo@example.org".into(),
            caller_runtime: "front-1".into(),
            service_runtime: service_runtime.clone(),
            transport: "relay".into(),
            channel_id: "31".into(),
            generation: 7,
            caller_key: vec![1; 32],
            service_key: vec![2; 32],
            caller_noise: vec![3; 32],
            service_noise: vec![4; 32],
            handshake_hash: vec![5; 32],
            transcript_digest: vec![6; 32],
            transport_binding: vec![7; 32],
        };
        let request = Request {
            requester: ch.caller.clone(),
            channel: Some(ch),
            nonce: vec![21; 32],
            route: "example.app.Get".into(),
            invocation_digest: vec![33; 32],
            policy_digest: vec![8; 32],
            profile_sequence: 9,
        };
        let claims = Claims {
            request_digest: request.digest().to_vec(),
            measured: true,
            debug: false,
            issued_at_ms: 1000,
            not_after_ms: 6000,
            instance: service_runtime,
            lease_generation: 52,
            admission: vec![15; 16],
            launch_digest: vec![12; 32],
            deployment_digest: vec![13; 32],
            guest_digest: vec![14; 32],
            profile_digest: vec![16; 32],
            authority_digest: vec![17; 32],
        };
        let signature = key
            .sign(&signing_input(&claims).unwrap())
            .to_bytes()
            .to_vec();
        (
            trust,
            request,
            Grant {
                claims: Some(claims),
                signature,
            },
        )
    }

    #[test]
    fn rpc_authorization_rejects_replay_rebinding_and_downgrade() {
        let (t, r, g) = fixture();
        assert!(g.verify(&t, &r, 1500).is_ok());
        assert!(g.verify(&t, &r, 6000).is_err());
        for change in [
            (|v: &mut Request| v.channel.as_mut().unwrap().generation += 1) as fn(&mut Request),
            |v| v.channel.as_mut().unwrap().transport = "webrtc".into(),
            |v| v.channel.as_mut().unwrap().service_runtime = uuid::Uuid::from_u128(2).to_string(),
            |v| v.channel.as_mut().unwrap().service_key[0] ^= 1,
            |v| v.channel.as_mut().unwrap().service_noise[0] ^= 1,
            |v| v.channel.as_mut().unwrap().transcript_digest[0] ^= 1,
            |v| v.channel.as_mut().unwrap().transport_binding[0] ^= 1,
            |v| v.nonce[0] ^= 1,
            |v| v.invocation_digest[0] ^= 1,
            |v| v.profile_sequence += 1,
            |v| v.requester = v.channel.as_ref().unwrap().service.clone(),
            |v| v.route.push('x'),
        ] {
            let mut changed = r.clone();
            change(&mut changed);
            assert!(g.verify(&t, &changed, 1500).is_err());
        }
        for change in [
            (|v: &mut Claims| v.measured = false) as fn(&mut Claims),
            |v| v.debug = true,
            |v| v.lease_generation += 1,
            |v| v.not_after_ms += 1,
            |v| v.authority_digest[0] ^= 1,
            |v| v.guest_digest[0] ^= 1,
            |v| v.admission[0] ^= 1,
        ] {
            let mut changed = g.clone();
            change(changed.claims.as_mut().unwrap());
            assert!(changed.verify(&t, &r, 1500).is_err());
        }
    }

    #[test]
    fn rpc_authorization_accepts_long_lived_grants_and_rejects_invalid_lifetimes() {
        let key = SigningKey::from_bytes(&[42; 32]);
        let (trust, request, base_grant) = fixture();
        let base_claims = base_grant.claims.unwrap();

        for ttl_ms in [3_600_000_u64, 86_400_000_u64] {
            let mut claims = base_claims.clone();
            claims.issued_at_ms = 10_000;
            claims.not_after_ms = claims.issued_at_ms + ttl_ms;
            let signature = key
                .sign(&signing_input(&claims).unwrap())
                .to_bytes()
                .to_vec();
            let grant = Grant {
                claims: Some(claims.clone()),
                signature,
            };
            assert!(grant.verify(&trust, &request, claims.issued_at_ms).is_ok());
            assert!(
                grant
                    .verify(&trust, &request, claims.issued_at_ms + 60_000)
                    .is_ok()
            );
            assert!(
                grant
                    .verify(&trust, &request, claims.not_after_ms - 1)
                    .is_ok()
            );
            assert!(grant.verify(&trust, &request, claims.not_after_ms).is_err());
            assert!(
                grant
                    .verify(&trust, &request, claims.issued_at_ms - 1_001)
                    .is_err()
            );
        }

        for (issued_at_ms, not_after_ms) in [(10_000, 10_000), (10_000, 9_999), (0, 60_000)] {
            let mut invalid = base_claims.clone();
            invalid.issued_at_ms = issued_at_ms;
            invalid.not_after_ms = not_after_ms;
            assert!(signing_input(&invalid).is_err());
        }
    }
}
