//! Actr package hosting service configuration.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Serialize, Deserialize, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PackagesConfig {
    /// Absolute paths of local `.actr` files, each served by its SHA-256 digest.
    #[serde(default)]
    pub artifacts: Vec<String>,
    /// Publisher domain to dedicated package-signing key ID in the configured Signer.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub release_signers: BTreeMap<String, u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_retired_target_mappings() {
        let config: PackagesConfig =
            toml::from_str(r#"artifacts = ["/srv/actr/echo.actr"]"#).unwrap();
        assert_eq!(config.artifacts, ["/srv/actr/echo.actr"]);

        let retired = r#"
            [[targets]]
            target = "apps/echo"
            artifact = "/srv/actr/echo.actr"
        "#;
        assert!(toml::from_str::<PackagesConfig>(retired).is_err());
    }
}
