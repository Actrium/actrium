//! Read access to managed, indirect dependencies only. Never used to authorize
//! route enumeration, relay or RPC.
use super::*;
use actr_protocol::app_profile::AppPackageSelection;

/// The table opts into deriving grants on each read. The earlier array syntax
/// retains its exact allowlist semantics and never enables automatic access.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum InspectionPolicy {
    Managed {
        enabled: bool,
        scope: InspectionScope,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rules: Vec<InspectionRule>,
    },
    Explicit(Vec<InspectionRule>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectionScope {
    AppBinding,
}

/// A request-local Inspect rule, scoped to one actual deployment target.
/// It never enters the discovery ACL or survives a Profile or binding change.
pub struct BoundInspection<'a> {
    from: &'a str,
    target: &'a ActrId,
    kind: &'a str,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectionRule {
    #[serde(deserialize_with = "exact_realm")]
    realm: String,
    #[serde(deserialize_with = "exact_type")]
    from_type: String,
    #[serde(deserialize_with = "exact_type")]
    to_type: String,
    permission: InspectionPermission,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum InspectionPermission {
    Allow,
    Deny,
}

fn exact_realm<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let name = String::deserialize(input)?;
    actr_protocol::uri::parse_realm_name(&name).map_err(serde::de::Error::custom)?;
    Ok(name)
}

fn exact_type<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let name = String::deserialize(input)?;
    actr_protocol::ActrType::from_program_identity(&name).map_err(serde::de::Error::custom)?;
    Ok(name)
}

impl InspectionPolicy {
    /// Preflight only. The provider still has to resolve a live instance.
    pub fn allows_type(&self, realm: &str, from: &str, to: &str) -> bool {
        let (rules, mut allowed) = match self {
            Self::Managed { enabled: false, .. } => return false,
            Self::Managed {
                enabled: true,
                scope: InspectionScope::AppBinding,
                rules,
            } => (rules, true),
            Self::Explicit(rules) => (rules, false),
        };
        for rule in rules {
            if rule.realm == realm && rule.from_type == from && rule.to_type == to {
                match rule.permission {
                    InspectionPermission::Deny => return false,
                    InspectionPermission::Allow => allowed = true,
                }
            }
        }
        allowed
    }

    /// Use only the authenticated Front's accepted selection and the binding
    /// provider's current (package reference, Actr ID) pair for this primary.
    pub fn rule_for_binding<'a>(
        &self,
        selection: &'a AppPackageSelection,
        primary: &ActrId,
        reference: &str,
        target: &'a ActrId,
    ) -> Option<BoundInspection<'a>> {
        let (_, front) = selection.selected().ok()?;
        let kind = &selection.packages.get(reference)?.r#type;
        if primary.realm != target.realm || primary == target
            || reference == selection.front_package || reference == selection.primary_package
            || front.dependencies.values().any(|r| r == reference)
            || !front.dependencies.values().any(|r| r == &selection.primary_package)
            // Desktop snapshots are keyed by type. Ambiguous aliases are unsafe.
            || selection.packages.values().filter(|p| p.r#type == *kind).count() != 1
            || !self.allows_type(&primary.realm, &front.r#type, kind)
        {
            return None;
        }
        Some(BoundInspection {
            from: &front.r#type,
            target,
            kind,
        })
    }
}

