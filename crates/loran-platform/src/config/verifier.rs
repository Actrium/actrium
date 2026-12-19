//! Files supplying the enabled Realm Verifier policies.
use crate::realm::VerifierPolicyBinding;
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
    /// Version automatically assigned to newly created Realms.
    pub default_policy: Option<String>,
    /// Deployment-owned files for the current and previously assigned versions.
    #[serde(default)]
    pub policies: BTreeMap<String, VerifierRealmConfig>,
    #[serde(default)]
    pub realms: BTreeMap<String, VerifierRealmConfig>,
    /// Optional read-only source for verified runtime admissions.
    pub runtime_assurance: Option<RuntimeAssuranceConfig>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeAssuranceConfig {
    pub realm: String,
    pub service_id: uuid::Uuid,
    pub ledger: PathBuf,
    pub asp_store: PathBuf,
    pub hardware_profile_sha256: String,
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
    pub runtime_assurance: Option<RuntimeAssuranceConfig>,
    default_policy: Option<String>,
    versions: BTreeMap<String, Arc<LoadedPolicy>>,
}

pub enum RealmPolicyLookup<'a> {
    Unconfigured,
    Unavailable,
    Loaded(&'a Arc<LoadedPolicy>),
}

impl VerifierPolicies {
    pub fn default_policy(&self) -> Option<(&str, Option<&LoadedPolicy>)> {
        let version = self.default_policy.as_deref()?;
        Some((version, self.versions.get(version).map(Arc::as_ref)))
    }

    pub fn for_realm(
        &self,
        realm: &str,
        binding: Option<&VerifierPolicyBinding>,
    ) -> RealmPolicyLookup<'_> {
        if let Some(binding) = binding {
            // A missing or changed version cannot fall back to another policy.
            return self
                .versions
                .get(&binding.policy_version)
                .filter(|policy| policy.digest == binding.policy_digest.as_slice())
                .map_or(RealmPolicyLookup::Unavailable, RealmPolicyLookup::Loaded);
        }
        match self.realms.get(realm) {
            None => RealmPolicyLookup::Unconfigured,
            Some(None) => RealmPolicyLookup::Unavailable,
            Some(Some(policy)) => RealmPolicyLookup::Loaded(policy),
        }
    }
}

// Versioned alongside Loran so single-binary deployments need no extra files.
const BUNDLED_VERSION: &str = "bundled-v1";

fn bundled_policy() -> Result<LoadedPolicy, String> {
    let policy = PrecheckPolicy::parse(include_bytes!("../../verifier/v1/rules.json"))?;
    let manifests = [
        include_bytes!("../../verifier/v1/keel-host.json").as_slice(),
        include_bytes!("../../verifier/v1/keel-windows-host.json"),
        include_bytes!("../../verifier/v1/wasm-host.json"),
        include_bytes!("../../verifier/v1/oci-host.json"),
    ]
    .into_iter()
    .map(parse_host_manifest)
    .collect::<Result<Vec<_>, _>>()?;
    LoadedPolicy::new(&policy, manifests)
}

impl VerifierConfig {
    pub fn load(&self, configuration_dir: &Path, url: String) -> VerifierPolicies {
        let realms = self
            .realms
            .iter()
            .map(|(realm, files)| {
                let policy = match files.load(configuration_dir, false) {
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
        let mut versions: BTreeMap<_, _> = self
            .policies
            .iter()
            .filter_map(|(version, files)| {
                if version.is_empty() {
                    crate::recording::warn!("Ignoring a Verifier policy with an empty version");
                    return None;
                }
                match files.load(configuration_dir, true) {
                    Ok(policy) => Some((version.clone(), Arc::new(policy))),
                    Err(error) => {
                        crate::recording::warn!(
                            "Verifier policy version {version} could not be loaded: {error}"
                        );
                        None
                    }
                }
            })
            .collect();
        // Never fall back to the bundled policy if explicit files failed to load.
        if !self.policies.contains_key(BUNDLED_VERSION) {
            match bundled_policy() {
                Ok(policy) => {
                    versions.insert(BUNDLED_VERSION.into(), Arc::new(policy));
                }
                Err(error) => {
                    crate::recording::warn!("Bundled Verifier policy could not be loaded: {error}")
                }
            }
        }
        if let Some(version) = &self.default_policy
            && !versions.contains_key(version)
        {
            crate::recording::warn!("Default Verifier policy version {version} is unavailable");
        }
        VerifierPolicies {
            url,
            realms,
            runtime_assurance: self.runtime_assurance.clone(),
            default_policy: self.default_policy.clone(),
            versions,
        }
    }
}

impl VerifierRealmConfig {
    fn load(&self, root: &Path, require_exact_hosts: bool) -> anyhow::Result<LoadedPolicy> {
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
        // LoadedPolicy checks each rule's profile, catalog and capability
        // classes. A versioned policy also requires a manifest for each rule
        // and rejects extra manifests or an empty Host set.
        if require_exact_hosts {
            anyhow::ensure!(
                !manifests.is_empty() && manifests.len() == policy.host_catalogs.len(),
                "expected one Host manifest per Host policy and at least one Host"
            );
        }
        LoadedPolicy::new(&policy, manifests).map_err(anyhow::Error::msg)
    }
}
