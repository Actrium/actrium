//! Pool-scoped delivery of operator-signed evidence for local authorization.
use actr_protocol::{
    app_profile::jcs,
    verifier::{compute::execution::Deployment as ComputeDeployment, hash_bytes},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

pub const MAX_DELIVERY_BYTES: usize = 144 * 1024;
const MAX_ENVELOPE_BYTES: usize = 16 * 1024;
const MAX_DEPLOYMENT_BYTES: usize = 64 * 1024;
const MAX_JSON_INTEGER: u64 = (1 << 53) - 1;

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

/// Exact preformatted partition and identity authorized for a new Test pool.
/// The host identity must come from the independently appraised host, and
/// the Agent key from the verified certificate on the ASP’s mTLS listener.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FreshVolumeBinding {
    pub pool_id: Uuid,
    pub service_id: Uuid,
    pub agent_spki_sha256: [u8; 32],
    pub host_identity_sha256: [u8; 32],
    pub rootfs_sha256: [u8; 32],
    pub filesystem_uuid: Uuid,
    pub partition_uuid: Uuid,
    pub bytes: u64,
    pub free_bytes: u64,
}

impl FreshVolumeBinding {
    pub fn check(&self) -> Result<(), &'static str> {
        let ids = [
            self.pool_id,
            self.service_id,
            self.filesystem_uuid,
            self.partition_uuid,
        ];
        let pins = [
            self.agent_spki_sha256,
            self.host_identity_sha256,
            self.rootfs_sha256,
        ];
        if ids.iter().any(|id| id.is_nil() || id.is_max())
            || self.filesystem_uuid == self.partition_uuid
            || pins.contains(&[0; 32])
            || !(1..=MAX_JSON_INTEGER).contains(&self.bytes)
            || !(1..=self.bytes).contains(&self.free_bytes)
        {
            return Err("incomplete fresh volume binding");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FreshVolumeQuery {
    pub rootfs_sha256: [u8; 32],
    pub host_identity_sha256: [u8; 32],
    pub nonce: [u8; 32],
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FreshVolumeResponse {
    pub query: FreshVolumeQuery,
    pub binding: FreshVolumeBinding,
}

impl FreshVolumeResponse {
    pub fn matches_query(
        &self,
        query: &FreshVolumeQuery,
        pool: Uuid,
        agent_spki: [u8; 32],
    ) -> bool {
        query.nonce != [0; 32]
            && &self.query == query
            && self.binding.check().is_ok()
            && self.binding.pool_id == pool
            && self.binding.agent_spki_sha256 == agent_spki
            && self.binding.rootfs_sha256 == query.rootfs_sha256
            && self.binding.host_identity_sha256 == query.host_identity_sha256
    }
}

/// Administrator-approved placement for ASP-managed deployments. These fields
/// are a binding, not a bearer token. Consumers must consult the current ASP
/// decision through an authenticated channel or an authoritative store read.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectDeploymentApproval {
    pub volume: FreshVolumeBinding,
    pub deployment: ComputeDeployment,
    pub release: crate::local::Release,
}

/// A nonce-bound lookup made over the registered Agent's mTLS channel.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectDeploymentQuery {
    pub service_id: Uuid,
    pub operation_id: Uuid,
    pub revision: u64,
    pub nonce: [u8; 32],
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectDeploymentResponse {
    pub approval: DirectDeploymentApproval,
    pub query: DirectDeploymentQuery,
}

impl DirectDeploymentQuery {
    pub fn check(&self) -> Result<(), &'static str> {
        if self.service_id.is_nil()
            || self.operation_id.is_nil()
            || !(1..=MAX_JSON_INTEGER).contains(&self.revision)
            || self.nonce == [0; 32]
        {
            return Err("invalid direct deployment query");
        }
        Ok(())
    }
}

impl DirectDeploymentApproval {
    pub fn digest(&self) -> Result<[u8; 32], &'static str> {
        self.volume.check()?;
        self.deployment.digest()?;
        if self.volume.pool_id != self.deployment.pool
            || self.volume.service_id != self.deployment.service
            || self.release.pool_id != self.deployment.pool
            || self.release.service_id != self.deployment.service
            || self.release.package_ref != self.deployment.package_ref
            || self.release.generation != self.deployment.generation
            || self.release.digest().ok() != Some(self.deployment.release)
            || self.release.package.service.sha256 != hex::encode(self.deployment.archive)
            || self.release.manifest_sha256 != hex::encode(self.deployment.manifest)
            || self.release.model_sha256 != hex::encode(self.deployment.model)
            || self.release.hardware_profile_sha256 != hex::encode(self.deployment.hardware_profile)
            || self.release.policy != actr_protocol::verifier::compute::POLICY_VERSION
            || !self.release.public_only
            || self.release.guest_log
            || !(1..=self.volume.free_bytes).contains(&self.release.resources.storage_bytes)
        {
            return Err("deployment does not match the approved volume and resources");
        }
        Ok(hash_bytes(
            jcs(&json!(["actrium/asp-direct-deployment/1", self])).as_bytes(),
        ))
    }

