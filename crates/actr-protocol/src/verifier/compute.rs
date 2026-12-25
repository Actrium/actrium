//! Canonical single-GPU challenge binding. No vendor dependency or raw
//! evidence is required by the caller that checks an admission result.
use super::{canonical_actr_id, decode_digest, hash_bytes};
use crate::app_profile::jcs;
use serde_json::json;
use sha2::{Digest, Sha512};

pub mod context;
pub mod evidence;
pub mod execution;
pub mod proofs;
pub mod receipt;
pub mod transport;

pub const CONTEXT_DOMAIN: &str = "actrium/compute-context/1";
/// Versioned Guest projection. Admission never issues a model key.
pub const TICKET_DOMAIN: &str = "actrium/compute-ticket/2";
pub const POLICY_VERSION: &str = "default-v1";
pub const MAX_CHALLENGE_TTL_MS: u64 = 120_000;
/// Sentinel timestamp indicating startup-once authorization with no fixed expiry.
pub const NO_EXPIRY_MS: u64 = 0;

/// Returns `true` when `expires_at_ms` represents a finite deadline that has been reached.
#[inline]
pub const fn is_expired(expires_at_ms: u64, now_ms: u64) -> bool {
    expires_at_ms != NO_EXPIRY_MS && now_ms >= expires_at_ms
}

/// Maps `NO_EXPIRY_MS` to `u64::MAX` so deadlines can be compared or intersected directly.
#[inline]
pub const fn effective_deadline(deadline_ms: u64) -> u64 {
    if deadline_ms == NO_EXPIRY_MS {
        u64::MAX
    } else {
        deadline_ms
    }
}

/// Returns the tighter of two deadlines, treating `NO_EXPIRY_MS` as unbounded.
#[inline]
pub const fn min_deadline(a: u64, b: u64) -> u64 {
    match (a, b) {
        (NO_EXPIRY_MS, other) | (other, NO_EXPIRY_MS) => other,
        (x, y) if x <= y => x,
        (_, y) => y,
    }
}

/// Returns `true` when `lhs` is at or before `rhs`, treating `NO_EXPIRY_MS` as unbounded.
#[inline]
pub const fn deadline_le(lhs: u64, rhs: u64) -> bool {
    effective_deadline(lhs) <= effective_deadline(rhs)
}

