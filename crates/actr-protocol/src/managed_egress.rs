//! Host-side dependency bindings for a managed Service deployment.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A deployed dependency selected by the trusted managed Service Host.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ManagedActrBinding {
    pub target: String,
    pub package_sha256: String,
    pub actr_type: String,
}

/// Host grants supplied by the deployment operator for one Service instance.
/// The broker also checks the signed package's routes and locked dependencies.
#[derive(Deserialize, Serialize)]
pub struct ManagedActrEgress {
    pub realm: String,
    pub source_sha256: String,
    pub dependencies: BTreeMap<String, ManagedActrBinding>,
}
