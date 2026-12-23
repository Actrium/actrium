use super::{AppProfilePackage, is_measured_rpc};
use serde::{Deserialize, Deserializer, Serialize, de};
use std::collections::{BTreeMap, BTreeSet};

/// A conditional package release based on a specific accepted Profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrontUpdate {
    pub operation_id: String,
    pub expected_sequence: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rollback: bool,
}

impl FrontUpdate {
    pub fn check(&self) -> Result<(), String> {
        if self.operation_id.len() != 32
            || !self
                .operation_id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err("operation_id must be 32 lowercase hex digits".into());
        }
        if self.expected_sequence >= super::MAX_EXACT_INTEGER {
            return Err("expected_sequence is out of range".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageSelectionChange {
    Front,
    Service,
}

/// A complete, atomic selection. Serialized directly into the Profile or management envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppPackageSelection {
    pub primary_package: String,
    pub front_package: String,
    pub packages: BTreeMap<String, AppProfilePackage>,
}

impl AppPackageSelection {
    /// Serde's flattened Option silently treats partial objects as absent. Only zero fields is absent.
    pub fn deserialize_optional<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Self>, D::Error> {
        fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
            d: D,
        ) -> Result<Option<T>, D::Error> {
            T::deserialize(d).map(Some)
        }
        fn package_map<'de, D: Deserializer<'de>>(
            d: D,
        ) -> Result<Option<BTreeMap<String, AppProfilePackage>>, D::Error> {
            let value = crate::signed_json::deserialize(d)?;
            serde_json::from_value(value)
                .map(Some)
                .map_err(de::Error::custom)
        }
        #[derive(Deserialize)]
        struct Fields {
            #[serde(default, deserialize_with = "present")]
            primary_package: Option<String>,
            #[serde(default, deserialize_with = "present")]
            front_package: Option<String>,
            #[serde(default, deserialize_with = "package_map")]
            packages: Option<BTreeMap<String, AppProfilePackage>>,
        }
        let fields = Fields::deserialize(d)?;
        match (
            fields.primary_package,
            fields.front_package,
            fields.packages,
        ) {
            (None, None, None) => Ok(None),
            (Some(primary_package), Some(front_package), Some(packages)) => {
                let selection = Self {
                    primary_package,
                    front_package,
                    packages,
                };
                selection.check().map_err(de::Error::custom)?;
                Ok(Some(selection))
            }
            _ => Err(de::Error::custom(
                "primary_package, front_package and packages must be supplied together",
            )),
        }
    }

    /// Resolve the Service and Front in that order.
    pub fn selected(&self) -> Result<(&AppProfilePackage, &AppProfilePackage), String> {
        let lookup = |name: &str| {
            self.packages
                .get(name)
                .ok_or_else(|| format!("unknown package reference {name:?}"))
        };
        let primary = lookup(&self.primary_package)?;
        let front = lookup(&self.front_package)?;
        if primary.r#type == front.r#type {
            return Err(
                "Service and Front must select distinct entries with different Actr types".into(),
            );
        }
        Ok((primary, front))
    }

