//! Transactional v23 -> v24 migration. No identity, member or key rows are rewritten.
use actr_protocol::app_profile::AppProfile;
use anyhow::{Context, Result, ensure};
use sqlx::SqliteConnection;

#[cfg(test)]
mod tests;

#[derive(sqlx::FromRow)]
struct Legacy {
    realm: String,
    client_key_id: String,
    profile_sequence: i64,
    actr_type: String,
    manifest_digest: Vec<u8>,
    actr_public_key: Option<Vec<u8>>,
}

/// Read-only preflight also used by `check_existing_schema` before startup.
/// Revoked/suspended historical bindings are preserved, never reactivated.
pub(super) async fn preflight(
    conn: &mut SqliteConnection,
) -> Result<Vec<(String, String, String, String)>> {
    let rows: Vec<Legacy> = sqlx::query_as("SELECT * FROM managed_service_client")
        .fetch_all(&mut *conn)
        .await?;
    let mut bindings = Vec::new();
    let mut keys = std::collections::BTreeSet::new();
    for row in rows {
        let binding = async {
            ensure!(keys.insert(row.client_key_id.clone()), "managed key shared across Realms");
            let cross_app: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM realm_client_key WHERE key_id=? AND realm!=?)")
                .bind(&row.client_key_id).bind(&row.realm).fetch_one(&mut *conn).await?;
            ensure!(!cross_app, "managed key shared with another App");
            ensure!(row.profile_sequence >= 0 && row.manifest_digest.len() == 32
                && row.actr_public_key.as_ref().is_none_or(|key| key.len() == 32), "invalid authorization snapshot");
            let document: String = sqlx::query_scalar("SELECT document FROM realm_profile WHERE realm=?")
                .bind(&row.realm).fetch_one(&mut *conn).await?;
            let profile: AppProfile = serde_json::from_str(&document)?;
            ensure!(profile.app.name == row.realm && profile.sequence >= row.profile_sequence as u64,
                "inconsistent Profile snapshot");
            let selection = profile.selection.context("missing package selection")?;
            selection.check().map_err(anyhow::Error::msg)?;
            let package = &selection.packages[&selection.primary_package];
            ensure!(selection.primary_package != selection.front_package && package.r#type == row.actr_type
                && selection.packages.values().filter(|p| p.r#type == row.actr_type).count() == 1,
                "legacy primary binding is ambiguous or changed");
            let digest = package.fixed_digest().context("legacy primary has no fixed digest")?;
            let pin: Option<String> = sqlx::query_scalar("SELECT sha256 FROM realm_package_digest WHERE realm=? AND actr_type=?")
                .bind(&row.realm).bind(&row.actr_type).fetch_optional(&mut *conn).await?;
            ensure!(pin.as_deref().map_or(profile.sequence == row.profile_sequence as u64, |pin| pin == digest),
                "legacy package digest cannot be verified");
            let (public_key, member_id, role): (Vec<u8>, String, String) = sqlx::query_as(
                "SELECT k.public_key,k.member_id,m.role FROM realm_client_key k
                 JOIN realm_member m ON m.realm=k.realm AND m.member_id=k.member_id
                 WHERE k.realm=? AND k.key_id=?")
                .bind(&row.realm).bind(&row.client_key_id).fetch_one(&mut *conn).await?;
            let public_key: [u8; 32] = public_key.try_into().map_err(|_| anyhow::anyhow!("invalid client key"))?;
            ensure!(role == "viewer" && actr_protocol::realm_membership::client_key_id(&public_key) == row.client_key_id,
                "legacy managed key is not a restricted Viewer");
            let shared: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM realm_client_key WHERE realm=? AND member_id=? AND key_id!=? AND revoked_at IS NULL)")
                .bind(&row.realm).bind(&member_id).bind(&row.client_key_id).fetch_one(&mut *conn).await?;
            ensure!(!shared, "legacy managed member is shared with other devices");
            let inconsistent: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM issued_actr_identity i
                 WHERE i.realm=?1 AND i.client_key_id=?2 AND
                 (i.actr_type!=?3 OR i.member_id!=?4 OR (?5 IS NOT NULL AND i.actr_public_key IS NOT NULL AND i.actr_public_key!=?5))
                 UNION ALL SELECT 1 FROM managed_actr_registration r JOIN issued_actr_identity i
                    ON i.realm=r.realm AND i.serial_number=r.serial_number
                 WHERE r.realm=?1 AND r.client_key_id=?2 AND r.managed_service=1 AND
                    (i.client_key_id!=?2 OR i.actr_type!=?3 OR (?5 IS NOT NULL AND r.actr_public_key!=?5)))")
                .bind(&row.realm).bind(&row.client_key_id).bind(&row.actr_type).bind(&member_id)
                .bind(&row.actr_public_key).fetch_one(&mut *conn).await?;
            ensure!(!inconsistent, "legacy identity binding does not match its authorization");
            let digest = digest.to_owned();
            Ok::<_, anyhow::Error>((row.realm.clone(), row.client_key_id.clone(), selection.primary_package, digest))
        }.await.with_context(|| format!("Cannot migrate managed Service {}/{}: repair the Profile/binding or explicitly revoke and remove the stale authorization before upgrading", row.realm, row.client_key_id))?;
        bindings.push(binding);
    }
    Ok(bindings)
}

pub(super) async fn migrate(conn: &mut SqliteConnection) -> Result<()> {
    let current: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pragma_table_info('managed_service_client') WHERE name='package_ref')")
        .fetch_one(&mut *conn).await?;
    if current {
        return Ok(());
    }
    let bindings = preflight(conn).await?;
    sqlx::query("CREATE TABLE managed_service_client_v24 (
        realm TEXT NOT NULL, client_key_id TEXT NOT NULL,
        package_ref TEXT NOT NULL, package_digest TEXT NOT NULL,
        profile_sequence INTEGER NOT NULL, actr_type TEXT NOT NULL,
        manifest_digest BLOB NOT NULL, actr_public_key BLOB,
        PRIMARY KEY(realm, client_key_id), UNIQUE(realm, package_ref), UNIQUE(client_key_id),
        FOREIGN KEY(realm, client_key_id) REFERENCES realm_client_key(realm, key_id) ON DELETE CASCADE
    )").execute(&mut *conn).await?;
    for (realm, key, reference, digest) in bindings {
        sqlx::query("INSERT INTO managed_service_client_v24
            (realm,client_key_id,profile_sequence,actr_type,manifest_digest,actr_public_key,package_ref,package_digest)
            SELECT realm,client_key_id,profile_sequence,actr_type,manifest_digest,actr_public_key,?,?
            FROM managed_service_client WHERE realm=? AND client_key_id=?")
            .bind(reference).bind(digest).bind(realm).bind(key).execute(&mut *conn).await?;
    }
    sqlx::query("DROP TABLE managed_service_client")
        .execute(&mut *conn)
        .await?;
    sqlx::query("ALTER TABLE managed_service_client_v24 RENAME TO managed_service_client")
        .execute(&mut *conn)
        .await?;
    Ok(())
}
