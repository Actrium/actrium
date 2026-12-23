use std::collections::{BTreeMap, HashSet};

use actr_protocol::{
    app_profile::{AppProfile, MembershipMode},
    realm_membership::{
        ManagedApplicationPlan, MembershipOp, MembershipRequest, RealmInvite, body_sha256,
        client_key_id, decode_public_key, invite_secret_hash,
    },
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use chrono::Utc;
use loran_asp::protocol::DispatchApplication;
use platform::{
    realm::membership::{self, OwnerDevice},
    storage::db::get_database,
};
use signer::crypto::KeyEncryptor;
use sqlx::{Sqlite, Transaction};
use uuid::Uuid;

use super::{AdminApiState, AppManagement, Result, conflict, invalid, management, unavailable};

#[cfg(test)]
#[path = "managed_owner_tests.rs"]
mod tests;

type OwnerKey = (u32, [u8; 32]);

async fn signing_key(admin: &AppManagement, realm: &str) -> Result<OwnerKey> {
    let name = format!("loran-managed-owner/{}", body_sha256(realm.as_bytes()));
    admin
        .signer
        .ensure_named_key(&name)
        .await
        .map_err(|_| unavailable())
}

pub(in crate::service::http::admin_api) async fn public_key(
    state: &AdminApiState,
    realm: &str,
    console_key: Option<&str>,
) -> Result<[u8; 32]> {
    let admin = management(state)?;
    match console_key {
        Some(key) => decode_public_key(key).map_err(|_| invalid("Invalid Owner device public key")),
        None => Ok(signing_key(admin, realm).await?.1),
    }
}

#[derive(sqlx::FromRow)]
struct Bootstrap {
    realm: String,
    key_id: String,
    public_key: Vec<u8>,
    invite_delivery: Option<String>,
    invite_active: bool,
    staged_dispatch: String,
    authorized: bool,
}

async fn load(tx: &mut Transaction<'_, Sqlite>, operation: Uuid) -> Result<Bootstrap> {
    sqlx::query_as(
        "SELECT d.realm, o.key_id, o.public_key, o.invite_delivery,
                EXISTS(SELECT 1 FROM realm_invite i WHERE i.realm=d.realm AND i.invite_id=o.invite_id
                       AND i.revoked_at IS NULL AND i.used_at IS NULL
                       AND i.expires_at > unixepoch()) AS invite_active,
                o.staged_dispatch, o.authorized
         FROM asp_application_owner o
         JOIN asp_application_dispatch d USING(operation_id)
         JOIN asp_application_plan p USING(operation_id)
         JOIN realm r ON r.name=d.realm
         WHERE o.operation_id=?1 AND o.staged_dispatch IS NOT NULL
           AND p.canceled=0 AND r.enabled=1 AND r.status='active'
           AND (r.expires_at IS NULL OR r.expires_at > unixepoch())",
    )
    .bind(operation.to_string())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| conflict("No active managed application plan"))
}

async fn has_owner(tx: &mut Transaction<'_, Sqlite>, row: &Bootstrap) -> Result<bool> {
    let bound_owner: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM realm_client_key k
                       JOIN realm_member m ON m.realm=k.realm AND m.member_id=k.member_id
                       WHERE k.realm=?1 AND k.key_id=?2 AND k.public_key=?3
                         AND k.revoked_at IS NULL AND m.status='active' AND m.role='owner')",
    )
    .bind(&row.realm)
    .bind(&row.key_id)
    .bind(&row.public_key)
    .fetch_one(&mut **tx)
    .await?;
    Ok(bound_owner)
}

#[derive(serde::Serialize)]
pub(in crate::service::http::admin_api) struct CreationReceipt {
    pub app_id: String,
    pub owner_invite: Option<String>,
    pub managed_plan: ManagedApplicationPlan,
    pub authorized: bool,
}

pub(in crate::service::http::admin_api) async fn creation_receipt(
    state: &AdminApiState,
    operation: Uuid,
) -> Result<CreationReceipt> {
    creation_receipt_with_delivery(&management(state)?.delivery, operation).await
}

