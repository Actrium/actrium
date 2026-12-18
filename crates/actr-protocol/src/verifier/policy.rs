use super::{
    AssuranceResult, Finding, SubmitActrStateEvidenceRequest, decode_digest, hash_json, nonempty,
    weaker_result,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, untagged)]
pub enum HostArtifact {
    File { sha256: String },
    Symlink { symlink_target: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostManifest {
    pub workload_profile: String,
    pub artifacts: BTreeMap<String, HostArtifact>,
    pub catalog: HostCapabilityCatalog,
}

impl HostManifest {
    pub fn validate(&self) -> Result<(), String> {
        self.catalog.validate()?;
        if !supports_precheck(&self.workload_profile)
            || self.artifacts.is_empty()
            || (matches!(self.workload_profile.as_str(), WASM_PROFILE | OCI_PROFILE)
                && (self.artifacts.len() != 1
                    || !matches!(self.artifacts.get("actr"), Some(HostArtifact::File { .. }))
                    || !self.catalog.components.is_empty()))
        {
            return Err("invalid Host artifact layout".into());
        }
        for (path, value) in &self.artifacts {
            if path.contains('\\')
                || path
                    .split('/')
                    .any(|part| part.is_empty() || matches!(part, "." | ".."))
                || path.chars().any(char::is_control)
            {
                return Err("invalid Host artifact path".into());
            }
            match value {
                HostArtifact::File { sha256 } if decode_digest(sha256).is_some() => {}
                HostArtifact::Symlink { symlink_target }
                    if !symlink_target.is_empty() && !symlink_target.contains('\0') => {}
                _ => return Err("invalid Host artifact record".into()),
            }
        }
        Ok(())
    }

    pub fn build_digest(&self) -> [u8; 32] {
        hash_json(
            "actrium/host-build/1",
            json!([self.workload_profile, self.artifacts]),
        )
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
    /// A pinned SHA-256, or "*" to allow any build for this profile and catalog.
    pub host_build_digest: String,
    pub catalog_digest: String,
    pub capability_classes: BTreeMap<String, CapabilityClass>,
}

impl HostPolicy {
    fn any_build(&self) -> bool {
        self.host_build_digest == "*"
    }

    fn matches(&self, profile: &str, build: &str, catalog: &str) -> bool {
        self.workload_profile == profile
            && self.catalog_digest == catalog
            && (self.any_build() || self.host_build_digest == build)
    }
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
        let mut selectors = BTreeMap::new();
        for host in &self.host_catalogs {
            if !supports_precheck(&host.workload_profile)
                || (!host.any_build() && decode_digest(&host.host_build_digest).is_none())
                || decode_digest(&host.catalog_digest).is_none()
                || !seen.insert(host_key(host))
                || !host.capability_classes.keys().all(|name| nonempty(name))
            {
                return Err("invalid or duplicate Host policy".into());
            }
            let catalog = (&host.workload_profile, &host.catalog_digest);
            if selectors
                .insert(catalog, host.any_build())
                .is_some_and(|wildcard| wildcard != host.any_build())
            {
                return Err(
                    "cannot mix wildcard and pinned builds for the same Host profile and catalog"
                        .into(),
                );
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

fn host_key(host: &HostPolicy) -> (&str, &str, &str) {
    (
        &host.workload_profile,
        &host.host_build_digest,
        &host.catalog_digest,
    )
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
                    host.matches(
                        &manifest.workload_profile,
                        &hex::encode(manifest.build_digest()),
                        &hex::encode(manifest.catalog_digest()),
                    )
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
        build_digest: &[u8],
        catalog_digest: &[u8],
    ) -> Option<&(HostManifest, HostPolicy)> {
        if build_digest.len() != 32 {
            return None;
        }
        let (build, catalog) = (hex::encode(build_digest), hex::encode(catalog_digest));
        self.hosts
            .iter()
            .find(|(_, policy)| policy.matches(profile, &build, &catalog))
    }

    /// The Host capability catalog matching a reported Host build, if deployed.
    pub fn catalog(
        &self,
        profile: &str,
        build_digest: &[u8],
        catalog_digest: &[u8],
    ) -> Option<&HostCapabilityCatalog> {
        self.matching_host(profile, build_digest, catalog_digest)
            .map(|(manifest, _)| &manifest.catalog)
    }

    /// Evaluate claims from a single validated snapshot.
    ///
    /// `package_verified` means the reported artifact is a signed package the
    /// Verifier holds and the evidence agrees with it. `host_verified` means the
    /// running Host was independently verified. Without both, a clean result is
    /// never `CONTROLLED`: an unverified package is at most `UNKNOWN`, and an
    /// unverified Host is at most `PRECHECK_CONTROLLED`.
    pub fn evaluate(
        &self,
        evidence: &SubmitActrStateEvidenceRequest,
        package_verified: bool,
        host_verified: bool,
    ) -> (AssuranceResult, Vec<Finding>) {
        use AssuranceResult::{Controlled, PrecheckControlled, Uncontrolled, Unknown};
        let unknown = |code| (Unknown, vec![finding(code, Unknown, None)]);
        let (Some(workload), Some(capabilities), Some(host)) =
            (&evidence.workload, &evidence.capabilities, &evidence.host)
        else {
            return unknown("EVIDENCE_INVALID");
        };
        match workload.profile.as_str() {
            NATIVE_PROFILE | LINKED_PROFILE => return unknown("NATIVE_RUNTIME"),
            profile if supports_precheck(profile) => {}
            _ => return unknown("UNKNOWN_PROFILE"),
        }
        let (Some(build), Some(catalog)) = (&host.host_build_digest, &capabilities.catalog_digest)
        else {
            return unknown("UNKNOWN_HOST_CAPABILITY_CATALOG");
        };
        let Some((manifest, policy)) = self.matching_host(&workload.profile, build, catalog) else {
            return unknown("UNKNOWN_HOST_CAPABILITY_CATALOG");
        };
        let mut result = Controlled;
        let mut findings = Vec::new();
        for capability in &capabilities.requested_capabilities {
            let name = &capability.capability_id;
            let (code, outcome) = match policy.capability_classes.get(name) {
                Some(CapabilityClass::NoEgress) => continue,
                Some(CapabilityClass::PossibleEgress) => ("POSSIBLE_EGRESS", Uncontrolled),
                Some(CapabilityClass::UnimplementedHostCapability) => {
                    ("UNIMPLEMENTED_HOST_CAPABILITY", Uncontrolled)
                }
                None => ("UNCLASSIFIED_CAPABILITY", Unknown),
            };
            result = weaker_result(result, outcome);
            findings.push(finding(code, outcome, Some(name.clone())));
        }
        if workload.profile == KEEL_PROFILE
            && capabilities
                .components
                .iter()
                .any(|name| manifest.catalog.components.binary_search(name).is_err())
        {
            result = weaker_result(result, Unknown);
            findings.push(finding("UNKNOWN_HOST_COMPONENT", Unknown, None));
        }
        if !package_verified {
            result = weaker_result(result, Unknown);
            findings.push(finding("UNVERIFIED_PACKAGE_ARTIFACT", Unknown, None));
        }
        if result == Controlled && (!host_verified || policy.any_build()) {
            result = PrecheckControlled;
            findings.push(finding(
                "UNVERIFIED_HOST_EVIDENCE",
                PrecheckControlled,
                None,
            ));
        }
        (result, findings)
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