#[derive(Clone, Debug)]
pub struct Binding {
    pub context: [u8; 32],
    pub gpu_nonce: [u8; 32],
}
impl Binding {
    pub fn parse(fields: &[String; 24]) -> Result<Self, &'static str> {
        if fields[0] != CONTEXT_DOMAIN
            || fields
                .iter()
                .any(|s| s.is_empty() || s.len() > 512 || s.chars().any(char::is_control))
        {
            return Err("invalid compute context");
        }
        if fields[1].len() != 32
            || !fields[1]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || fields[1].bytes().all(|b| b == b'0')
        {
            return Err("invalid challenge ID");
        }
        for index in [2, 5, 7, 8, 14, 15, 16, 17, 20, 21, 22] {
            if decode_digest(&fields[index]).is_none_or(|bytes| bytes == [0; 32]) {
                return Err("invalid or missing digest");
            }
        }
        for index in [9, 10] {
            let id = uuid::Uuid::parse_str(&fields[index]).map_err(|_| "invalid launch ID")?;
            if id.is_nil() || id.to_string() != fields[index] {
                return Err("noncanonical launch ID");
            }
        }
        for index in [6, 11, 12, 13, 23] {
            let number = fields[index]
                .parse::<u64>()
                .map_err(|_| "invalid integer")?;
            if number == 0 || number.to_string() != fields[index] {
                return Err("noncanonical integer");
            }
        }
        if canonical_actr_id(&fields[4])
            .map_err(|_| "invalid ActrId")?
            .realm
            != fields[3]
        {
            return Err("wrong Realm");
        }
        if fields[19] != "runtime-admission" {
            return Err("invalid purpose");
        }
        Ok(Self::from_context_digest(hash_bytes(
            jcs(&json!(fields)).as_bytes(),
        )))
    }

    /// Derive the hardware challenge for a previously authenticated v1 transcript.
    /// Callers handling wire input must validate the complete context first.
    pub fn from_context_digest(context: [u8; 32]) -> Self {
        let gpu_nonce =
            hash_bytes(jcs(&json!(["actrium/gpu-nonce/1", hex::encode(context)])).as_bytes());
        Self { context, gpu_nonce }
    }

    pub fn report_data(&self, gpu_bytes: &[u8]) -> [u8; 64] {
        let input = json!([
            "actrium/cpu-report/1",
            hex::encode(self.context),
            hex::encode(hash_bytes(gpu_bytes))
        ]);
        Sha512::digest(jcs(&input).as_bytes()).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Keep the wire layout independent of Context::fields. Expected hashes
    // were calculated separately over compact JSON arrays of ASCII strings.
    pub(super) const CONTEXT: &str =
        "b1facbb10c6f8d9add4a2e186de7152dd7c9b4f12066d027aaca297339ecd5f6";
    pub(super) const NONCE: &str =
        "416873b1f2c74b0d0ad45ef5f5b88c56a16b02b18d4bc12fe11d5596f424cbfa";
    pub(super) const REPORTS: [(&[u8], &str, &str); 2] = [
        (
            br#"{"synthetic":"gpu-v1"}"#,
            "f4b101fe4a353a846d906ffb93620e509016fbf95b7f639bf717ab8450780e5a",
            concat!(
                "cdacff6e9ae3f50928b508d3a1dc17b39ad077afda0e138deab60f8f2a84b81c",
                "fb0759efccacc772585679c198da43a2b7538b3be02ae1c9fcea4d39b268d356"
            ),
        ),
        (
            b"{\"synthetic\":\"gpu-v1\"}\n",
            "80b05022b79e64286f20cfcd3070e82645464dbb9f3f1b8b5006114632c0ef76",
            concat!(
                "b1574236569c2dd85e75e2fde55c94baef19274d50613a37a2115c68deb2ee48",
                "d63d039b72a05f23fb95d7718f6ccd7aff9e2e11738eee8c7f88dce9d5990f57"
            ),
        ),
    ];

    pub(super) fn wire_fields() -> [String; 24] {
        [
            "actrium/compute-context/1".into(),
            "01".repeat(16),
            "02".repeat(32),
            "fixture@example.test".into(),
            "1.fixture@example.test".into(),
            "ab".repeat(32),
            "12".into(),
            "07".repeat(32),
            "08".repeat(32),
            "00000000-0000-0000-0000-000000000001".into(),
            "00000000-0000-0000-0000-000000000002".into(),
            "27".into(),
            "9".into(),
            "7".into(),
            "0e".repeat(32),
            "0f".repeat(32),
            "10".repeat(32),
            "11".repeat(32),
            "client.example.test".into(),
            "runtime-admission".into(),
            "e55e6d13aa879b2a8682672f586e16c37ab85b5c11fdda7c7061b6ceef56b654".into(),
            "16".repeat(32),
            "17".repeat(32),
            "1800000000000".into(),
        ]
    }

    #[test]
    fn binding_interop_and_mutations() {
        let fields = wire_fields();
        let expected = Binding::parse(&fields).unwrap();
        let scope = json!([fields[19], "14".repeat(32), "15".repeat(32)]);
        assert_eq!(hex::encode(hash_bytes(jcs(&scope).as_bytes())), fields[20]);
        for purpose in ["model-load", "serve-session"] {
            let mut unsupported = fields.clone();
            unsupported[19] = purpose.into();
            unsupported[20] = hex::encode(hash_bytes(
                jcs(&json!([purpose, "14".repeat(32), "15".repeat(32)])).as_bytes(),
            ));
            assert!(Binding::parse(&unsupported).is_err());
        }
        let mut zero_id = fields.clone();
        zero_id[1] = "00".repeat(16);
        assert!(Binding::parse(&zero_id).is_err());
        assert_eq!(hex::encode(expected.context), CONTEXT);
        assert_eq!(hex::encode(expected.gpu_nonce), NONCE);
        for (gpu, digest, report_data) in REPORTS {
            assert_eq!(hex::encode(hash_bytes(gpu)), digest);
            assert_eq!(hex::encode(expected.report_data(gpu)), report_data);
        }
        for i in 0..24 {
            let mut bad = fields.clone();
            bad[i].push('x');
            if let Ok(actual) = Binding::parse(&bad) {
                assert_ne!(actual.gpu_nonce, expected.gpu_nonce);
                assert_ne!(actual.report_data(b"x"), expected.report_data(b"x"));
            }
        }
    }

    #[test]
    fn existing_tdx_binding_derivation_vector_is_unchanged() {
        let mut digest = [0; 32];
        hex::decode_to_slice(
            "fc995879c64327b306f456bb2407b1cd7a0c15da404d6bd8609637dba2184443",
            &mut digest,
        )
        .unwrap();
        let binding = Binding::from_context_digest(digest);
        assert_eq!(
            hex::encode(binding.gpu_nonce),
            "af5999e05a0c2cba1adc619711dae76fb00e12de154d8079c37fafac5e45457d"
        );
        assert_eq!(
            hex::encode(binding.report_data(br#"{"synthetic":"gpu-v1"}"#)),
            concat!(
                "f4220cfa039eec07876e07df508592136096355005c4ca5261415c22ce524453",
                "ef42bf88671f079ae8fc49f8c2d021027360505bb016b205876c770b9b399a99"
            )
        );
        assert_eq!(
            hex::encode(binding.report_data(b"{\"synthetic\":\"gpu-v1\"}\n")),
            concat!(
                "41b2d59dc66945ca0bcf9d2cb2732a8bb4452f5a3ca54d4fa6d7c55ec8832364",
                "59d95c13669aa6ce72d4405677b46043d453e1ec3df0c202f9015acea69dcfa9"
            )
        );
    }
}