async fn creation_receipt_with_delivery(
    delivery_key: &KeyEncryptor,
    operation: Uuid,
) -> Result<CreationReceipt> {
    let mut tx = get_database()
        .get_pool()
        .begin_with("BEGIN IMMEDIATE")
        .await?;
    let row = load(&mut tx, operation).await?;
    let now = Utc::now().timestamp();
    let owner_invite = if row.authorized || has_owner(&mut tx, &row).await? {
        None
    } else if let Some(delivery) = row.invite_delivery
        && row.invite_active
    {
        Some(delivery_key.decrypt(&delivery).map_err(|_| unavailable())?)
    } else {
        let occupied: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM realm_member WHERE realm=?1 AND status='active' AND role='owner')",
        )
        .bind(&row.realm)
        .fetch_one(&mut *tx)
        .await?;
        if occupied {
            return Err(conflict("Application already has a different Owner"));
        }
        let invite =
            membership::issue_owner_invite_in(&mut tx, &row.realm, membership::BY_OPERATOR, now)
                .await?;
        sqlx::query("UPDATE realm_invite SET owner_device_only=1 WHERE realm=?1 AND invite_id=?2")
            .bind(&row.realm)
            .bind(&invite.invite_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE asp_application_owner SET invite_id=?2,invite_delivery=?3,expires_at=?4
             WHERE operation_id=?1",
        )
        .bind(operation.to_string())
        .bind(&invite.invite_id)
        .bind(
            delivery_key
                .encrypt(&invite.invite)
                .map_err(|_| unavailable())?,
        )
        .bind(invite.expires_at)
        .execute(&mut *tx)
        .await?;
        Some(invite.invite)
    };
    tx.commit().await?;
    Ok(CreationReceipt {
        app_id: row.realm,
        owner_invite,
        managed_plan: ManagedApplicationPlan {
            operation_id: operation.to_string(),
            dispatch_sha256: body_sha256(row.staged_dispatch.as_bytes()),
            service_invites: BTreeMap::new(),
        },
        authorized: row.authorized,
    })
}

pub(in crate::service::http::admin_api) async fn authorize_local(
    state: &AdminApiState,
    operation: Uuid,
    receipt: CreationReceipt,
) -> Result<DispatchApplication> {
    let admin = management(state)?;
    let (signer_id, public_key) = signing_key(admin, &receipt.app_id).await?;
    let key_id = client_key_id(&public_key);
    admin.ready().await?;
    if let Some(invite) = receipt.owner_invite {
        let invite = RealmInvite::decode(&invite).map_err(|_| unavailable())?;
        let hash = invite_secret_hash(&invite.secret).map_err(|_| unavailable())?;
        let id = actr_protocol::realm_membership::invite_id(&invite.secret)
            .map_err(|_| unavailable())?;
        sqlx::query(
            "INSERT INTO admin_clients(provider,realm,invite_id,signer_id,key_id) VALUES(?,?,?,?,?)
             ON CONFLICT(provider,realm) DO NOTHING",
        )
        .bind(&admin.provider)
        .bind(&receipt.app_id)
        .bind(id)
        .bind(signer_id)
        .bind(&key_id)
        .execute(&admin.db)
        .await?;
        let mut request = admin.request(MembershipOp::Join, &receipt.app_id);
        request.public_key = Some(STANDARD.encode(public_key));
        request.invite = Some(invite.secret);
        let proof = admin.checked_request(&request, signer_id, &key_id).await?;
        let key = proof.verify_join().map_err(|_| unavailable())?;
        membership::join_owner_device(
            &receipt.app_id,
            &hash,
            &key,
            "Loran Admin",
            admin.limits,
            OwnerDevice::First,
        )
        .await?;
    }
    let mut plan = receipt.managed_plan;
    let mut tx = get_database().get_pool().begin().await?;
    let row = load(&mut tx, operation).await?;
    tx.commit().await?;
    let dispatch: DispatchApplication =
        serde_json::from_str(&row.staged_dispatch).map_err(|_| unavailable())?;
    plan.service_invites = owner_codes(
        std::iter::once(dispatch.service_id.to_string())
            .chain(dispatch.dependency_services.values().map(Uuid::to_string)),
    );
    let mut request = admin.request(MembershipOp::AuthorizeManagedServices, &receipt.app_id);
    request.managed_plan = Some(plan);
    let proof = admin.checked_request(&request, signer_id, &key_id).await?;
    authorize(state, operation, proof).await
}

pub(in crate::service::http::admin_api) async fn authorize(
    state: &AdminApiState,
    operation: Uuid,
    proof: MembershipRequest,
) -> Result<DispatchApplication> {
    let admin = management(state)?;
    authorize_with_delivery(
        &admin.provider,
        &admin.service_invite_delivery,
        operation,
        proof,
    )
    .await
}

