//! Service configuration collection

use super::asp::AspServiceConfig;
use super::issuer::IssuerServiceConfig;
use super::packages::PackagesConfig;
use super::signaling::SignalingConfig;
use serde::{Deserialize, Serialize};

/// Collection of all service configurations
#[derive(Debug, Serialize, Deserialize, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct ServicesConfig {
    /// ASP with its own HTTPS listener for Agent client certificates.
    #[serde(default)]
    pub asp: Option<AspServiceConfig>,

    /// Optional HTTPS Verifier with policies indexed by Realm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verifier: Option<super::verifier::VerifierConfig>,

    /// Optional content-addressed `.actr` artifact hosting.
    #[serde(default)]
    pub packages: Option<PackagesConfig>,

    /// Signer service configuration
    #[serde(default)]
    pub signer: Option<signer::SignerServiceConfig>,

    /// Issuer (Actr Identity Service) configuration
    #[serde(default)]
    pub issuer: Option<IssuerServiceConfig>,

    /// Signaling service configuration
    #[serde(default)]
    pub signaling: Option<SignalingConfig>,
    // Note: STUN/TURN do not depend on Signer, keeping their original configuration approach
}
