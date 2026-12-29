use super::{
    AssuranceResult, Finding, SubmitActrStateEvidenceRequest, decode_digest, hash_json, nonempty,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const WASM_PROFILE: &str = "actr.component/1";
pub const OCI_PROFILE: &str = "actr.container/1";
pub const KEEL_PROFILE: &str = "keel.guest/1";
pub const NATIVE_PROFILE: &str = "actr.native/1";
pub const LINKED_PROFILE: &str = "actr.linked/1";

/// Workloads with signed package permissions understood by the Verifier.
pub fn supports_precheck(profile: &str) -> bool {
    matches!(profile, WASM_PROFILE | OCI_PROFILE | KEEL_PROFILE)
}

/// Legacy WASM RPC / Tell / Discover host bridge available when scoped egress
/// is inactive.
pub const WASM_LEGACY_RPC_CAPABILITY: &str = "host:wasm.legacy-rpc";
/// Guest-authored tracing log import available when scoped egress is inactive.
pub const WASM_GUEST_LOG_CAPABILITY: &str = "host:wasm.guest-log";
/// OCI Guest stdout and stderr captured by the Host supervisor.
pub const OCI_GUEST_LOG_CAPABILITY: &str = "host:oci.guest-log";
/// DataStream (`SendDataChunk` / `RegisterStream`) host path forwarded in both
/// scoped and unscoped WASM modes until `#486` gates it behind a scoped grant.
pub const WASM_DATA_STREAM_CAPABILITY: &str = "host:wasm.data-stream";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostCapabilityCatalog {
    pub capabilities: BTreeMap<String, bool>,
    pub aliases: BTreeMap<String, Vec<String>>,
    pub components: Vec<String>,
}

impl HostCapabilityCatalog {
    pub fn validate(&self) -> Result<(), String> {
        let ordered = |values: &[String]| {
            values.iter().all(|value| nonempty(value))
                && values.windows(2).all(|pair| pair[0] < pair[1])
        };
        if !self.capabilities.keys().all(|name| nonempty(name))
            || !ordered(&self.components)
            || self.aliases.iter().any(|(alias, names)| {
                !nonempty(alias)
                    || self.capabilities.contains_key(alias)
                    || names.is_empty()
                    || !ordered(names)
                    || names
                        .iter()
                        .any(|name| !self.capabilities.contains_key(name))
            })
        {
            return Err("invalid Host capability catalog".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostManifest {
    pub workload_profile: String,
    pub catalog: HostCapabilityCatalog,
}

impl HostManifest {
    pub fn validate(&self) -> Result<(), String> {
        self.catalog.validate()?;
        if !supports_precheck(&self.workload_profile)
            || (self.workload_profile != KEEL_PROFILE && !self.catalog.components.is_empty())
        {
            return Err("invalid Host capability manifest".into());
        }
        Ok(())
    }

    pub fn catalog_digest(&self) -> [u8; 32] {
        hash_json(
            "actrium/host-catalog/1",
            json!([self.workload_profile, self.catalog]),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CapabilityClass {
    NoEgress,
    PossibleEgress,
    UnimplementedHostCapability,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostPolicy {
    pub workload_profile: String,
    pub catalog_digest: String,
    pub capability_classes: BTreeMap<String, CapabilityClass>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrecheckPolicy {
    pub assurance_ttl_ms: String,
    pub host_catalogs: Vec<HostPolicy>,
}

impl PrecheckPolicy {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let document = crate::signed_json::parse(bytes).map_err(|error| error.to_string())?;
        let mut policy: Self =
            serde_json::from_value(document).map_err(|error| error.to_string())?;
        policy.validate()?;
        policy
            .host_catalogs
            .sort_by(|a, b| host_key(a).cmp(&host_key(b)));
        Ok(policy)
    }

    fn validate(&self) -> Result<(), String> {
        self.ttl()?;
        let mut seen = BTreeSet::new();
        for host in &self.host_catalogs {
            if !supports_precheck(&host.workload_profile)
                || decode_digest(&host.catalog_digest).is_none()
                || !seen.insert(host_key(host))
                || !host.capability_classes.keys().all(|name| nonempty(name))
            {
                return Err("invalid or duplicate Host policy".into());
            }
        }
        Ok(())
    }

    pub fn ttl(&self) -> Result<u64, String> {
        self.assurance_ttl_ms
            .parse::<u64>()
            .ok()
            .filter(|ttl| *ttl != 0 && ttl.to_string() == self.assurance_ttl_ms)
            .ok_or_else(|| "invalid assurance_ttl_ms".into())
    }

    pub fn digest(&self) -> [u8; 32] {
        let mut hosts = self.host_catalogs.iter().collect::<Vec<_>>();
        hosts.sort_by(|a, b| host_key(a).cmp(&host_key(b)));
        hash_json(
            "actrium/actr-precheck-policy/1",
            json!({
                "assurance_ttl_ms": self.assurance_ttl_ms, "host_catalogs": hosts
            }),
        )
    }
}

fn host_key(host: &HostPolicy) -> (&str, &str) {
    (&host.workload_profile, &host.catalog_digest)
}

pub fn parse_host_manifest(bytes: &[u8]) -> Result<HostManifest, String> {
    let document = crate::signed_json::parse(bytes).map_err(|error| error.to_string())?;
    let manifest: HostManifest =
        serde_json::from_value(document).map_err(|error| error.to_string())?;
    manifest.validate()?;
    Ok(manifest)
}

pub fn parse_catalog(bytes: &[u8]) -> Result<HostCapabilityCatalog, String> {
    let document = crate::signed_json::parse(bytes).map_err(|error| error.to_string())?;
    let catalog: HostCapabilityCatalog =
        serde_json::from_value(document).map_err(|error| error.to_string())?;
    catalog.validate()?;
    Ok(catalog)
}

#[derive(Debug)]
pub struct LoadedPolicy {
    pub digest: [u8; 32],
    pub ttl_ms: u64,
    hosts: Vec<(HostManifest, HostPolicy)>,
}

impl LoadedPolicy {
    pub fn new(policy: &PrecheckPolicy, manifests: Vec<HostManifest>) -> Result<Self, String> {
        policy.validate()?;
        for manifest in &manifests {
            manifest.validate()?;
        }
        let mut hosts = Vec::new();
        for host in &policy.host_catalogs {
            let manifest = manifests
                .iter()
                .find(|manifest| {
                    manifest.workload_profile == host.workload_profile
                        && hex::encode(manifest.catalog_digest()) == host.catalog_digest
                })
                .ok_or("Host policy has no matching deployed manifest")?;
            for (name, class) in &host.capability_classes {
                let implemented = manifest
                    .catalog
                    .capabilities
                    .get(name)
                    .ok_or("policy classifies a capability absent from the Host catalog")?;
                if *implemented == (*class == CapabilityClass::UnimplementedHostCapability) {
                    return Err("policy contradicts a capability implementation status".into());
                }
            }
            if manifest
                .catalog
                .capabilities
                .iter()
                .any(|(name, implemented)| {
                    !implemented && !host.capability_classes.contains_key(name)
                })
            {
                return Err("policy omitted an unimplemented Host capability".into());
            }
            hosts.push((manifest.clone(), host.clone()));
        }
        Ok(Self {
            digest: policy.digest(),
            ttl_ms: policy.ttl()?,
            hosts,
        })
    }

    fn matching_host(
        &self,
        profile: &str,
        catalog_digest: &[u8],
    ) -> Option<&(HostManifest, HostPolicy)> {
        let catalog = hex::encode(catalog_digest);
        self.hosts
            .iter()
            .find(|(_, policy)| host_key(policy) == (profile, catalog.as_str()))
    }

    pub fn catalog(&self, profile: &str, catalog_digest: &[u8]) -> Option<&HostCapabilityCatalog> {
        self.matching_host(profile, catalog_digest)
            .map(|(manifest, _)| &manifest.catalog)
    }

    // With no exact catalog, keep known egress checks. A method is only
    // known to be unimplemented if no applicable Host implements it.
    fn class_without_catalog(&self, profile: &str, name: &str) -> Option<CapabilityClass> {
        use CapabilityClass::*;
        let mut class = None;
        for (_, policy) in &self.hosts {
            if supports_precheck(profile) && policy.workload_profile != profile {
                continue;
            }
            match policy.capability_classes.get(name) {
                Some(PossibleEgress) => return Some(PossibleEgress),
                Some(NoEgress) => class = Some(NoEgress),
                Some(UnimplementedHostCapability) if class.is_none() => {
                    class = Some(UnimplementedHostCapability)
                }
                _ => {}
            }
        }
        class
    }

    /// Evaluate a validated snapshot. Unclassified facts limit the result
    /// to precheck and never suppress an explicit risk in another permission.
    pub fn evaluate(
        &self,
        evidence: &SubmitActrStateEvidenceRequest,
        package_verified: bool,
        host_verified: bool,
    ) -> (AssuranceResult, Vec<Finding>) {
        use AssuranceResult::{Controlled, PrecheckControlled, Uncontrolled, Unknown};
        let (Some(workload), Some(capabilities), Some(_)) =
            (&evidence.workload, &evidence.capabilities, &evidence.host)
        else {
            // Submission rejects malformed evidence before signing.
            return (Unknown, vec![finding("EVIDENCE_INVALID", Unknown, None)]);
        };
        let profile = workload.profile.as_str();
        if matches!(profile, NATIVE_PROFILE | LINKED_PROFILE) {
            return (
                Uncontrolled,
                vec![finding("NATIVE_RUNTIME", Uncontrolled, None)],
            );
        }
        let host = capabilities
            .catalog_digest
            .as_deref()
            .and_then(|digest| self.matching_host(profile, digest));
        let mut findings = Vec::new();
        if host.is_none() {
            let code = if supports_precheck(profile) {
                "UNKNOWN_HOST_CAPABILITY_CATALOG"
            } else {
                "UNKNOWN_PROFILE"
            };
            findings.push(finding(code, PrecheckControlled, None));
        }
        for capability in &capabilities.requested_capabilities {
            let name = &capability.capability_id;
            let class = match host {
                Some((_, policy)) => policy.capability_classes.get(name).copied(),
                None => self.class_without_catalog(profile, name),
            };
            let (code, outcome) = match class {
                Some(CapabilityClass::NoEgress) => continue,
                Some(CapabilityClass::PossibleEgress) => ("POSSIBLE_EGRESS", Uncontrolled),
                Some(CapabilityClass::UnimplementedHostCapability) => {
                    ("UNIMPLEMENTED_HOST_CAPABILITY", Uncontrolled)
                }
                None => ("UNCLASSIFIED_CAPABILITY", PrecheckControlled),
            };
            findings.push(finding(code, outcome, Some(name.clone())));
        }
        if profile == KEEL_PROFILE
            && let Some((manifest, _)) = host
            && capabilities
                .components
                .iter()
                .any(|name| manifest.catalog.components.binary_search(name).is_err())
        {
            findings.push(finding("UNKNOWN_HOST_COMPONENT", PrecheckControlled, None));
        }
        if !package_verified {
            findings.push(finding(
                "UNVERIFIED_PACKAGE_ARTIFACT",
                PrecheckControlled,
                None,
            ));
        }
        if findings
            .iter()
            .any(|item| item.result == Uncontrolled as i32)
        {
            return (Uncontrolled, findings);
        }
        if findings.is_empty() {
            if host_verified {
                return (Controlled, findings);
            }
            findings.push(finding(
                "UNVERIFIED_HOST_EVIDENCE",
                PrecheckControlled,
                None,
            ));
        }
        (PrecheckControlled, findings)
    }
}

fn finding(code: &str, result: AssuranceResult, capability_id: Option<String>) -> Finding {
    Finding {
        code: code.into(),
        result: result as i32,
        capability_id,
    }
}

/// Components declared by a Keel Guest's signed capability list, sorted and
/// deduplicated. Hyper and the Verifier share this parser so both read the same
/// signed bytes the same way.
pub fn parse_keel_components(raw: &[u8]) -> Option<Vec<String>> {
    #[derive(Deserialize)]
    struct Components {
        components: Vec<String>,
    }
    let value = crate::signed_json::parse(raw).ok()?;
    let mut components = serde_json::from_value::<Components>(value).ok()?.components;
    components.sort();
    components.dedup();
    Some(components)
}

/// Project the published catalog into the signed facts. Required declarations win
/// when a shorthand and an optional method expand to the same permission.
pub fn expand_capabilities<'a>(
    catalog: &HostCapabilityCatalog,
    required: impl Iterator<Item = &'a str>,
    optional: impl Iterator<Item = &'a str>,
) -> Vec<super::RequestedCapability> {
    let mut expanded = BTreeMap::<String, bool>::new();
    for (name, optional) in required
        .map(|name| (name, false))
        .chain(optional.map(|name| (name, true)))
    {
        let names = catalog.aliases.get(name).map(Vec::as_slice);
        for name in names.unwrap_or(&[name.to_owned()]) {
            expanded
                .entry(name.clone())
                .and_modify(|seen| *seen &= optional)
                .or_insert(optional);
        }
    }
    expanded
        .into_iter()
        .map(
            |(capability_id, optional_request)| super::RequestedCapability {
                capability_id,
                optional_request,
            },
        )
        .collect()
}

// Keep this type assertion near the input conversions. JSON object representation
// uses Serde exactly as published, with no floating point fields.
const _: fn(HostManifest) -> serde_json::Result<Value> = serde_json::to_value;