async fn authorize_with_delivery(
    provider: &str,
    delivery: &KeyEncryptor,
    operation: Uuid,
    proof: MembershipRequest,
) -> Result<DispatchApplication> {
    proof
        .check(provider, Utc::now())
        .map_err(|_| invalid("Invalid Owner proof"))?;
    let plan = proof
        .managed_plan
        .as_ref()
        .ok_or_else(|| invalid("Missing signed application plan"))?;
    let mut tx = get_database()
        .get_pool()
        .begin_with("BEGIN IMMEDIATE")
        .await?;
    let row = load(&mut tx, operation).await?;
    if proof.op != MembershipOp::AuthorizeManagedServices
        || proof.realm != row.realm
        || plan.operation_id != operation.to_string()
        || plan.dispatch_sha256 != body_sha256(row.staged_dispatch.as_bytes())
        || proof.signer_key_id() != row.key_id
        || !has_owner(&mut tx, &row).await?
    {
        return Err(conflict(
            "The creating Owner must authorize the frozen application plan",
        ));
    }
    let key: [u8; 32] = row.public_key.try_into().map_err(|_| unavailable())?;
    proof
        .verify(&key)
        .map_err(|_| invalid("Invalid Owner signature"))?;
    let dispatch: DispatchApplication =
        serde_json::from_str(&row.staged_dispatch).map_err(|_| unavailable())?;
    if row.authorized && plan.service_invites.is_empty() {
        return Ok(dispatch);
    }
    let current: String = sqlx::query_scalar("SELECT document FROM realm_profile WHERE realm=?1")
        .bind(&row.realm)
        .fetch_one(&mut *tx)
        .await?;
    if current != dispatch.realm_profile {
        return Err(conflict(
            "Application Profile changed before Owner authorization",
        ));
    }
    let profile: AppProfile = serde_json::from_str(&current).map_err(|_| unavailable())?;
    let open = profile.policy.membership == MembershipMode::Open;
    if open == dispatch.agent_redeems_invite {
        return Err(conflict("Deployment does not match the App's join policy"));
    }
    if open && !plan.service_invites.is_empty() {
        return Err(invalid(
            "Open applications do not accept Service invitations",
        ));
    }
    let mut hashes = HashSet::new();
    let invitations: BTreeMap<Uuid, (&str, String)> = plan
        .service_invites
        .iter()
        .map(|(id, code)| {
            let id = id
                .parse()
                .map_err(|_| invalid("Invalid actr deployment ID"))?;
            let hash = invite_secret_hash(code).map_err(|_| invalid("Invalid actr invitation"))?;
            if !hashes.insert(hash.clone()) {
                return Err(invalid("Each actr needs its own invitation"));
            }
            Ok((id, (code.as_str(), hash)))
        })
        .collect::<Result<_>>()?;
    if row.authorized {
        replace_expired_invites(&mut tx, delivery, operation, invitations).await?;
        tx.commit().await?;
        return Ok(dispatch);
    }
    // The Owner signs the same frozen dispatch in both modes. Open Services
    // enroll against the signed Profile and never receive invitation codes.
    let mut services = BTreeMap::new();
    if !open {
        let selection = profile.selection.ok_or_else(unavailable)?;
        services = dispatch.dependency_services.clone();
        services.insert(selection.primary_package, dispatch.service_id);
    }
    if invitations.len() != services.len()
        || services.values().any(|id| !invitations.contains_key(id))
    {
        return Err(invalid(
            "The Owner must generate one invitation per actr in the application",
        ));
    }
    for (reference, service_id) in services {
        let pool = dispatch
            .placements
            .get(&service_id)
            .ok_or_else(unavailable)?;
        let saved = sqlx::query(
            "INSERT INTO asp_service_invite(service_id,application_operation,pool_id,package_ref,code_hash,code_delivery)
             VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(service_id) DO UPDATE SET application_operation=excluded.application_operation,
                 pool_id=excluded.pool_id,package_ref=excluded.package_ref,code_hash=excluded.code_hash,
                 code_delivery=excluded.code_delivery,task_id=NULL,revision=NULL,expires_at=NULL,
                 used_by_key=NULL,revoked=0
             WHERE asp_service_invite.revoked=1",
        )
        .bind(service_id.to_string())
        .bind(operation.to_string())
        .bind(pool.to_string())
        .bind(reference)
        .bind(&invitations[&service_id].1)
        .bind(
            delivery
                .encrypt(invitations[&service_id].0)
                .map_err(|_| unavailable())?,
        )
        .execute(&mut *tx)
        .await?;
        if saved.rows_affected() != 1 {
            return Err(conflict(
                "This actr already has an active application invitation",
            ));
        }
    }
    sqlx::query(
        "UPDATE asp_application_owner SET authorized=1,invite_delivery=NULL WHERE operation_id=?1",
    )
    .bind(operation.to_string())
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE asp_application_dispatch SET dispatch=?2 WHERE operation_id=?1")
        .bind(operation.to_string())
        .bind(row.staged_dispatch)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(dispatch)
}

