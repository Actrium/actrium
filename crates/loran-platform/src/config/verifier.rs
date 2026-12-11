//! Files supplying the enabled Realm Verifier policies.
use actr_protocol::verifier::{LoadedPolicy, PrecheckPolicy, parse_host_manifest};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifierConfig {
    #[serde(default)]
    pub realms: BTreeMap<String, VerifierRealmConfig>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifierRealmConfig {
    pub rules_file: PathBuf,
    pub host_manifest_files: Vec<PathBuf>,
}

/// The same loaded policy data is used for Profile publication and requests.
/// Invalid Realm files are isolated from the other deployments.
#[derive(Debug)]
pub struct VerifierPolicies {
    pub url: String,
    pub realms: BTreeMap<String, Option<Arc<LoadedPolicy>>>,
}

impl VerifierConfig {
    pub fn load(&self, configuration_dir: &Path, url: String) -> VerifierPolicies {
        let realms = self
            .realms
            .iter()
            .map(|(realm, files)| {
                let policy = match files.load(configuration_dir) {
                    Ok(policy) => Some(Arc::new(policy)),
                    Err(error) => {
                        crate::recording::warn!(
                            "Verifier policy for {realm} could not be loaded: {error}"
                        );
                        None
                    }
                };
                (realm.clone(), policy)
            })
            .collect();
        VerifierPolicies { url, realms }
    }
}

impl VerifierRealmConfig {
    fn load(&self, root: &Path) -> anyhow::Result<LoadedPolicy> {
        use anyhow::Context as _;
        let read = |relative: &Path| {
            let path = root.join(relative);
            std::fs::read(&path).with_context(|| format!("read {}", path.display()))
        };
        let policy = PrecheckPolicy::parse(&read(&self.rules_file)?).map_err(anyhow::Error::msg)?;
        let manifests = self
            .host_manifest_files
            .iter()
            .map(|path| parse_host_manifest(&read(path)?).map_err(anyhow::Error::msg))
            .collect::<anyhow::Result<Vec<_>>>()?;
        LoadedPolicy::new(&policy, manifests).map_err(anyhow::Error::msg)
    }
}
