//! Files supplying the enabled Realm Verifier policies.
use crate::realm::{VerifierPolicyBinding, acl::InspectionPolicy};
use actr_protocol::verifier::{CapabilityClass, LoadedPolicy, PrecheckPolicy, parse_host_manifest};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifierConfig {
    /// Opt-in inspection of live managed bindings, separate from the signed precheck policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspection: Option<InspectionPolicy>,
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
    /// The shared ASP placement and runtime-admission authority database.
    pub asp_store: PathBuf,
    pub hardware_profile_sha256: String,
    /// Port of the loopback compute authority for release-baseline grants.
    pub baseline_status_port: Option<u16>,
    /// Independently approved release and Syd policy for closed OCI networking.
    pub controlled_oci: Option<ControlledOciConfig>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlledOciConfig {
    pub operator_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub direct_test: bool,
    pub release_attestation_sha256: String,
    pub syd_policy_sha256: String,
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
    pub inspection: Option<InspectionPolicy>,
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
const BUNDLED_VERSION: &str = "bundled-v2";

fn bundled_policy(version: &str) -> Result<LoadedPolicy, String> {
    let mut policy = PrecheckPolicy::parse(include_bytes!("../../verifier/v1/rules.json"))?;
    // Preserve v1 for pinned Realms. Only the treatment of unavailable methods changes.
    if version == BUNDLED_VERSION {
        for host in &mut policy.host_catalogs {
            for class in host.capability_classes.values_mut() {
                if *class == CapabilityClass::UnimplementedHostCapability {
                    *class = CapabilityClass::UnimplementedHostCapabilityPrecheck;
                }
            }
        }
    }
    let manifests = [
        include_bytes!("../../verifier/v1/keel-host.json").as_slice(),
        include_bytes!("../../verifier/v1/keel-macos-host.json"),
        include_bytes!("../../verifier/v1/keel-macos-reference-host.json"),
        include_bytes!("../../verifier/v1/keel-windows-host.json"),
        include_bytes!("../../verifier/v1/keel-windows-reference-host.json"),
        include_bytes!("../../verifier/v1/keel-ios-host.json"),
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
        for version in ["bundled-v1", BUNDLED_VERSION] {
            if self.policies.contains_key(version) {
                continue;
            }
            match bundled_policy(version) {
                Ok(policy) => {
                    versions.insert(version.into(), Arc::new(policy));
                }
                Err(error) => {
                    crate::recording::warn!(
                        "Verifier policy {version} could not be loaded: {error}"
                    )
                }
            }
        }
        if let Some(version) = &self.default_policy
            && !versions.contains_key(version)
        {
            crate::recording::warn!("Default Verifier policy version {version} is unavailable");
        }
        VerifierPolicies {
            inspection: self.inspection.clone(),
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

#[cfg(test)]
mod tests {
    use super::{BUNDLED_VERSION, bundled_policy};
    use actr_protocol::verifier::{
        AssuranceResult, CapabilityFacts, KEEL_PROFILE, OCI_GUEST_LOG_CAPABILITY,
        RequestedCapability, SubmitActrStateEvidenceRequest, WorkloadFacts, expand_capabilities,
        parse_host_manifest,
    };

    fn check_service_capabilities(manifest: &[u8], internal: &[&str], external: &[&str]) {
        let policy = bundled_policy(BUNDLED_VERSION).unwrap();
        let host = parse_host_manifest(manifest).unwrap();
        let evaluate = |extra: Option<&str>| {
            let evidence = SubmitActrStateEvidenceRequest {
                workload: Some(WorkloadFacts {
                    profile: host.workload_profile.clone(),
                    ..Default::default()
                }),
                host: Some(Default::default()),
                capabilities: Some(CapabilityFacts {
                    catalog_digest: Some(host.catalog_digest().to_vec().into()),
                    requested_capabilities: expand_capabilities(
                        &host.catalog,
                        internal.iter().copied().chain(extra),
                        std::iter::empty(),
                    ),
                    ..Default::default()
                }),
                ..Default::default()
            };
            policy.evaluate(&evidence, true, false)
        };

        let (result, findings) = evaluate(None);
        assert_eq!(result, AssuranceResult::PrecheckControlled, "{findings:?}");
        assert!(findings.iter().all(|f| f.code != "POSSIBLE_EGRESS"));

        for &capability in external {
            let (result, findings) = evaluate(Some(capability));
            assert_eq!(result, AssuranceResult::Uncontrolled, "{capability}");
            assert_eq!(findings.len(), 1, "{findings:?}");
            let finding = &findings[0];
            assert_eq!(finding.code, "POSSIBLE_EGRESS");
            assert_eq!(finding.capability_id.as_deref(), Some(capability));
            assert_eq!(finding.result(), AssuranceResult::Uncontrolled);
        }
    }

    #[test]
    fn bundled_wasm_egress_permissions() {
        check_service_capabilities(
            include_bytes!("../../verifier/v1/wasm-host.json"),
            &[
                "actr.call",
                "actr.receive",
                "host:wasm.guest-log",
                "host:wasm.legacy-rpc",
            ],
            &["net.https", "net.http", "wasi.data.read-write"],
        );
    }

    #[test]
    fn bundled_oci_egress_permissions() {
        check_service_capabilities(
            include_bytes!("../../verifier/v1/oci-host.json"),
            &[
                "actr.call",
                "actr.receive",
                OCI_GUEST_LOG_CAPABILITY,
                "actr.stream.send",
            ],
            &["net.https", "net.http", "fs.data.read-write"],
        );
    }

    #[test]
    fn missing_keel_catalog_is_red_even_for_unexpanded_aliases() {
        let policy = bundled_policy(BUNDLED_VERSION).unwrap();
        for capability in ["host:tab", "host:clipboard", "host:service.call"] {
            let evidence = SubmitActrStateEvidenceRequest {
                workload: Some(WorkloadFacts {
                    profile: KEEL_PROFILE.into(),
                    ..Default::default()
                }),
                host: Some(Default::default()),
                capabilities: Some(CapabilityFacts {
                    requested_capabilities: vec![RequestedCapability {
                        capability_id: capability.into(),
                        optional_request: false,
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            };
            let (result, findings) = policy.evaluate(&evidence, false, false);
            assert_eq!(result, AssuranceResult::Uncontrolled, "{capability}");
            assert_eq!(findings[0].code, "UNKNOWN_HOST_CAPABILITY_CATALOG");
        }
    }

    #[test]
    fn windows_voice_is_a_compatibility_finding_only_in_v2() {
        let policies =
            super::VerifierConfig::default().load(std::path::Path::new("."), String::new());
        let legacy = &policies.versions["bundled-v1"];
        let current = &policies.versions["bundled-v2"];
        assert_ne!(legacy.digest, current.digest);
        let host = parse_host_manifest(include_bytes!(
            "../../verifier/v1/keel-windows-reference-host.json"
        ))
        .unwrap();
        let evidence = SubmitActrStateEvidenceRequest {
            workload: Some(WorkloadFacts {
                profile: KEEL_PROFILE.into(),
                ..Default::default()
            }),
            host: Some(Default::default()),
            capabilities: Some(CapabilityFacts {
                catalog_digest: Some(host.catalog_digest().to_vec().into()),
                requested_capabilities: expand_capabilities(
                    &host.catalog,
                    ["host:speech.recognize"].into_iter(),
                    ["host:tts.speak"].into_iter(),
                ),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            legacy.evaluate(&evidence, true, true).0,
            AssuranceResult::Uncontrolled
        );
        let (result, findings) = current.evaluate(&evidence, true, true);
        assert_eq!(result, AssuranceResult::PrecheckControlled);
        assert_eq!(findings.len(), 2);
        for (finding, id) in findings
            .iter()
            .zip(["host:speech.recognize", "host:tts.speak"])
        {
            assert_eq!(finding.code, "UNIMPLEMENTED_HOST_CAPABILITY");
            assert_eq!(finding.capability_id.as_deref(), Some(id));
            assert_eq!(finding.result(), AssuranceResult::PrecheckControlled);
        }
    }

    #[test]
    fn bundled_keel_front_defaults_are_no_egress() {
        let policy = bundled_policy(BUNDLED_VERSION).unwrap();
        let relaxed_defaults = [
            "host:clipboard.writeText",
            "host:local-storage.setItem",
            "host:local-storage.replaceItems",
            "host:file-export.save",
            "host:file-import.openPreview",
            "host:file-storage.save",
            "host:file-reference.write",
            "host:tab.setTitle",
            "host:fs.edit",
            "host:fs.write",
            "host:speech.recognize",
            "host:tts.speak",
        ];
        let manifests: &[&[u8]] = &[
            include_bytes!("../../verifier/v1/keel-host.json"),
            include_bytes!("../../verifier/v1/keel-ios-host.json"),
            include_bytes!("../../verifier/v1/keel-macos-host.json"),
            include_bytes!("../../verifier/v1/keel-macos-reference-host.json"),
            include_bytes!("../../verifier/v1/keel-windows-host.json"),
            include_bytes!("../../verifier/v1/keel-windows-reference-host.json"),
        ];

        for manifest in manifests {
            let host = parse_host_manifest(manifest).unwrap();
            let evaluate = |caps: &[&str]| {
                let evidence = SubmitActrStateEvidenceRequest {
                    workload: Some(WorkloadFacts {
                        profile: host.workload_profile.clone(),
                        ..Default::default()
                    }),
                    host: Some(Default::default()),
                    capabilities: Some(CapabilityFacts {
                        catalog_digest: Some(host.catalog_digest().to_vec().into()),
                        requested_capabilities: expand_capabilities(
                            &host.catalog,
                            caps.iter().copied(),
                            std::iter::empty(),
                        ),
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                policy.evaluate(&evidence, true, false)
            };

            let implemented: Vec<&str> = relaxed_defaults
                .into_iter()
                .filter(|cap| host.catalog.capabilities.get(*cap).copied() == Some(true))
                .collect();
            let (result, findings) = evaluate(&implemented);
            assert_eq!(result, AssuranceResult::PrecheckControlled, "{findings:?}");
            assert!(findings.iter().all(|f| f.code != "POSSIBLE_EGRESS"));
        }
    }
}