fn owner_codes(ids: impl IntoIterator<Item = String>) -> BTreeMap<String, String> {
    ids.into_iter()
        .map(|id| (id, URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())))
        .collect()
}

async fn replace_expired_invites(
    tx: &mut Transaction<'_, Sqlite>,
    delivery: &KeyEncryptor,
    operation: Uuid,
    invitations: BTreeMap<Uuid, (&str, String)>,
) -> Result<()> {
    for (id, (code, hash)) in invitations {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM asp_service_invite WHERE service_id=?1 AND application_operation=?2)",
        )
        .bind(id.to_string())
        .bind(operation.to_string())
        .fetch_one(&mut **tx)
        .await?;
        if !exists {
            return Err(invalid(
                "Invitation refers to an actr outside this application",
            ));
        }
        // A duplicate proof or racing refresh cannot replace a newly offered
        // invitation or reset the validity of the expired one.
        sqlx::query(
            "UPDATE asp_service_invite SET code_hash=?3,code_delivery=?4,
                    expires_at=NULL,task_id=NULL,revision=NULL
             WHERE service_id=?1 AND application_operation=?2 AND used_by_key IS NULL AND revoked=0
               AND (code_hash IS NULL OR (expires_at <= unixepoch() AND code_hash != ?3))",
        )
        .bind(id.to_string())
        .bind(operation.to_string())
        .bind(hash)
        .bind(delivery.encrypt(code).map_err(|_| unavailable())?)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

#[derive(serde::Serialize)]
pub(in crate::service::http::admin_api) struct ExpiredInvites {
    app_id: String,
    managed_plan: ManagedApplicationPlan,
    service_ids: Vec<String>,
}

pub(in crate::service::http::admin_api) async fn expired_invites(
    local_owner: bool,
) -> Result<Vec<ExpiredInvites>> {
    let rows = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT d.operation_id,d.realm,o.staged_dispatch,i.service_id FROM asp_service_invite i
         JOIN asp_application_owner o ON o.operation_id=i.application_operation
         JOIN asp_application_dispatch d USING(operation_id)
         JOIN asp_application_plan p USING(operation_id)
         JOIN realm r ON r.name=d.realm
         JOIN realm_profile rp ON rp.realm=r.name AND rp.document=p.signed_profile
         JOIN realm_client_key k ON k.realm=r.name AND k.key_id=o.key_id AND k.revoked_at IS NULL
         JOIN realm_member m ON m.realm=k.realm AND m.member_id=k.member_id
         WHERE o.authorized=1 AND p.canceled=0 AND r.status='active' AND r.enabled=1
           AND (r.expires_at IS NULL OR r.expires_at > unixepoch())
           AND m.role='owner' AND m.status='active'
           AND i.used_by_key IS NULL AND i.revoked=0
           AND (i.code_hash IS NULL OR i.expires_at <= unixepoch())
           AND (json_extract(d.fingerprint,'$.owner_device_public_key') IS NULL)=?1
         ORDER BY i.expires_at,i.service_id LIMIT 128",
    )
    .bind(local_owner)
    .fetch_all(get_database().get_pool())
    .await?;
    let mut plans = BTreeMap::new();
    for (operation_id, app_id, dispatch, service_id) in rows {
        let plan = plans
            .entry(operation_id.clone())
            .or_insert_with(|| ExpiredInvites {
                app_id,
                managed_plan: ManagedApplicationPlan {
                    operation_id,
                    dispatch_sha256: body_sha256(dispatch.as_bytes()),
                    service_invites: BTreeMap::new(),
                },
                service_ids: Vec::new(),
            });
        plan.service_ids.push(service_id);
    }
    Ok(plans.into_values().collect())
}

pub(in crate::service::http::admin_api) async fn refresh_local(
    state: &AdminApiState,
) -> Result<()> {
    let admin = management(state)?;
    for mut expired in expired_invites(true).await? {
        let operation = expired
            .managed_plan
            .operation_id
            .parse()
            .map_err(|_| unavailable())?;
        let (signer_id, public_key) = signing_key(admin, &expired.app_id).await?;
        expired.managed_plan.service_invites = owner_codes(expired.service_ids);
        let mut request = admin.request(MembershipOp::AuthorizeManagedServices, &expired.app_id);
        request.managed_plan = Some(expired.managed_plan);
        let signed = admin
            .checked_request(&request, signer_id, &client_key_id(&public_key))
            .await?;
        // A cancellation or redemption can win between the query and the proof.
        if let Err(error) = authorize(state, operation, signed).await {
            tracing::debug!(%operation, status=?error.0, "Owner invitation refresh did not apply");
        }
    }
    Ok(())
}
