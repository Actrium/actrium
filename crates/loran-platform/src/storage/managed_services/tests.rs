use super::*;
use crate::{realm::managed_service::tests::document, storage::db::Database};
use sqlx::Row;

const REALM: &str = "migration@acme.com";

async fn legacy(path: &std::path::Path, historical: bool) -> Result<String> {
    let db = Database::new(path).await?;
    let pool = db.get_pool();
    // Simulate a v23 plan written by the independent network-overrides change.
    // The current schema already has these columns when both changes are present.
    let columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('asp_application_plan')")
            .fetch_all(pool)
            .await?;
    if !columns.iter().any(|name| name == "creation_endpoints") {
        sqlx::query("ALTER TABLE asp_application_plan ADD COLUMN creation_endpoints TEXT")
            .execute(pool)
            .await?;
    }
    if !columns.iter().any(|name| name == "signed_profile") {
        sqlx::query("ALTER TABLE asp_application_plan ADD COLUMN signed_profile TEXT")
            .execute(pool)
            .await?;
    }
    sqlx::raw_sql("DROP TABLE managed_service_client;
        CREATE TABLE managed_service_client (
            realm TEXT NOT NULL, client_key_id TEXT NOT NULL,
            profile_sequence INTEGER NOT NULL, actr_type TEXT NOT NULL,
            manifest_digest BLOB NOT NULL, actr_public_key BLOB,
            PRIMARY KEY(realm,client_key_id), UNIQUE(realm),
            FOREIGN KEY(realm,client_key_id) REFERENCES realm_client_key(realm,key_id) ON DELETE CASCADE);
        PRAGMA user_version=23;
        INSERT INTO asp_application_dispatch(operation_id,fingerprint,realm) VALUES ('unrelated','fp','unrelated@acme.com');
        INSERT INTO asp_application_plan(operation_id,selection,creation_endpoints,signed_profile)
            VALUES ('unrelated','{}','{\"keep\":true}','profile-by-peer682');")
        .execute(pool).await?;
    sqlx::query("INSERT INTO realm(name,status,enabled,created_at) VALUES (?,'active',?,1)")
        .bind(REALM)
        .bind(!historical)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO realm_member(realm,member_id,role,status,created_at,removed_at) VALUES (?,'member','viewer',?,1,?)")
        .bind(REALM).bind(if historical {"removed"} else {"active"}).bind(historical.then_some(2i64)).execute(pool).await?;
    let public_key = ed25519_dalek::SigningKey::from_bytes(&[71; 32])
        .verifying_key()
        .to_bytes();
    let key_id = actr_protocol::realm_membership::client_key_id(&public_key);
    sqlx::query("INSERT INTO realm_client_key(realm,key_id,public_key,member_id,registered_at,revoked_at) VALUES (?,?,?,'member',1,?)")
        .bind(REALM).bind(&key_id).bind(public_key.as_slice()).bind(historical.then_some(2i64)).execute(pool).await?;
    sqlx::query("INSERT INTO realm_profile(realm,sequence,digest,document,accepted_at) VALUES (?,1,'test',?,1)")
        .bind(REALM).bind(document(REALM).to_string()).execute(pool).await?;
    sqlx::query("INSERT INTO realm_package_digest(realm,actr_type,sha256) VALUES (?,'acme.com/api@1.0.0',?)")
        .bind(REALM).bind("ab".repeat(32)).execute(pool).await?;
    sqlx::query("INSERT INTO managed_service_client VALUES (?,?,1,'acme.com/api@1.0.0',?,?)")
        .bind(REALM)
        .bind(&key_id)
        .bind(vec![8u8; 32])
        .bind(vec![9u8; 32])
        .execute(pool)
        .await?;
    // Include both a managed and an unrelated identity. Neither may be recreated.
    for (serial, actor) in [(88, "acme.com/api@1.0.0"), (89, "acme.com/unrelated@1.0.0")] {
        sqlx::query("INSERT INTO issued_actr_identity(realm,serial_number,actr_type,member_id,client_key_id,actr_public_key,issued_at)
            VALUES (?,?,?,'member',?,?,1)")
            .bind(REALM).bind(serial).bind(actor).bind(if serial==88 {key_id.as_str()} else {"nonmanaged-key"})
            .bind(vec![9u8;32]).execute(pool).await?;
    }
    sqlx::query("INSERT INTO managed_actr_registration(realm,client_key_id,actr_public_key,request_digest,serial_number,managed_service) VALUES (?,?,?,?,88,1)")
        .bind(REALM).bind(&key_id).bind(vec![9u8;32]).bind(vec![5u8;32]).execute(pool).await?;
    pool.close().await;
    Ok(key_id)
}

#[tokio::test]
async fn startup_v23_migration_preserves_active_and_revoked_identities_and_peer_columns()
-> Result<()> {
    for historical in [false, true] {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        let key = legacy(path, historical).await?;
        Database::check_existing_schema(path).await?;
        let db = Database::new(path).await?;
        let pool = db.get_pool();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("PRAGMA user_version")
                .fetch_one(pool)
                .await?,
            24
        );
        let binding: (String,String,Vec<u8>,Vec<u8>) = sqlx::query_as("SELECT package_ref,package_digest,manifest_digest,actr_public_key FROM managed_service_client")
            .fetch_one(pool).await?;
        assert_eq!(
            binding,
            ("api".into(), "ab".repeat(32), vec![8; 32], vec![9; 32])
        );
        let state: (Option<i64>,String,Option<i64>) = sqlx::query_as("SELECT k.revoked_at,m.status,m.removed_at FROM realm_client_key k JOIN realm_member m USING(realm,member_id)")
            .fetch_one(pool).await?;
        assert_eq!(
            state,
            (
                historical.then_some(2),
                if historical { "removed" } else { "active" }.into(),
                historical.then_some(2)
            )
        );
        let rows = sqlx::query("SELECT serial_number,client_key_id,actr_public_key FROM issued_actr_identity ORDER BY serial_number").fetch_all(pool).await?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get::<i64, _>("serial_number"), 88);
        assert_eq!(rows[0].get::<String, _>("client_key_id"), key);
        assert_eq!(rows[0].get::<Vec<u8>, _>("actr_public_key"), vec![9; 32]);
        assert_eq!(rows[1].get::<String, _>("client_key_id"), "nonmanaged-key");
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT serial_number FROM managed_actr_registration")
                .fetch_one(pool)
                .await?,
            88
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT signed_profile FROM asp_application_plan")
                .fetch_one(pool)
                .await?,
            "profile-by-peer682"
        );
        assert!(
            sqlx::query("PRAGMA foreign_key_check")
                .fetch_all(pool)
                .await?
                .is_empty()
        );
        let auth = crate::realm::managed_service::Authorization::load(pool, REALM, &key)
            .await?
            .unwrap();
        assert_eq!(auth.selection(REALM).is_ok(), !historical);
        pool.close().await;
        // Reopening is idempotent and must not reactivate the old key.
        let reopened = Database::new(path).await?;
        assert_eq!(
            sqlx::query_scalar::<_, Option<i64>>("SELECT revoked_at FROM realm_client_key")
                .fetch_one(reopened.get_pool())
                .await?,
            historical.then_some(2)
        );
    }
    Ok(())
}

