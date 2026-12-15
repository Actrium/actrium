use actr_protocol::realm_membership::{
    MembershipOp, MembershipRequest, body_sha256, client_key_id, invite_id, invite_secret_hash,
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use loran_asp::{
    protocol::{ServiceAdmission, ServiceAdmissionReceipt, Task},
    server::ServiceInviteAuthority,
};
use platform::{
    config::LoranConfig,
    realm::membership::{self, Limits, ManagedClientEnrollment},
    storage::db::get_database,
};
use signer::crypto::KeyEncryptor;
use sqlx::{Sqlite, Transaction};
use uuid::Uuid;

const VALID_SECONDS: i64 = 600;

pub(super) struct ManagedInvites {
    provider: String,
    limits: Limits,
    delivery: KeyEncryptor,
}

#[derive(sqlx::FromRow)]
struct Grant {
    package_ref: String,
    task_id: Option<String>,
    revision: Option<i64>,
    code_hash: Option<String>,
    code_delivery: Option<String>,
    expires_at: Option<i64>,
    used_by_key: Option<String>,
    active: bool,
    owner_active: bool,
    valid_profile: bool,
}

impl ManagedInvites {
    pub(super) fn new(config: &LoranConfig, provider: String) -> Result<Self> {
        Ok(Self {
            provider,
            limits: Limits::from(&config.realm),
            delivery: delivery_encryptor(config)?,
        })
    }
}

pub(crate) fn delivery_encryptor(config: &LoranConfig) -> Result<KeyEncryptor> {
    let key = body_sha256(
        format!(
            "loran/managed-service-invite/v1\0{}",
            config.loran_shared_key
        )
        .as_bytes(),
    );
    Ok(KeyEncryptor::from_kek(&key)?)
}

impl Grant {
    async fn load(tx: &mut Transaction<'_, Sqlite>, task: &Task) -> Result<Self> {
        let profile = task
            .deployment
            .realm_profile
            .as_deref()
            .context("missing signed App Profile")?;
        let grant: Self = sqlx::query_as(
            "SELECT i.package_ref, i.task_id, i.revision, i.code_hash, i.code_delivery,
                    i.expires_at, i.used_by_key,
                    r.status='active' AND r.enabled=1
                        AND (r.expires_at IS NULL OR r.expires_at > unixepoch()) AS active,
                    EXISTS(SELECT 1 FROM realm_client_key k
                           JOIN realm_member m ON m.realm=k.realm AND m.member_id=k.member_id
                           WHERE k.realm=d.realm AND k.key_id=o.key_id
                             AND k.revoked_at IS NULL AND m.role='owner' AND m.status='active') AS owner_active,
                    rp.document=p.signed_profile AS valid_profile
             FROM asp_service_invite i
             JOIN asp_application_owner o ON o.operation_id=i.application_operation
             JOIN asp_application_dispatch d ON d.operation_id=o.operation_id
             JOIN asp_application_plan p ON p.operation_id=o.operation_id
             JOIN realm r ON r.name=d.realm
             JOIN realm_profile rp ON rp.realm=d.realm
             WHERE i.service_id=?1 AND i.pool_id=?2 AND d.realm=?3
               AND o.authorized=1 AND p.canceled=0 AND i.revoked=0 AND p.signed_profile=?4",
        )
        .bind(task.service_id.to_string())
        .bind(task.pool_id.to_string())
        .bind(&task.deployment.realm)
        .bind(profile)
        .fetch_optional(&mut **tx)
        .await?
        .context("Service has no authorization for this task")?;
        ensure!(grant.active, "Application is inactive");
        Ok(grant)
    }

    fn matches(&self, task: &Task) -> bool {
        self.task_id.as_deref() == Some(task.operation_id.to_string().as_str())
            && self.revision == i64::try_from(task.revision).ok()
    }

    fn first_start_allowed(&self) -> Result<()> {
        ensure!(
            self.owner_active && self.valid_profile,
            "Service authorization is no longer current"
        );
        Ok(())
    }
}

#[async_trait::async_trait]
impl ServiceInviteAuthority for ManagedInvites {
    async fn offer(&self, task: &Task) -> Result<ServiceAdmission> {
        let mut tx = get_database()
            .get_pool()
            .begin_with("BEGIN IMMEDIATE")
            .await?;
        let grant = Grant::load(&mut tx, task).await?;
        if let Some(key_id) = grant.used_by_key {
            return Ok(ServiceAdmission::Joined {
                package_ref: grant.package_ref,
                key_id,
            });
        }
        grant.first_start_allowed()?;
        let now = Utc::now().timestamp();
        let Some(delivery) = grant.code_delivery.as_deref() else {
            return Ok(ServiceAdmission::AwaitingInvite);
        };
        let expires_at = grant.expires_at.unwrap_or(now + VALID_SECONDS);
        if expires_at <= now {
            sqlx::query("UPDATE asp_service_invite SET code_delivery=NULL WHERE service_id=?1")
                .bind(task.service_id.to_string())
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(ServiceAdmission::AwaitingInvite);
        }
        // Reserve the validity window when the dependency-ready task is first
        // offered. Only the Owner can replace an expired code.
        let code = self.delivery.decrypt(delivery)?;
        sqlx::query(
            "UPDATE asp_service_invite SET task_id=?2,revision=?3,expires_at=?4 WHERE service_id=?1",
        )
        .bind(task.service_id.to_string())
        .bind(task.operation_id.to_string())
        .bind(i64::try_from(task.revision)?)
        .bind(expires_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(ServiceAdmission::JoinRequired {
            package_ref: grant.package_ref,
            invite_id: invite_id(&code)?,
            service_invite: code,
            expires_at: membership::rfc3339(expires_at),
        })
    }

    async fn redeem(
        &self,
        task: &Task,
        proof: &MembershipRequest,
        manifest_digest: &[u8; 32],
    ) -> Result<ServiceAdmissionReceipt> {
        proof
            .check(&self.provider, Utc::now())
            .context("invalid Service proof window")?;
        ensure!(
            proof.op == MembershipOp::RedeemManagedServiceInvite
                && proof.realm == task.deployment.realm,
            "Service proof must match the assigned application"
        );
        let public_key = proof.verify_join().context("invalid Service signature")?;
        let code_hash =
            invite_secret_hash(proof.invite.as_deref().context("missing Service invite")?)
                .context("invalid Service invite")?;
        let mut tx = get_database()
            .get_pool()
            .begin_with("BEGIN IMMEDIATE")
            .await?;
        let grant = Grant::load(&mut tx, task).await?;
        ensure!(
            proof.managed_task.as_ref() == Some(&task.managed_scope(&grant.package_ref))
                && grant.matches(task)
                && grant.code_hash.as_deref() == Some(code_hash.as_str()),
            "Service invitation does not match the current task"
        );
        let key_id = client_key_id(&public_key);
        if let Some(registered) = grant.used_by_key {
            ensure!(
                registered == key_id,
                "Service invitation was already redeemed"
            );
            let active: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM realm_client_key k
                               JOIN realm_member m ON m.realm=k.realm AND m.member_id=k.member_id
                               WHERE k.realm=?1 AND k.key_id=?2 AND k.public_key=?3
                                 AND k.revoked_at IS NULL AND m.role='viewer' AND m.status='active')",
            )
            .bind(&proof.realm)
            .bind(&key_id)
            .bind(public_key.as_slice())
            .fetch_one(&mut *tx)
            .await?;
            ensure!(active, "Service key is no longer active");
        } else {
            grant.first_start_allowed()?;
            ensure!(
                grant
                    .expires_at
                    .is_some_and(|expires| expires > Utc::now().timestamp()),
                "Service invitation expired"
            );
            let artifact = &task.deployment.package.service;
            membership::redeem_managed_client(
                &mut tx,
                ManagedClientEnrollment {
                    realm: &proof.realm,
                    package_ref: Some(&grant.package_ref),
                    expected_sequence: task.deployment.profile_sequence,
                    expected_type: &artifact.actor_type,
                    expected_digest: &artifact.sha256,
                    manifest_digest,
                    public_key: &public_key,
                    limits: self.limits,
                },
            )
            .await?;
            sqlx::query(
                "UPDATE asp_service_invite SET used_by_key=?2,code_delivery=NULL WHERE service_id=?1",
            )
            .bind(task.service_id.to_string())
            .bind(&key_id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(ServiceAdmissionReceipt {
            app_id: proof.realm.clone(),
            package_ref: grant.package_ref,
            key_id,
        })
    }

    async fn revoke(&self, realm: &str, service: Uuid) -> Result<()> {
        let row: Option<(String, Option<String>)> = sqlx::query_as(
            "UPDATE asp_service_invite SET revoked=1,code_delivery=NULL
             WHERE service_id=?1 AND application_operation IN
                 (SELECT operation_id FROM asp_application_dispatch WHERE realm=?2)
             RETURNING package_ref,used_by_key",
        )
        .bind(service.to_string())
        .bind(realm)
        .fetch_optional(get_database().get_pool())
        .await?;
        if let Some((reference, Some(key))) = row {
            membership::revoke_managed_service_client(realm, Some(&reference), &key).await?;
        }
        Ok(())
    }
}
