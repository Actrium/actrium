//! Access to a development Front is scoped to one immutable, AFP-managed
//! selection. The plan and its lifetime are persisted before provisioning.
use super::error::RealmError;
use actr_protocol::app_profile::AppPackageSelection;

pub async fn check_plan(
    db: &mut sqlx::SqliteConnection,
    realm: &str,
    selection: &AppPackageSelection,
) -> Result<(), RealmError> {
    let row: Option<(String, i64, bool)> = sqlx::query_as(
        "SELECT p.selection,g.expires_at,
                g.revoked=0 AND g.expires_at>unixepoch() AND p.canceled=0 AND p.creation_failure IS NULL
         FROM development_application g
         JOIN asp_application_plan p USING(operation_id)
         JOIN asp_application_dispatch d USING(operation_id)
         WHERE g.realm=? AND d.realm=g.realm"
    ).bind(realm).fetch_optional(db).await?;
    match (row, selection.development_grant()) {
        (None, None) => Ok(()),
        (Some((raw, expires, true)), Some(grant))
            if grant.deadline().ok() == Some(expires)
                && serde_json::from_str::<AppPackageSelection>(&raw)
                    .as_ref()
                    .ok()
                    == Some(selection) =>
        {
            Ok(())
        }
        _ => Err(RealmError::Conflict(
            "missing, expired or mismatched managed development grant".into(),
        )),
    }
}

/// Fence issuance, invitation delivery, replay and dispatch before attempting
/// Agent cleanup. Retain the journal even if cleanup has to be retried.
pub async fn revoke(operation: &str) -> Result<bool, RealmError> {
    let db = crate::storage::db::get_database().get_pool();
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let realm: Option<String> = sqlx::query_scalar(
        "UPDATE development_application SET revoked=1 WHERE operation_id=? RETURNING realm",
    )
    .bind(operation)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(realm) = realm else { return Ok(false) };
    sqlx::query("UPDATE asp_application_dispatch SET retryable=0 WHERE operation_id=?")
        .bind(operation)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE asp_application_plan SET canceled=1 WHERE operation_id=?")
        .bind(operation)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE asp_service_invite SET revoked=1,code_delivery=NULL WHERE application_operation=?",
    )
    .bind(operation)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE realm_invite SET revoked_at=unixepoch() WHERE realm=? AND used_at IS NULL AND revoked_at IS NULL")
        .bind(&realm).execute(&mut *tx).await?;
    sqlx::query("UPDATE realm SET enabled=0,updated_at=unixepoch() WHERE name=? AND enabled")
        .bind(&realm)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    super::changes::announce(&realm);
    Ok(true)
}
