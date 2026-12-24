//! Cross-check of reported Actr evidence against the signed `.actr` package.
use super::*;
use actr_pack::ActrPackageManifest;
use loran_publisher_registry::{PublisherRegistryManager, manager::PackageSigningKey};
use std::collections::BTreeMap;

type PackageFacts = (ActrPackageManifest, Option<Vec<String>>);

/// Bind the full archive digest to the verified facts and the exact key used
/// to authenticate them. Catalog entries alone can come from unsigned reads.
pub(in crate::service::http) async fn record_publication(
    pool: &SqlitePool,
    digest: &str,
    size: u64,
    public_key: &str,
    manifest: &ActrPackageManifest,
    components: Option<&[String]>,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT OR REPLACE INTO verified_package_manifest
         (archive_sha256, archive_size, signing_public_key, metadata) VALUES (?, ?, ?, ?)",
    )
    .bind(digest)
    .bind(i64::try_from(size)?)
    .bind(public_key)
    .bind(serde_json::to_vec(&(manifest, components))?)
    .execute(pool)
    .await?;
    Ok(())
}

async fn published_facts(
    packages: &PackageDistributor,
    pool: &SqlitePool,
    digest: &str,
) -> Result<Option<PackageFacts>> {
    let Some(size) = packages.published_size(digest).await else {
        return Ok(None);
    };
    let registry = PublisherRegistryManager::new(pool.clone());
    let record = sqlx::query_as::<_, (i64, String, Vec<u8>)>(
        "SELECT archive_size, signing_public_key, metadata
         FROM verified_package_manifest WHERE archive_sha256 = ?",
    )
    .bind(digest)
    .fetch_optional(pool)
    .await?;
    if let Some((stored_size, key, metadata)) = record {
        if u64::try_from(stored_size).ok() != Some(size) {
            return Ok(None);
        }
        let facts: PackageFacts = serde_json::from_slice(&metadata).map_err(unavailable)?;
        let manifest = &facts.0;
        return match registry
            .package_signing_key(&manifest.actr.publisher, &manifest.signature.key_id)
            .await
        {
            Ok(PackageSigningKey::Trusted(info)) if info.public_key == key => Ok(Some(facts)),
            _ => Ok(None),
        };
    }

    // Legacy publication: only a complete check may populate a missing record.
    let mut verified_key = None;
    let key = &mut verified_key;
    let facts = packages
        .verified_published_package(digest, move |publisher, key_id| async move {
            match registry.package_signing_key(&publisher, &key_id).await {
                Ok(PackageSigningKey::Trusted(info)) => {
                    *key = Some(info.public_key.clone());
                    Some(info.public_key)
                }
                _ => None,
            }
        })
        .await;
    if let (Some((manifest, components)), Some(key)) = (&facts, verified_key) {
        record_publication(pool, digest, size, &key, manifest, components.as_deref())
            .await
            .map_err(unavailable)?;
    }
    Ok(facts)
}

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
/// - `Ok(true)`: the artifact is a verified, signed package whose digest is
///   pinned for this `ActrType` in the accepted App Profile, and every reported
///   package fact agrees with it.
/// - `Ok(false)`: the facts cannot be checked (no trusted package for the
///   digest, no matching App Profile pin for this `ActrType`, or no deployed
///   Host catalog to expand the declaration). The conclusion is then never
///   better than `UNKNOWN`.
/// - `Err(Invalid)`: the evidence contradicts the signed package, for example by
///   omitting a declared permission or inventing a component.
pub(super) async fn check(
    server: &Verifier,
    context: &Context,
    kind: &ActrType,
    evidence: &SubmitActrStateEvidenceRequest,
) -> Result<bool> {
    let (Some(workload), Some(_), Some(_)) =
        (&evidence.workload, &evidence.capabilities, &evidence.host)
    else {
        return Err(Error::Invalid);
    };
    if !supports_precheck(&workload.profile) {
        return Ok(false);
    }
    let reported_digest = hex::encode(&workload.artifact_digest);
    let caller_type = kind.to_string_repr();
    let pinned = pinned_digest(context, &caller_type) == Some(reported_digest.as_str());
    let Some(packages) = &server.packages else {
        return Ok(false);
    };
    // Only a digest selected by the accepted Profile may trigger store I/O.
    // Keep checking configured artifacts for contradictions even if unpinned.
    let published;
    let (manifest, components) = if let Some(record) = packages.verified_package(&reported_digest) {
        record
    } else if pinned {
        let Some(record) = published_facts(packages, &server.pool, &reported_digest).await? else {
            return Ok(false);
        };
        published = record;
        (&published.0, published.1.as_deref())
    } else {
        return Ok(false);
    };
    compare_manifest(context, kind, evidence, manifest, components)
}

/// Check an independently authenticated manifest against the current report.
/// The caller verifies its Publisher and operator authorization first.
pub(super) fn compare_manifest(
    context: &Context,
    kind: &ActrType,
    evidence: &SubmitActrStateEvidenceRequest,
    manifest: &ActrPackageManifest,
    components: Option<&[String]>,
) -> Result<bool> {
    let (Some(workload), Some(capabilities), Some(_)) =
        (&evidence.workload, &evidence.capabilities, &evidence.host)
    else {
        return Err(Error::Invalid);
    };
    if !supports_precheck(&workload.profile) {
        return Ok(false);
    }
    let caller_type = kind.to_string_repr();
    let pinned = pinned_digest(context, &caller_type)
        == Some(hex::encode(&workload.artifact_digest).as_str());
    if manifest.actr_type() != caller_type
        || manifest.workload.profile != workload.profile
        || workload.version.as_deref() != Some(manifest.actr.version.as_str())
        || workload.host_api.as_deref() != Some(manifest.host.api.as_str())
    {
        return Err(Error::Invalid);
    }
    // Only Keel Guests have a signed component list.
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
    let Some(catalog) = &capabilities.catalog_digest else {
        return Ok(false);
    };
    let Some(catalog) = context.policy.catalog(&workload.profile, catalog) else {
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
    Ok(pinned)
}
