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
    /// Operator-approved public HTTPS GET terminals, keyed by signed alias.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub public_https: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub http_terminals: BTreeMap<String, ManagedHttpTerminal>,
}

/// An exact, operator-approved HTTP or HTTPS terminal for this instance.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedHttpTerminal {
    pub url: String,
    pub method: String,
    pub data_classes: Vec<String>,
    #[serde(default)]
    pub bearer: bool,
}

/// Resource pool, package digest and alias in that order.
pub type ManagedHttpGrants =
    BTreeMap<uuid::Uuid, BTreeMap<String, BTreeMap<String, ManagedHttpTerminal>>>;
