//! Cross-check of reported Actr evidence against the signed `.actr` package.
use super::*;
use std::collections::BTreeMap;

/// Compare what a Hyper reports with the signed package the Verifier holds.
///
/// - `Ok(true)`: the artifact is a configured, signed package and every
///   reported package fact agrees with it.
/// - `Ok(false)`: the facts cannot be checked (no configured package for the
///   digest, or no deployed Host catalog to expand the declaration). The
///   conclusion is then never better than `UNKNOWN`.
/// - `Err(Invalid)`: the evidence contradicts the signed package, for example by
///   omitting a declared permission or inventing a component.
pub(super) fn check(
    server: &Verifier,
    context: &Context,
    caller: &Caller,
    evidence: &SubmitActrStateEvidenceRequest,
) -> Result<bool> {
    let (Some(workload), Some(capabilities), Some(host)) =
        (&evidence.workload, &evidence.capabilities, &evidence.host)
    else {
        return Err(Error::Invalid);
    };
    if !matches!(workload.profile.as_str(), WASM_PROFILE | KEEL_PROFILE) {
        return Ok(false);
    }
    let Some((manifest, components)) = server
        .packages
        .as_ref()
        .and_then(|packages| packages.verified_package(&hex::encode(&workload.artifact_digest)))
    else {
        return Ok(false);
    };
    if manifest.actr_type() != caller.claims.actr_type.to_string_repr()
        || manifest.workload.profile != workload.profile
        || workload.version.as_deref() != Some(manifest.actr.version.as_str())
        || workload.host_api.as_deref() != Some(manifest.host.api.as_str())
    {
        return Err(Error::Invalid);
    }
    // Components come from the signed capability list of a Keel Guest. A WASM
    // package has none.
    let reported: Vec<&str> = capabilities.components.iter().map(String::as_str).collect();
    let mut verified = match (workload.profile.as_str(), components) {
        (KEEL_PROFILE, Some(components)) => components.iter().map(String::as_str).collect(),
        (KEEL_PROFILE, None) => return Ok(false),
        _ => Vec::new(),
    };
    verified.sort_unstable();
    let mut reported_sorted = reported;
    reported_sorted.sort_unstable();
    if verified != reported_sorted {
        return Err(Error::Invalid);
    }
    let (Some(build), Some(catalog)) = (&host.host_build_digest, &capabilities.catalog_digest)
    else {
        return Ok(false);
    };
    let Some(catalog) = context.policy.catalog(&workload.profile, build, catalog) else {
        return Ok(false);
    };
    let expected: BTreeMap<String, bool> = expand_capabilities(
        catalog,
        manifest
            .host
            .required_capabilities
            .iter()
            .map(String::as_str),
        manifest
            .host
            .optional_capabilities
            .iter()
            .map(String::as_str),
    )
    .into_iter()
    .map(|capability| (capability.capability_id, capability.optional_request))
    .collect();
    let reported: BTreeMap<String, bool> = capabilities
        .requested_capabilities
        .iter()
        .map(|capability| {
            (
                capability.capability_id.clone(),
                capability.optional_request,
            )
        })
        .collect();
    if expected != reported {
        return Err(Error::Invalid);
    }
    Ok(true)
}
