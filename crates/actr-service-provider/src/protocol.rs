use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    Kubernetes,
    Vm,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Capacity {
    pub backend: Backend,
    pub architecture: String,
    pub cpu_millis: u64,
    pub memory_bytes: u64,
    pub storage_bytes: u64,
    pub profiles: Vec<String>,
    pub storage_class: Option<String>,
    /// Observed node allocatable resources, before applying the ASP budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kubernetes: Option<KubernetesCapacity>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct KubernetesCapacity {
    pub architectures: BTreeMap<String, ArchitectureCapacity>,
    pub eligible: NodeResources,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ArchitectureCapacity {
    pub nodes: usize,
    pub ready: NodeResources,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct NodeResources {
    pub nodes: usize,
    pub cpu_millis: u64,
    pub memory_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Artifact {
    pub sha256: String,
    pub actor_type: String,
    pub public_key: String,
    pub key_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Package {
    pub name: String,
    pub profile: String,
    pub service: Artifact,
    pub front: Option<Artifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_id: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PublishedRelease {
    pub artifact: Artifact,
    pub profile: String,
    pub size: u64,
}

#[derive(Deserialize, Serialize)]
pub struct PreparePublished {
    pub request_id: Uuid,
    pub name: String,
    pub service_digest: String,
}

#[derive(Deserialize, Serialize)]
pub struct CreatePublishedApplication {
    pub request_id: Uuid,
    pub name: String,
    pub template_id: String,
    pub service_id: Uuid,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependency_services: BTreeMap<String, Uuid>,
    pub pool_id: Uuid,
    pub open: bool,
}

#[derive(Deserialize, Serialize)]
pub struct DispatchApplication {
    pub operation_id: Uuid,
    pub service_id: Uuid,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependency_services: BTreeMap<String, Uuid>,
    pub pool_id: Uuid,
    pub realm_profile: String,
}

#[derive(Deserialize, Serialize)]
pub struct PreparedService {
    pub id: Uuid,
    pub name: String,
    pub profile: String,
    pub service_type: String,
    pub service_digest: String,
}

#[derive(Deserialize, Serialize)]
pub struct StartPublished {
    pub request_id: Uuid,
    pub name: String,
    pub pool_id: Uuid,
    pub service_digest: String,
    pub front_digest: String,
    pub open: bool,
}

#[derive(Deserialize, Serialize)]
pub struct DeploymentReceipt {
    pub id: Uuid,
    pub service_id: Uuid,
}

#[derive(Deserialize, Serialize)]
pub struct ManagedPool {
    pub id: Uuid,
    pub name: String,
    pub profiles: Vec<String>,
}

#[derive(Deserialize, Serialize)]
pub struct ManagedService {
    pub id: Uuid,
    pub name: String,
    pub state: String,
    pub realm: String,
    pub actor_id: Option<String>,
    pub pool_online: bool,
    pub service_type: String,
    pub service_digest: String,
    pub profile_sequence: Option<u64>,
    pub detail: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct ManagedInventory {
    pub provider: String,
    pub pools: Vec<ManagedPool>,
    pub services: Vec<ManagedService>,
    pub prepared_services: Vec<PreparedService>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Enroll {
    pub invitation: String,
    pub csr: String,
    pub capacity: Capacity,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Enrollment {
    pub pool_id: Uuid,
    pub certificate: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Start,
    Stop,
    Restart,
    Delete,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Deployment {
    pub package: Package,
    pub realm: String,
    pub issuer: String,
    pub signaling: String,
    pub ice_urls: Vec<String>,
    pub service_href: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, actr_protocol::managed_egress::ManagedActrBinding>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub public_https: BTreeMap<String, String>,
    #[serde(default)]
    pub generate_peer_acl: bool,
    pub open_join: bool,
    pub profile_sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realm_profile: Option<String>,
    pub cpu_millis: u64,
    pub memory_bytes: u64,
    pub storage_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Task {
    pub operation_id: Uuid,
    pub pool_id: Uuid,
    pub service_id: Uuid,
    pub revision: u64,
    pub action: Action,
    pub deployment: Deployment,
    pub realm_client: Option<actr_protocol::realm_membership::RealmClientKeyFile>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Queued,
    WaitingForAgent,
    Running,
    Succeeded,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Report {
    pub operation_id: Uuid,
    pub service_id: Uuid,
    pub revision: u64,
    pub phase: Phase,
    pub actor_id: Option<String>,
    pub detail: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Poll {
    pub capacity: Capacity,
    pub reports: Vec<Report>,
    #[serde(default)]
    pub busy: bool,
}