#[tokio::test]
async fn unverifiable_v23_binding_fails_preflight_and_rolls_back_startup() -> Result<()> {
    for fault in [
        "digest",
        "type",
        "key",
        "identity",
        "front",
        "missing",
        "ambiguous",
    ] {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        legacy(path, false).await?;
        let db_file = path.join("loran.db");
        let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", db_file.display())).await?;
        match fault {
            "digest" => {
                sqlx::query("UPDATE realm_package_digest SET sha256=?")
                    .bind("ff".repeat(32))
                    .execute(&pool)
                    .await?;
            }
            "type" => {
                sqlx::query("UPDATE managed_service_client SET actr_type='acme.com/worker@1.0.0'")
                    .execute(&pool)
                    .await?;
            }
            "key" => {
                sqlx::query("UPDATE realm_client_key SET public_key=zeroblob(32)")
                    .execute(&pool)
                    .await?;
            }
            "identity" => {
                sqlx::query("UPDATE issued_actr_identity SET actr_type='acme.com/wrong@1.0.0' WHERE serial_number=88").execute(&pool).await?;
            }
            _ => {
                let mut doc = document(REALM);
                match fault {
                    "front" => doc["primary_package"] = serde_json::json!("ui"),
                    "missing" => {
                        doc["packages"].as_object_mut().unwrap().remove("api");
                    }
                    _ => {
                        doc["packages"]["hidden"]["type"] = serde_json::json!("acme.com/api@1.0.0");
                        doc["packages"]["hidden"]["sha256"] = serde_json::json!("ab".repeat(32));
                    }
                }
                sqlx::query("UPDATE realm_profile SET document=?")
                    .bind(doc.to_string())
                    .execute(&pool)
                    .await?;
            }
        }
        assert!(
            Database::check_existing_schema(path).await.is_err(),
            "{fault}"
        );
        assert!(Database::new(path).await.is_err(), "{fault}");
        assert_eq!(
            sqlx::query_scalar::<_, i64>("PRAGMA user_version")
                .fetch_one(&pool)
                .await?,
            23
        );
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM pragma_table_info('managed_service_client') WHERE name='package_ref'").fetch_one(&pool).await?,0);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM issued_actr_identity")
                .fetch_one(&pool)
                .await?,
            2
        );
    }
    Ok(())
}