    pub fn check(&self) -> Result<(), String> {
        if !(2..=32).contains(&self.packages.len()) {
            return Err("packages must contain 2 to 32 entries".into());
        }
        self.selected()?;
        if self.packages[&self.front_package]
            .dependencies
            .get("service")
            .is_some_and(|target| target != &self.primary_package)
        {
            return Err("Front service dependency must select primary_package".into());
        }
        let mut digests = BTreeMap::new();
        for (name, package) in &self.packages {
            if !crate::uri::is_realm_id(name) {
                return Err(format!("invalid package reference {name:?}"));
            }
            package
                .check()
                .map_err(|e| format!("packages[{name}]: {e}"))?;
            if package.local_path.is_some()
                && (name != &self.front_package
                    || package.dependencies.get("service") != Some(&self.primary_package))
            {
                return Err(
                    "local_path is only allowed on the selected Front with a Service binding"
                        .into(),
                );
            }
            if digests
                .insert(&package.r#type, &package.sha256)
                .is_some_and(|old| old != &package.sha256)
            {
                return Err(format!("conflicting digest for {}", package.r#type));
            }
            for (alias, target) in &package.dependencies {
                if alias.is_empty() || alias.trim() != alias {
                    return Err(format!(
                        "packages[{name}].dependencies has an empty or untrimmed alias"
                    ));
                }
                if !self.packages.contains_key(target) {
                    return Err(format!(
                        "Package {name} needs {alias}, but the selection has no package named {target}."
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn check_successor(&self, next: &Self) -> Result<(), String> {
        let (service, front) = self.selected()?;
        let (next_service, next_front) = next.selected()?;
        if !service.same_program(next_service)? && front.r#type == next_front.r#type {
            return Err(format!(
                "The Service changed from {} to {}. Choose a different Front package or version too.",
                service.r#type, next_service.r#type
            ));
        }
        if is_measured_rpc(service) && !is_measured_rpc(next_service) {
            return Err("cannot downgrade an accepted measured Service".into());
        }
        for (name, old) in &self.packages {
            if is_measured_rpc(old)
                && let Some(new_pkg) = next.packages.get(name)
                && !is_measured_rpc(new_pkg)
            {
                return Err("cannot downgrade an accepted measured Service".into());
            }
        }
        for (parent_ref, old_parent) in &self.packages {
            for (alias, old_target_ref) in &old_parent.dependencies {
                let Some(old_target) = self
                    .packages
                    .get(old_target_ref)
                    .filter(|p| is_measured_rpc(p))
                else {
                    continue;
                };
                for (next_parent_ref, new_parent) in &next.packages {
                    if next_parent_ref != parent_ref
                        && !old_parent.same_program(new_parent).unwrap_or(false)
                    {
                        continue;
                    }
                    match new_parent.dependencies.get(alias) {
                        Some(new_target_ref) => {
                            if !next
                                .packages
                                .get(new_target_ref)
                                .is_some_and(is_measured_rpc)
                            {
                                return Err("cannot downgrade an accepted measured Service".into());
                            }
                        }
                        None => {
                            let preserved = new_parent.dependencies.values().any(|target_ref| {
                                next.packages.get(target_ref).is_some_and(|p| {
                                    is_measured_rpc(p)
                                        && old_target.same_program(p).unwrap_or(false)
                                })
                            });
                            if !preserved {
                                return Err("cannot downgrade an accepted measured Service".into());
                            }
                        }
                    }
                }
            }
        }
        if self.packages.values().any(is_measured_rpc)
            && !next.packages.values().any(is_measured_rpc)
        {
            return Err("cannot downgrade an accepted measured Service".into());
        }
        let digests: BTreeMap<_, _> = self
            .packages
            .values()
            .filter_map(|p| p.fixed_digest().map(|digest| (&p.r#type, digest)))
            .collect();
        for p in next.packages.values() {
            if self
                .packages
                .values()
                .any(|old| old.same_program(p).unwrap_or(false) && is_measured_rpc(old))
                && !is_measured_rpc(p)
            {
                return Err("cannot downgrade an accepted measured Service".into());
            }
            if let Some(digest) = p.fixed_digest()
                && digests.get(&p.r#type).is_some_and(|old| *old != digest)
            {
                return Err(format!(
                    "{} is already published with different contents. Publish a new version.",
                    p.r#type
                ));
            }
        }
        Ok(())
    }

    /// A Front release must preserve the primary Service and all packages
    /// reachable through its signed dependency selection.
    pub fn check_unchanged_service(&self, next: &Self) -> Result<(), String> {
        if let Some(package) = self.changed_service_package(next)? {
            return Err(format!(
                "Service package {package} changed. Submit the complete selection with actr app update."
            ));
        }
        Ok(())
    }

    fn changed_service_package(&self, next: &Self) -> Result<Option<&str>, String> {
        if self.primary_package != next.primary_package {
            return Ok(Some(&self.primary_package));
        }
        let mut pending = vec![self.primary_package.as_str()];
        let mut checked = BTreeSet::new();
        while let Some(reference) = pending.pop() {
            if !checked.insert(reference) {
                continue;
            }
            let old = self
                .packages
                .get(reference)
                .ok_or_else(|| format!("unknown Service package reference {reference:?}"))?;
            if next.packages.get(reference) != Some(old) {
                return Ok(Some(reference));
            }
            pending.extend(old.dependencies.values().map(String::as_str));
        }
        Ok(None)
    }

    /// Identify a release from the accepted and proposed selections.
    pub fn release_change(&self, next: &Self) -> Result<Option<PackageSelectionChange>, String> {
        self.check_successor(next)?;
        if self == next {
            return Ok(None);
        }
        if self.changed_service_package(next)?.is_some() {
            return Ok(Some(PackageSelectionChange::Service));
        }
        Ok(Some(PackageSelectionChange::Front))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn selection() -> AppPackageSelection {
        serde_json::from_value(json!({
            "primary_package": "service",
            "front_package": "front",
            "packages": {
                "service": {
                    "href": "https://publisher.example/service.actr",
                    "sha256": "a".repeat(64),
                    "type": "publisher.example/service@1.0.0"
                },
                "front": {
                    "href": "front.actr",
                    "type": "publisher.example/front@1.0.0",
                    "dependencies": { "service": "service" },
                    "local_path": {
                        "signing_key_id": "actr-pub-0123456789abcdef",
                        "allow_rebuild": true
                    }
                }
            }
        }))
        .unwrap()
    }

    #[test]
    fn measured_service_cannot_be_downgraded_or_ambiguously_marked() {
        let mut signed = selection();
        signed
            .packages
            .get_mut("service")
            .unwrap()
            .extensions
            .insert("measured_rpc".into(), json!(true));
        signed.check().unwrap();
        assert!(signed.check_successor(&selection()).is_err());
        let mut wrong = signed.clone();
        wrong
            .packages
            .get_mut("service")
            .unwrap()
            .extensions
            .insert("measured_rpc".into(), json!("true"));
        assert!(wrong.check().is_err());
    }

    #[test]
    fn measured_rpc_monotonicity_blocks_renames_and_alias_swaps() {
        let pkg = |r#type: &str, byte: &str, measured: bool| {
            let mut value = json!({
                "href": "https://publisher.example/pkg.actr",
                "sha256": byte.repeat(64),
                "type": r#type,
            });
            if measured {
                value["measured_rpc"] = json!(true);
            }
            serde_json::from_value::<AppProfilePackage>(value).unwrap()
        };

        // 1. Primary measured Service cannot be replaced via coordinated Front+Service
        //    update with a differently named plain Service, even if another measured
        //    package remains in the selection.
        let mut accepted = selection();
        accepted
            .packages
            .get_mut("service")
            .unwrap()
            .extensions
            .insert("measured_rpc".into(), json!(true));
        accepted.packages.insert(
            "sidecar".into(),
            pkg("publisher.example/sidecar@1.0.0", "b", true),
        );
        accepted.check().unwrap();

        let mut renamed_primary = selection();
        renamed_primary.primary_package = "plain-service".into();
        renamed_primary.packages.remove("service");
        renamed_primary.packages.insert(
            "plain-service".into(),
            pkg("other.example/plain@1.0.0", "c", false),
        );
        let front = renamed_primary.packages.get_mut("front").unwrap();
        front.r#type = "publisher.example/front@2.0.0".into();
        front
            .dependencies
            .insert("service".into(), "plain-service".into());
        renamed_primary.packages.insert(
            "sidecar".into(),
            pkg("publisher.example/sidecar@1.0.0", "b", true),
        );
        renamed_primary.check().unwrap();
        assert!(accepted.check_successor(&renamed_primary).is_err());

        // 2. Non-primary measured dependency alias cannot be retargeted to a plain
        //    package even when the primary remains measured.
        let mut with_dep = selection();
        with_dep
            .packages
            .get_mut("service")
            .unwrap()
            .extensions
            .insert("measured_rpc".into(), json!(true));
        with_dep
            .packages
            .get_mut("service")
            .unwrap()
            .dependencies
            .insert("search".into(), "measured-search".into());
        with_dep.packages.insert(
            "measured-search".into(),
            pkg("publisher.example/search@1.0.0", "d", true),
        );
        with_dep.check().unwrap();

        let mut swapped_alias = with_dep.clone();
        swapped_alias.packages.remove("measured-search");
        swapped_alias.packages.insert(
            "plain-search".into(),
            pkg("other.example/plain-search@1.0.0", "e", false),
        );
        swapped_alias
            .packages
            .get_mut("service")
            .unwrap()
            .dependencies
            .insert("search".into(), "plain-search".into());
        swapped_alias.check().unwrap();
        assert!(with_dep.check_successor(&swapped_alias).is_err());

        // 2b. Renaming the parent alias to point at a plain package is rejected.
        let mut renamed_alias_plain = with_dep.clone();
        renamed_alias_plain.packages.remove("measured-search");
        renamed_alias_plain.packages.insert(
            "plain-search".into(),
            pkg("other.example/plain-search@1.0.0", "e", false),
        );
        let service_pkg = renamed_alias_plain.packages.get_mut("service").unwrap();
        service_pkg.dependencies.remove("search");
        service_pkg
            .dependencies
            .insert("search-v2".into(), "plain-search".into());
        renamed_alias_plain.check().unwrap();
        assert!(with_dep.check_successor(&renamed_alias_plain).is_err());

        // 2c. Dropping the measured dependency outright is rejected.
        let mut dropped_dep = with_dep.clone();
        dropped_dep.packages.remove("measured-search");
        dropped_dep
            .packages
            .get_mut("service")
            .unwrap()
            .dependencies
            .remove("search");
        dropped_dep.check().unwrap();
        assert!(with_dep.check_successor(&dropped_dep).is_err());

        // 2d. Renaming the alias while keeping the same measured program is allowed.
        let mut renamed_alias_measured = with_dep.clone();
        let service_pkg = renamed_alias_measured.packages.get_mut("service").unwrap();
        service_pkg.dependencies.remove("search");
        service_pkg
            .dependencies
            .insert("search-v2".into(), "measured-search".into());
        renamed_alias_measured.check().unwrap();
        assert!(with_dep.check_successor(&renamed_alias_measured).is_ok());

        // 3. Reusing a measured package slot with a plain different program is rejected
        //    even when another measured package remains.
        let mut slot_reuse = accepted.clone();
        slot_reuse.packages.insert(
            "sidecar".into(),
            pkg("other.example/plain-sidecar@1.0.0", "f", false),
        );
        slot_reuse.check().unwrap();
        assert!(accepted.check_successor(&slot_reuse).is_err());

        // 4. Realm-wide monotonicity: removing the only measured non-primary package
        //    without any alias or slot reuse is still rejected.
        let mut only_sidecar = selection();
        only_sidecar.packages.insert(
            "sidecar".into(),
            pkg("publisher.example/sidecar@1.0.0", "b", true),
        );
        only_sidecar.check().unwrap();
        let mut dropped_all = selection();
        dropped_all.packages.insert(
            "plain-helper".into(),
            pkg("other.example/helper@1.0.0", "9", false),
        );
        dropped_all.check().unwrap();
        assert!(only_sidecar.check_successor(&dropped_all).is_err());
    }

    #[test]
    fn local_front_requires_an_explicit_service_binding_and_safe_hint() {
        let mut selection = selection();
        selection.check().unwrap();
        assert_eq!(selection.selected().unwrap().1.fixed_digest(), None);

        selection.packages.get_mut("front").unwrap().href = "/Users/test/My App/front.actr".into();
        selection.check().unwrap();
        for invalid in [
            "project/front.actr",
            "//server/share/front.actr",
            "file:///Users/test/front.actr",
            "/Users/test/../front.actr",
            "/Users/test/%2e%2e/front.actr",
            "/Users/test//front.actr",
            "/Users/test/.actr",
            "/Users/test/front.unsigned",
            "/dev/front.actr",
            "/EtC/front.actr",
            "/Library/front.actr",
            "/System/Library/front.actr",
            "/System/Volumes/Data/Users/test/front.actr",
            "/private/etc/front.actr",
            "/private/var/root/front.actr",
            "/Users/test/\nfront.actr",
            "/Users/test/\u{202e}front.actr",
        ] {
            selection.packages.get_mut("front").unwrap().href = invalid.into();
            assert!(selection.check().is_err(), "{invalid:?}");
        }

        let front = selection.packages.get_mut("front").unwrap();
        front.href = "front.actr".into();
        front.dependencies.clear();
        assert!(selection.check().is_err());
    }

    #[test]
    fn rebuild_permission_does_not_apply_to_downloads_or_services() {
        let mut selection = selection();
        let local = selection.packages["front"].local_path.clone();
        selection.packages.get_mut("service").unwrap().local_path = local;
        assert!(selection.check().is_err());

        let mut selection = self::selection();
        let front = selection.packages.get_mut("front").unwrap();
        front.href = "https://publisher.example/front.actr".into();
        front.local_path = None;
        assert!(selection.check().is_err());
    }
}
