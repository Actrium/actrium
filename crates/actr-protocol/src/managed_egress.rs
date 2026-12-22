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

/// The signed stream is bound to instance values. The grant carries no secret.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamBinding {
    UrlOnly,
    UrlAndBearer,
}

impl StreamBinding {
    pub fn for_terminal(bearer: bool) -> Self {
        if bearer {
            Self::UrlAndBearer
        } else {
            Self::UrlOnly
        }
    }
}

/// Operator-approved streaming HTTPS endpoint for a scoped Service.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedHttpsStream {
    pub url: String,
    pub method: String,
    pub data_classes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token_env: Option<String>,
    /// Absent for legacy fixed endpoints, including environment-backed Bearer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_binding: Option<StreamBinding>,
}

/// Host grants supplied by the deployment operator for one Service instance.
/// The broker also checks the signed package's routes and locked dependencies.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedActrEgress {
    pub realm: String,
    pub source_sha256: String,
    pub dependencies: BTreeMap<String, ManagedActrBinding>,
    /// Operator-approved public HTTPS GET terminals, keyed by signed alias.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub public_https: BTreeMap<String, String>,
    /// Streaming terminals keyed by their signed package alias.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub streaming_https: BTreeMap<String, ManagedHttpsStream>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub http_terminals: BTreeMap<String, ManagedHttpTerminal>,
}

/// An exact, operator-approved HTTP or HTTPS terminal for this instance.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedHttpTerminal {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_policy_sha256: Option<String>,
    pub url: String,
    pub method: String,
    pub data_classes: Vec<String>,
    #[serde(default)]
    pub bearer: bool,
}

/// Resource pool, package digest and alias in that order.
pub type ManagedHttpGrants =
    BTreeMap<uuid::Uuid, BTreeMap<String, BTreeMap<String, ManagedHttpTerminal>>>;