    pub fn matches_task(&self, task: &crate::Task) -> bool {
        task.matches_protected_deployment(&self.deployment)
            && self.matches_assignment(&task.deployment)
    }

    pub fn matches_assignment(&self, assignment: &crate::Deployment) -> bool {
        self.digest().is_ok()
            && assignment.package.profile == "actr.container/1"
            && assignment.matches_execution(&self.deployment)
            && assignment.package == self.release.package
            && self.release.resources == crate::Resources::from_deployment(assignment)
            && assignment.pool_package_file.is_none()
            && assignment.workload_config.is_empty()
            && assignment.public_https.is_empty()
            && assignment.streaming_https.is_empty()
            && assignment.http_terminals.is_empty()
            && !assignment.open_join
            && assignment.generate_peer_acl
    }
}

impl PoolAuthorization {
    /// Avoid offering a task before its operator envelope is available. The
    /// Broker still verifies the signatures and current authorization.
    pub fn matches_start(&self, task: &crate::Task) -> bool {
        let (Some(_), Some(deployment)) = (&self.workload, &self.deployment) else {
            return false;
        };
        let Ok(raw) = STANDARD.decode(deployment) else {
            return false;
        };
        let Ok(deployment) = serde_json::from_slice::<ComputeDeployment>(&raw) else {
            return false;
        };
        task.matches_protected_deployment(&deployment)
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

impl crate::Task {
    /// Match the authenticated placement to the precise protected start task.
    /// The caller must independently authenticate the decision and check its
    /// current generation and status before starting a workload.
    pub fn matches_protected_deployment(&self, deployment: &ComputeDeployment) -> bool {
        matches!(self.action, crate::Action::Start | crate::Action::Restart)
            && !self.operation_id.is_nil()
            && (1..1 << 53).contains(&self.revision)
            && deployment.pool == self.pool_id
            && deployment.service == self.service_id
            && self.deployment.matches_execution(deployment)
    }
}

impl crate::Deployment {
    fn matches_execution(&self, deployment: &ComputeDeployment) -> bool {
        deployment.realm == self.realm
            && self.package_ref.as_deref() == Some(deployment.package_ref.as_str())
            && deployment.profile_sequence == self.profile_sequence
            && self
                .realm_profile
                .as_deref()
                .is_some_and(|profile| deployment.profile == hash_bytes(profile.as_bytes()))
            && hex::encode(deployment.archive) == self.package.service.sha256
            && (1..1 << 53).contains(&deployment.generation)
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
    use serde_json::json;
    use uuid::Uuid;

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

    #[test]
    fn protected_task_must_bind_the_exact_service_reference() -> anyhow::Result<()> {
        let pool = Uuid::from_u128(1);
        let service = Uuid::from_u128(2);
        let archive = [3; 32];
        let protected = ComputeDeployment {
            package_ref: "service-a".into(),
            realm: "test.example".into(),
            service,
            pool,
            release: [4; 32],
            profile: hash_bytes(b"profile"),
            profile_sequence: 1,
            archive,
            manifest: [5; 32],
            model: [6; 32],
            guest: [7; 32],
            reference: [8; 32],
            hardware_profile: [9; 32],
            inventory: [10; 32],
            device: [11; 32],
            launcher: [12; 32],
            verifier: [13; 32],
            generation: 1,
        };
        let mut task: crate::Task = serde_json::from_value(json!({
            "operation_id":Uuid::from_u128(3),
            "pool_id":pool,
            "service_id":service,
            "revision":1,
            "action":"start",
            "deployment":{
                "package_ref":"service-a",
                "package":{
                    "name":"service",
                    "profile":"actr.container/1",
                    "service":{
                        "sha256":hex::encode(archive),
                        "actor_type":"example.org/service@1.0.0",
                        "public_key":"",
                        "key_id":""
                    }
                },
                "realm":"test.example",
                "issuer":"",
                "signaling":"",
                "ice_urls":[],
                "service_href":"",
                "open_join":false,
                "profile_sequence":1,
                "realm_profile":"profile",
                "cpu_millis":1,
                "memory_bytes":1,
                "storage_bytes":1
            }
        }))?;
        let delivery = PoolAuthorization {
            sequence: 1,
            storage: "e30=".into(),
            workload: Some("e30=".into()),
            deployment: Some(STANDARD.encode(serde_json::to_vec(&protected)?)),
        };
        assert!(delivery.matches_start(&task));
        task.deployment.package_ref = Some("service-b".into());
        assert!(!delivery.matches_start(&task));
        task.deployment.package_ref = None;
        assert!(!delivery.matches_start(&task));
        task.deployment.package_ref = Some("service-a".into());
        task.revision = 0;
        assert!(!delivery.matches_start(&task));
        task.revision = 1;
        task.action = crate::Action::Restart;
        assert!(delivery.matches_start(&task));
        task.action = crate::Action::Stop;
        assert!(!delivery.matches_start(&task));
        Ok(())
    }

    #[test]
    fn direct_deployment_approval_rejects_open_join_and_missing_peer_acl() -> anyhow::Result<()> {
        use ed25519_dalek::SigningKey;

        let pool = Uuid::from_u128(1);
        let service = Uuid::from_u128(2);
        let archive = [7; 32];
        let publisher = SigningKey::from_bytes(&[15; 32]).verifying_key().to_bytes();
        let resources = crate::Resources::for_profile("actr.container/1");
        let package = crate::Package {
            name: "Service".into(),
            profile: "actr.container/1".into(),
            front: None,
            publisher_id: None,
            service: crate::Artifact {
                sha256: hex::encode(archive),
                actor_type: "test.example/service@1.0.0".into(),
                public_key: STANDARD.encode(publisher),
                key_id: actr_pack::compute_key_id(&publisher),
            },
        };
        let mut assignment = crate::Deployment {
            package: package.clone(),
            realm: "app-1@test.example".into(),
            issuer: "https://test.example/issuer".into(),
            signaling: "wss://test.example/signal".into(),
            ice_urls: vec![],
            pool_package_file: None,
            service_href: "https://test.example/service.actr".into(),
            package_ref: Some("backend".into()),
            dependencies: Default::default(),
            public_https: Default::default(),
            streaming_https: Default::default(),
            http_terminals: Default::default(),
            workload_config: Default::default(),
            generate_peer_acl: true,
            open_join: false,
            profile_sequence: 1,
            realm_profile: Some("approved fixture profile".into()),
            cpu_millis: resources.cpu_millis,
            memory_bytes: resources.memory_bytes,
            storage_bytes: resources.storage_bytes,
        };
        let mut deployment = ComputeDeployment {
            package_ref: "backend".into(),
            realm: assignment.realm.clone(),
            service,
            pool,
            release: [4; 32],
            profile: hash_bytes(b"approved fixture profile"),
            profile_sequence: 1,
            archive,
            manifest: [5; 32],
            model: [6; 32],
            guest: [8; 32],
            reference: [9; 32],
            hardware_profile: [10; 32],
            inventory: [11; 32],
            device: [12; 32],
            launcher: SigningKey::from_bytes(&[13; 32]).verifying_key().to_bytes(),
            verifier: SigningKey::from_bytes(&[14; 32]).verifying_key().to_bytes(),
            generation: 1,
        };
        let release = crate::local::Release {
            audience: "test.example".into(),
            pool_id: pool,
            service_id: service,
            package_ref: deployment.package_ref.clone(),
            issued_ms: 1,
            generation: deployment.generation,
            policy: actr_protocol::verifier::compute::POLICY_VERSION.into(),
            public_only: true,
            guest_log: false,
            package,
            size: 1 << 20,
            resources,
            manifest_sha256: hex::encode(deployment.manifest),
            oci_sha256: hex::encode([18; 32]),
            rpc_sha256: hex::encode([19; 32]),
            model_sha256: hex::encode(deployment.model),
            hardware_profile_sha256: hex::encode(deployment.hardware_profile),
        };
        deployment.release = release.digest()?;
        let approval = DirectDeploymentApproval {
            volume: FreshVolumeBinding {
                pool_id: pool,
                service_id: service,
                agent_spki_sha256: [3; 32],
                host_identity_sha256: [2; 32],
                rootfs_sha256: [1; 32],
                filesystem_uuid: Uuid::from_u128(3),
                partition_uuid: Uuid::from_u128(4),
                bytes: resources.storage_bytes,
                free_bytes: resources.storage_bytes,
            },
            deployment,
            release,
        };
        assert!(approval.matches_assignment(&assignment));
        assignment.open_join = true;
        assert!(!approval.matches_assignment(&assignment));
        assignment.open_join = false;
        assignment.generate_peer_acl = false;
        assert!(!approval.matches_assignment(&assignment));
        Ok(())
    }
}
