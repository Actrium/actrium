//! Pool-scoped delivery of operator-signed evidence for local authorization.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

pub const MAX_DELIVERY_BYTES: usize = 144 * 1024;
const MAX_ENVELOPE_BYTES: usize = 16 * 1024;
const MAX_DEPLOYMENT_BYTES: usize = 64 * 1024;

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PoolAuthorization {
    /// A control-plane delivery cursor. The receiver still verifies each
    /// signed authorization and enforces its own replay protection.
    pub sequence: u64,
    pub storage: String,
    pub workload: Option<String>,
    pub deployment: Option<String>,
}

impl PoolAuthorization {
    /// Avoid offering a task before its operator envelope is available. The
    /// Broker still verifies the signatures and current authorization.
    pub fn matches_start(&self, task: &crate::Task) -> bool {
        use actr_protocol::verifier::{compute::execution::Deployment, hash_bytes};

        let (Some(_), Some(deployment), Some(profile)) = (
            &self.workload,
            &self.deployment,
            &task.deployment.realm_profile,
        ) else {
            return false;
        };
        let Ok(raw) = STANDARD.decode(deployment) else {
            return false;
        };
        let Ok(deployment) = serde_json::from_slice::<Deployment>(&raw) else {
            return false;
        };
        deployment.pool == task.pool_id
            && deployment.service == task.service_id
            && deployment.realm == task.deployment.realm
            && deployment.profile_sequence == task.deployment.profile_sequence
            && deployment.profile == hash_bytes(profile.as_bytes())
            && hex::encode(deployment.archive) == task.deployment.package.service.sha256
            && (1..1 << 53).contains(&deployment.generation)
    }

    pub fn valid_transport(&self) -> bool {
        self.sequence > 0
            && i64::try_from(self.sequence).is_ok()
            && valid_encoding(&self.storage, MAX_ENVELOPE_BYTES)
            && self.workload.is_some() == self.deployment.is_some()
            && self
                .workload
                .as_deref()
                .is_none_or(|data| valid_encoding(data, MAX_ENVELOPE_BYTES))
            && self
                .deployment
                .as_deref()
                .is_none_or(|data| valid_encoding(data, MAX_DEPLOYMENT_BYTES))
    }
}

fn valid_encoding(encoded: &str, max_bytes: usize) -> bool {
    !encoded.is_empty()
        && encoded.len() <= max_bytes.div_ceil(3) * 4
        && STANDARD
            .decode(encoded)
            .is_ok_and(|bytes| bytes.len() <= max_bytes && STANDARD.encode(bytes) == encoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorization_transport_requires_exact_bounded_material() {
        let mut delivery = PoolAuthorization {
            sequence: 1,
            storage: "e30=".into(),
            workload: None,
            deployment: None,
        };
        assert!(delivery.valid_transport());
        delivery.workload = Some("e30=".into());
        assert!(!delivery.valid_transport());
        delivery.deployment = Some("e30=".into());
        assert!(delivery.valid_transport());
        delivery.sequence = u64::MAX;
        assert!(!delivery.valid_transport());
        delivery.sequence = 2;
        delivery.storage = STANDARD.encode(vec![0; MAX_ENVELOPE_BYTES + 1]);
        assert!(!delivery.valid_transport());
        delivery.storage = "e30=\n".into();
        assert!(!delivery.valid_transport());
    }
}