impl ActrAcl {
    /// A missing discovery grant is normal for an indirect dependency.
    /// Explicit denials at the Realm or instance level remain vetoes.
    pub async fn can_inspect_actr_on(
        conn: &mut SqliteConnection,
        rule: &BoundInspection<'_>,
    ) -> Result<bool, RealmError> {
        let BoundInspection { from, target, kind } = *rule;
        if let Some(acl) = Self::instance_policy_on(conn, target).await?
            && Self::matching_instance_rules(&acl, &target.realm, from)
                .any(|(rule, _)| rule.permission != acl_rule::Permission::Allow as i32)
        {
            return Ok(false);
        }
        Ok(
            Self::get_by_types_on(conn, &target.realm, &target.realm, from, kind)
                .await?
                .is_none_or(|acl| acl.access()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::verifier::VerifierConfig, realm::Realm, util::test_utils::utils::setup_test_db,
    };
    use actr_protocol::{AclRule, ActrType};
    use serial_test::serial;

    const REALM: &str = "chat@example.com";
    const FRONT: &str = "example.com/front@0.1.5";
    const SEARCH: &str = "example.com/search@0.1.2";
    const ALLOW: &str = r#"
        [[inspection]]
        realm = "chat@example.com"
        from_type = "example.com/front@0.1.5"
        to_type = "example.com/search@0.1.2"
        permission = "allow"
    "#;

    #[test]
    fn inspection_is_exact_opt_in_and_deny_wins_in_either_order() {
        let deny = ALLOW.replace("allow", "deny");
        for (config, expected) in [
            ("", false),
            (ALLOW, true),
            (&deny, false),
            (&format!("{ALLOW}{deny}"), false),
            (&format!("{deny}{ALLOW}"), false),
        ] {
            let config: VerifierConfig = toml::from_str(config).unwrap();
            let policies = config.load(std::path::Path::new("."), String::new());
            let allows = |realm, from, to| {
                policies
                    .inspection
                    .as_ref()
                    .is_some_and(|p| p.allows_type(realm, from, to))
            };
            assert_eq!(allows(REALM, FRONT, SEARCH), expected);
            assert!(!allows("other@example.com", FRONT, SEARCH));
            assert!(!allows(REALM, "example.com/front@0.1.6", SEARCH));
            assert!(!allows(REALM, FRONT, "example.com/search@0.1.3"));
        }
        for invalid in [
            ALLOW.replace("allow", "unknown"),
            ALLOW.replace(REALM, "*"),
            ALLOW.replace(SEARCH, "search"),
        ] {
            assert!(toml::from_str::<VerifierConfig>(&invalid).is_err());
        }
    }

    #[test]
    fn automatic_inspection_requires_explicit_scope_and_honors_denials() {
        let managed = r#"
            [inspection]
            enabled = true
            scope = "app_binding"
        "#;
        let deny = ALLOW
            .replace("allow", "deny")
            .replace("[[inspection]]", "[[inspection.rules]]");
        let parse = |text: &str| {
            toml::from_str::<VerifierConfig>(text)
                .unwrap()
                .inspection
                .unwrap()
        };
        let enabled = parse(managed);
        assert!(enabled.allows_type(REALM, FRONT, SEARCH));
        let disabled = parse(&managed.replace("true", "false"));
        assert!(!disabled.allows_type(REALM, FRONT, SEARCH));
        let denied = parse(&format!("{managed}{deny}"));
        assert!(!denied.allows_type(REALM, FRONT, SEARCH));
        assert!(denied.allows_type("other@example.com", FRONT, SEARCH));
        for invalid in [
            managed.replace("app_binding", "type"),
            "[inspection]\nenabled = true".into(),
            managed.replace("enabled", "on"),
        ] {
            assert!(toml::from_str::<VerifierConfig>(&invalid).is_err());
        }
    }

    #[tokio::test]
    #[serial]
    async fn inspect_does_not_grant_routes_or_override_denials() -> anyhow::Result<()> {
        setup_test_db().await?;
        Realm::create(REALM.into()).await?;
        let mut tx = get_database().get_pool().begin().await?;
        let target = ActrId {
            realm: REALM.into(),
            serial_number: 7,
        };
        sqlx::query(
            "INSERT INTO issued_actr_identity
            (realm, serial_number, actr_type, member_id, client_key_id, issued_at)
            VALUES (?, 7, ?, 'member', 'client', 0)",
        )
        .bind(REALM)
        .bind(SEARCH)
        .execute(&mut *tx)
        .await?;
        // The deployed Search peer list allows only its direct caller.
        let mut acl = Acl {
            rules: vec![AclRule {
                from_type: ActrType::from_program_identity("example.com/qwen@0.1.4")?,
                permission: acl_rule::Permission::Allow as i32,
                source_realm: None,
            }],
        };
        ActrAcl::save_instance_policy(&mut tx, &target, &acl).await?;
        let rule = BoundInspection {
            from: FRONT,
            target: &target,
            kind: SEARCH,
        };
        assert!(ActrAcl::can_inspect_actr_on(&mut tx, &rule).await?);
        assert!(!ActrAcl::can_discover_actr_on(&mut tx, REALM, FRONT, &target, SEARCH).await?);

        sqlx::query(
            "INSERT INTO actr_acl (realm, source_realm, from_type, to_type, access)
            VALUES (?, ?, ?, ?, 0)",
        )
        .bind(REALM)
        .bind(REALM)
        .bind(FRONT)
        .bind(SEARCH)
        .execute(&mut *tx)
        .await?;
        assert!(!ActrAcl::can_inspect_actr_on(&mut tx, &rule).await?);
        sqlx::query("DELETE FROM actr_acl WHERE realm = ?")
            .bind(REALM)
            .execute(&mut *tx)
            .await?;
        acl.rules.push(AclRule {
            from_type: ActrType::from_program_identity(FRONT)?,
            permission: acl_rule::Permission::Deny as i32,
            source_realm: None,
        });
        sqlx::query("UPDATE actr_instance_acl SET acl = ? WHERE realm = ? AND serial_number = 7")
            .bind(acl.encode_to_vec())
            .bind(REALM)
            .execute(&mut *tx)
            .await?;
        assert!(!ActrAcl::can_inspect_actr_on(&mut tx, &rule).await?);
        tx.rollback().await?;
        Ok(())
    }
}
