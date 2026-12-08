//! Cross-check of reported Actr evidence against the signed `.actr` package.
use super::*;
use std::collections::BTreeMap;

fn pinned_digest<'a>(context: &'a Context, actr_type: &str) -> Option<&'a str> {
    context
        .profile
        .selection
        .as_ref()?
        .packages
        .values()
        .filter(|package| package.r#type == actr_type)
        .find_map(|package| package.fixed_digest())
}

/// Compare what a Hyper reports with the signed package the Verifier holds.
///
/// - `Ok(true)`: the artifact is a configured, signed package (matching the
///   accepted App Profile's `fixed_digest()` when pinned) and every reported
///   package fact agrees with it.
/// - `Ok(false)`: the facts cannot be checked (no configured package for the
///   digest, the digest does not match the accepted App Profile pin for this
///   `ActrType`, or no deployed Host catalog to expand the declaration). The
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
    let reported_digest = hex::encode(&workload.artifact_digest);
    let caller_type = caller.claims.actr_type.to_string_repr();
    let Some((manifest, components)) = server
        .packages
        .as_ref()
        .and_then(|packages| packages.verified_package(&reported_digest))
    else {
        return Ok(false);
    };
    if manifest.actr_type() != caller_type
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
    let mut expected: BTreeMap<String, bool> = expand_capabilities(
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
    if workload.profile == WASM_PROFILE {
        let has_data_stream = catalog.capabilities.get(WASM_DATA_STREAM_CAPABILITY) == Some(&true);
        let has_unscoped_bridge = catalog.capabilities.get(WASM_LEGACY_RPC_CAPABILITY)
            == Some(&true)
            && catalog.capabilities.get(WASM_GUEST_LOG_CAPABILITY) == Some(&true);
        if has_data_stream {
            // Both scoped and unscoped WASM expose DataStream; omitting it is invalid.
            expected.insert(WASM_DATA_STREAM_CAPABILITY.into(), false);
        }
        let matches = if has_unscoped_bridge {
            let mut unscoped = expected.clone();
            unscoped.insert(WASM_LEGACY_RPC_CAPABILITY.into(), false);
            unscoped.insert(WASM_GUEST_LOG_CAPABILITY.into(), false);
            // A WASM package can only enter scoped egress mode when it carries a
            // signed `contracts/privacy.toml`; otherwise it must run unscoped.
            let has_privacy_contract = manifest
                .files
                .iter()
                .any(|file| file.path == actr_pack::egress::PRIVACY_CONTRACT_PATH);
            reported == unscoped || (has_privacy_contract && reported == expected)
        } else {
            reported == expected
        };
        if !matches {
            return Err(Error::Invalid);
        }
    } else if expected != reported {
        return Err(Error::Invalid);
    }
    if let Some(expected_digest) = pinned_digest(context, &caller_type)
        && reported_digest != expected_digest
    {
        return Ok(false);
    }
    Ok(true)
}
