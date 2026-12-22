//! Read access to managed, indirect dependencies only. Never used to authorize
//! route enumeration, relay or RPC.
use super::*;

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

impl ActrAcl {
    /// A negative result lets the caller avoid opening the deployment store.
    pub fn allows_inspection(
        rules: &[InspectionRule],
        realm: &str,
        from_type: &str,
        to_type: &str,
    ) -> bool {
        let mut allowed = false;
        for rule in rules {
            if rule.realm == realm && rule.from_type == from_type && rule.to_type == to_type {
                match rule.permission {
                    InspectionPermission::Deny => return false,
                    InspectionPermission::Allow => allowed = true,
                }
            }
        }
        allowed
    }

    /// Apply only to a live target resolved by the deployment provider. A missing
    /// discovery grant is normal for an indirect dependency. Explicit denials
    /// at the Realm or instance level remain vetoes.
    pub async fn can_inspect_actr_on(
        conn: &mut SqliteConnection,
        rules: &[InspectionRule],
        source_realm: &str,
        from_type: &str,
        target: &ActrId,
        to_type: &str,
    ) -> Result<bool, RealmError> {
        if source_realm != target.realm
            || !Self::allows_inspection(rules, source_realm, from_type, to_type)
        {
            return Ok(false);
        }
        if let Some(acl) = Self::instance_policy_on(conn, target).await?
            && Self::matching_instance_rules(&acl, source_realm, from_type)
                .any(|(rule, _)| rule.permission != acl_rule::Permission::Allow as i32)
        {
            return Ok(false);
        }
        Ok(
            Self::get_by_types_on(conn, &target.realm, source_realm, from_type, to_type)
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
            let allows =
                |realm, from, to| ActrAcl::allows_inspection(&policies.inspection, realm, from, to);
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

    #[tokio::test]
    #[serial]
    async fn inspect_does_not_grant_routes_or_override_denials() -> anyhow::Result<()> {
        setup_test_db().await?;
        Realm::create(REALM.into()).await?;
        let config: VerifierConfig = toml::from_str(ALLOW)?;
        let rules = config.inspection.as_slice();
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
        assert!(!ActrAcl::can_inspect_actr_on(&mut tx, &[], REALM, FRONT, &target, SEARCH).await?);
        assert!(ActrAcl::can_inspect_actr_on(&mut tx, rules, REALM, FRONT, &target, SEARCH).await?);
        assert!(!ActrAcl::can_discover_actr_on(&mut tx, REALM, FRONT, &target, SEARCH).await?);
        assert!(
            !ActrAcl::can_inspect_actr_on(
                &mut tx,
                rules,
                "other@example.com",
                FRONT,
                &target,
                SEARCH
            )
            .await?
        );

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
        assert!(
            !ActrAcl::can_inspect_actr_on(&mut tx, rules, REALM, FRONT, &target, SEARCH).await?
        );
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
        assert!(
            !ActrAcl::can_inspect_actr_on(&mut tx, rules, REALM, FRONT, &target, SEARCH).await?
        );
        tx.rollback().await?;
        Ok(())
    }
}
