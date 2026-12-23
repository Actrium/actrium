//! A read-only projection of the grants actually delivered to managed Services.
//! Do not recompute grants from current placement: a replacement may have a new
//! ActrId while its caller is still running with the previous deployment.
use super::*;
use actr_protocol::app_profile::AppPackageSelection;
use std::collections::BTreeSet;

/// Exact package reference -> current ActrId. No addresses, credentials or
/// egress configuration cross the ASP boundary.
pub fn bindings(
    database: &Path,
    realm: &str,
    primary: &str,
    sequence: u64,
    selection: &AppPackageSelection,
) -> Result<BTreeMap<String, String>> {
    Store::open_read_only(database)?.tx(|conn| {
        let mut query = conn.prepare(
            "SELECT document FROM services WHERE json_extract(document,'$.realm')=?1
         AND json_extract(document,'$.state')='running'",
        )?;
        let mut services = BTreeMap::new();
        for row in query.query_map([realm], |row| row.get::<_, String>(0))? {
            let service: Service = serde_json::from_str(&row?)?;
            services.insert(service.id, service);
        }
        Ok(resolve(&services, realm, primary, sequence, selection, now()).unwrap_or_default())
    })
}

fn resolve(
    services: &BTreeMap<Uuid, Service>,
    realm: &str,
    primary: &str,
    sequence: u64,
    selection: &AppPackageSelection,
    at: u64,
) -> Option<BTreeMap<String, String>> {
    let (root, front) = selection.selected().ok()?;
    if !front
        .dependencies
        .values()
        .any(|r| r == &selection.primary_package)
    {
        return None;
    }
    // The desktop connects only to an unambiguous primary. Independently
    // enforce uniqueness here; a Front-supplied ID alone is not authority.
    let mut roots = services
        .values()
        .filter(|s| s.package.service.actor_type == root.r#type);
    let service = roots.next()?;
    if roots.next().is_some() || service.actr_id.as_deref() != Some(primary) {
        return None;
    }
    let mut pending = vec![(&selection.primary_package, service)];
    let mut visited = BTreeSet::new();
    let mut result = BTreeMap::new();
    while let Some((reference, current)) = pending.pop() {
        if !visited.insert((reference, current.id)) {
            continue;
        }
        let package = selection.packages.get(reference)?;
        let Some(deployment) = &current.deployment else {
            continue;
        };
        let Some(app) = &current.application else {
            continue;
        };
        let Some(id) = &current.actr_id else { continue };
        if current.realm.as_deref() != Some(realm)
            || current.inline_operation != service.inline_operation
            || current
                .observed
                .as_ref()
                .is_none_or(|o| o.sample.service_id != current.id)
            || current.workload_health(at).0 != WorkloadHealth::Ready
            || deployment.realm != realm
            || deployment.profile_sequence != sequence
            || deployment
                .package_ref
                .as_ref()
                .is_some_and(|r| r != reference)
            || deployment.package.service.actor_type != package.r#type
            || deployment.package.service.sha256 != package.fixed_digest()?
            || current.package.service.actor_type != package.r#type
            || current.package.service.sha256 != package.fixed_digest()?
            || actr_protocol::verifier::canonical_actr_id(id).ok()?.realm != realm
        {
            continue;
        }
        if reference != &selection.primary_package
            && result
                .insert(reference.clone(), id.clone())
                .is_some_and(|old| old != *id)
        {
            return None;
        }
        for (alias, target) in &package.dependencies {
            if target == &selection.front_package || target == &selection.primary_package {
                continue;
            }
            let Some(child) = app
                .dependencies
                .get(alias)
                .and_then(|key| services.get(key))
            else {
                continue;
            };
            let Some(binding) = deployment.dependencies.get(alias) else {
                continue;
            };
            let selected = selection.packages.get(target)?;
            if child.actr_id.as_ref() == Some(&binding.target)
                && binding.actr_type == selected.r#type
                && binding.package_sha256 == selected.fixed_digest()?
            {
                pending.push((target, child));
            }
        }
    }
    Some(result)
}
