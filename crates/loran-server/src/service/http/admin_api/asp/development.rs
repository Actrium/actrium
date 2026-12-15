//! Operator opt-in. Only explicitly listed test pools may run these workloads.
use super::*;
use actr_protocol::app_profile::DevelopmentFront;
use std::collections::BTreeSet;

const MAX_LIFETIME: i64 = 24 * 60 * 60;

pub(in crate::service::http::admin_api) fn pools() -> BTreeSet<Uuid> {
    std::env::var("LORAN_DEVELOPMENT_FRONT_POOLS")
        .ok()
        .and_then(|s| {
            s.split(',')
                .map(|part| Uuid::parse_str(part.trim()).ok().filter(|id| !id.is_nil()))
                .collect()
        })
        .unwrap_or_default()
}

fn check_pools(ids: impl Iterator<Item = Uuid>, allowed: &BTreeSet<Uuid>) -> Result<(), ApiError> {
    let mut ids = ids.peekable();
    if ids.peek().is_none() || !ids.into_iter().all(|id| allowed.contains(&id)) {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Development Apps require dedicated test pools.",
        ));
    }
    Ok(())
}

pub(super) fn validate(
    front: &DevelopmentFront,
    ids: impl Iterator<Item = Uuid>,
    allowed: &BTreeSet<Uuid>,
    now: i64,
) -> Result<(), ApiError> {
    check_pools(ids, allowed)?;
    let expires = front
        .grant
        .deadline()
        .map_err(|e| error(StatusCode::BAD_REQUEST, e))?;
    if expires <= now || expires > now + MAX_LIFETIME {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "Development authorization must expire within 24 hours.",
        ));
    }
    Ok(())
}

pub(super) fn check_dispatch(input: &DispatchApplication) -> Result<(), ApiError> {
    let selection: AppPackageSelection = serde_json::from_str(&input.realm_profile)
        .map_err(|_| unavailable("Invalid stored App Profile."))?;
    if let Some(grant) = selection.development_grant() {
        check_pools(input.placements.values().copied(), &pools())?;
        if !grant
            .deadline()
            .is_ok_and(|expiry| expiry > chrono::Utc::now().timestamp())
        {
            return Err(error(
                StatusCode::CONFLICT,
                "Development authorization expired.",
            ));
        }
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::service::http::admin_api) struct Revoke {
    owner_device_public_key: String,
}

pub(in crate::service::http::admin_api) async fn revoke(
    State(state): State<Arc<AdminApiState>>,
    Path(id): Path<Uuid>,
    Json(input): Json<Revoke>,
) -> Result<Json<Value>, ApiError> {
    if !state.realm_writes_enabled {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Application changes are disabled.",
        ));
    }
    let complete = cleanup(
        hosted_asp(&state)?,
        id,
        Some(&input.owner_device_public_key),
    )
    .await?;
    Ok(Json(json!({"cleaned":complete})))
}

async fn cleanup(
    asp: &loran_asp::server::Server,
    id: Uuid,
    owner: Option<&str>,
) -> Result<bool, ApiError> {
    let _create = CREATE_APPLICATION.lock().await;
    let lock = dispatch_lock(id);
    let _dispatch = lock.lock().await;
    let op = id.to_string();
    let db = get_database().get_pool();
    let row: Option<(String, String, bool)> = sqlx::query_as(
        "SELECT d.realm,d.fingerprint,g.cleaned FROM development_application g
         JOIN asp_application_dispatch d USING(operation_id) WHERE g.operation_id=? AND g.realm=d.realm"
    ).bind(&op).fetch_optional(db).await.map_err(storage_error)?;
    let Some((realm, raw, cleaned)) = row else {
        // Creation and revocation share CREATE_APPLICATION. A delayed POST
        // cannot recreate this operation after the caller loses its receipt.
        if owner.is_some() {
            let fenced = sqlx::query(
                "INSERT INTO canceled_development_request(operation_id)
                 SELECT ?1 WHERE NOT EXISTS (SELECT 1 FROM asp_application_dispatch WHERE operation_id=?1)
                 ON CONFLICT(operation_id) DO UPDATE SET operation_id=excluded.operation_id"
            ).bind(&op).execute(db).await.map_err(storage_error)?;
            if fenced.rows_affected() == 1 {
                let server = asp.clone();
                spawn_asp(move || server.cancel_application(id))
                    .await
                    .map_err(|_| unavailable("Reservation cleanup is pending."))?;
                return Ok(true);
            }
        }
        return Err(error(StatusCode::CONFLICT, "No matching development App."));
    };
    let input: CreatePublishedApplication =
        serde_json::from_str(&raw).map_err(|_| unavailable("Invalid persisted request."))?;
    if input.request_id != id
        || owner.is_some_and(|key| Some(key) != input.owner_device_public_key.as_deref())
    {
        return Err(error(
            StatusCode::CONFLICT,
            "Development App ownership mismatch.",
        ));
    }
    if cleaned {
        return Ok(true);
    }
    platform::realm::development::revoke(&op)
        .await
        .map_err(|_| unavailable("Could not revoke development access."))?;
    let server = asp.clone();
    let done = spawn_asp(move || server.cleanup_development(&realm, &input))
        .await
        .map_err(|_| unavailable("Development cleanup is pending."))?;
    if done {
        sqlx::query("UPDATE development_application SET cleaned=1 WHERE operation_id=?")
            .bind(op)
            .execute(db)
            .await
            .map_err(storage_error)?;
    }
    Ok(done)
}

pub(super) async fn reap(asp: &loran_asp::server::Server) {
    let db = get_database().get_pool();
    let rows=sqlx::query_scalar::<_,String>(
        "SELECT operation_id FROM development_application WHERE cleaned=0 AND (revoked=1 OR expires_at<=unixepoch())"
    ).fetch_all(db).await;
    match rows {
        Ok(ids) => {
            for op in ids {
                if let Ok(id) = Uuid::parse_str(&op)
                    && let Err(problem) = cleanup(asp, id, None).await
                {
                    tracing::warn!(%id,status=?problem.0,"Development cleanup will be retried");
                }
            }
        }
        Err(err) => tracing::warn!(%err,"Failed to read development grants"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_pool_opt_in_and_deadline_are_mandatory() {
        let now = chrono::Utc::now().timestamp();
        let pool = Uuid::new_v4();
        let allowed = BTreeSet::from([pool]);
        let input = |ttl| DevelopmentFront {
            filename: "ui.actr".into(),
            expected_template_front_type: "publisher.example/ui@1.0.0".into(),
            grant: actr_protocol::app_profile::DevelopmentGrant {
                public_key: "11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=".into(),
                expires_at: chrono::DateTime::from_timestamp(now + ttl, 0)
                    .unwrap()
                    .to_rfc3339(),
            },
        };
        assert!(validate(&input(MAX_LIFETIME), [pool].into_iter(), &allowed, now).is_ok());
        for ttl in [-1, 0, MAX_LIFETIME + 1] {
            assert!(validate(&input(ttl), [pool].into_iter(), &allowed, now).is_err());
        }
        assert!(
            validate(
                &input(60),
                [pool, Uuid::new_v4()].into_iter(),
                &allowed,
                now
            )
            .is_err()
        );
        assert!(validate(&input(60), [pool].into_iter(), &BTreeSet::new(), now).is_err());
    }
}
