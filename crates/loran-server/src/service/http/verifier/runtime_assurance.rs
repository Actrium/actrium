//! Read-only projection of a current confidential execution admission.
//! A hardware verdict does not decide the package's egress policy.
use super::*;
use actr_protocol::{
    app_profile::jcs,
    verifier::compute::{
        Binding, TICKET_DOMAIN,
        context::{Context as Execution, Purpose},
        execution::Grant,
        proofs::CurrentResult,
    },
};
use loran_asp::{protocol::accelerator::Owner, store::Service};
use platform::config::verifier::RuntimeAssuranceConfig;
use serde::Deserialize;
use serde_json::json;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use uuid::Uuid;

const PROJECTION_TTL_MS: u64 = 15_000;

pub(super) struct Source {
    realm: String,
    service_id: Uuid,
    hardware_profile: [u8; 32],
    ledger: SqlitePool,
    asp: SqlitePool,
}

#[derive(sqlx::FromRow)]
struct Record {
    instance: String,
    assignment: Vec<u8>,
    generation: i64,
    deadline: i64,
    id: Vec<u8>,
    expires: i64,
    projection: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Audit {
    context: [String; 24],
    grant: Grant,
}

#[derive(sqlx::FromRow)]
struct Placement {
    owner: String,
    issued_ms: i64,
    expires_ms: i64,
    document: String,
}

struct Current {
    admission: [u8; 16],
    subject: ActrStateRef,
    scope: [u8; 32],
    not_after_ms: u64,
    warnings: Vec<String>,
}

impl Source {
    pub(super) fn new(config: &RuntimeAssuranceConfig) -> anyhow::Result<Self> {
        let database = |path: &Path| -> anyhow::Result<SqlitePool> {
            anyhow::ensure!(
                path.is_absolute() && path.symlink_metadata()?.is_file(),
                "expected an existing runtime assurance database at an absolute path"
            );
            Ok(SqlitePoolOptions::new()
                .max_connections(2)
                .acquire_timeout(Duration::from_secs(2))
                .connect_lazy_with(
                    SqliteConnectOptions::new()
                        .filename(path)
                        .read_only(true)
                        .busy_timeout(Duration::from_secs(1)),
                ))
        };
        anyhow::ensure!(
            !config.service_id.is_nil() && config.realm.contains('@'),
            "invalid runtime assurance placement"
        );
        let hardware_profile = decode_digest(&config.hardware_profile_sha256)
            .filter(|digest| *digest != [0; 32])
            .ok_or_else(|| anyhow::anyhow!("missing approved hardware profile"))?;
        Ok(Self {
            realm: config.realm.clone(),
            service_id: config.service_id,
            hardware_profile,
            ledger: database(&config.ledger)?,
            asp: database(&config.asp_store)?,
        })
    }

    async fn read(
        &self,
        context: &Context,
        actor: &ActrId,
        identity: &Identity,
        now: u64,
    ) -> Result<Current> {
        let record = self.current_record(actor, now).await?;
        let placement = self.current_placement(&record, now).await?;
        let (execution, grant) =
            self.authenticate(context, actor, identity, &record, &placement, now)?;
        let visibility_ceiling = u64::try_from(placement.expires_ms).map_err(|_| Error::Invalid)?;
        Ok(Current {
            admission: grant.claims.id,
            scope: hash_json(
                "actrium/discovery-runtime-scope/1",
                json!([
                    execution.instance_id,
                    execution.service_id,
                    execution.deployment_revision,
                    execution.lease_generation,
                    hex::encode(execution.deployment_digest),
                    hex::encode(context.profile_sha256)
                ]),
            ),
            subject: execution.subject,
            not_after_ms: grant.claims.not_after_ms.min(visibility_ceiling),
            warnings: grant.assessment.warnings,
        })
    }

    async fn current_record(&self, actor: &ActrId, now: u64) -> Result<Record> {
        let records: Vec<Record> = sqlx::query_as(
            "SELECT l.instance, l.assignment, l.generation, l.deadline,
                    c.id, c.expires, a.projection
             FROM compute_v1_launch l
             JOIN compute_v1_scope s ON s.instance=l.instance AND s.scope='runtime-admission'
             JOIN compute_v1_challenge c ON c.result=s.result AND c.instance=l.instance
                 AND c.scope=s.scope
             JOIN compute_v1_receipt a ON a.id=c.id
             WHERE l.service=? AND l.retired=0 AND s.revoked=0 AND l.ready=c.id
                 AND c.consumed=1 AND length(a.projection)<=131072
                 AND json_extract(CAST(a.projection AS TEXT), '$.context[4]')=?
                 AND l.deadline>? AND c.expires>?
                 AND NOT EXISTS(SELECT 1 FROM compute_v1_launch newer
                     WHERE newer.service=l.service AND newer.generation>l.generation)
             LIMIT 2",
        )
        .bind(self.service_id.to_string())
        .bind(actor.to_string_repr())
        .bind(i64::try_from(now).map_err(|_| Error::Invalid)?)
        .bind(i64::try_from(now).map_err(|_| Error::Invalid)?)
        .fetch_all(&self.ledger)
        .await?;
        if records.len() != 1 {
            return Err(Error::Missing);
        }
        records.into_iter().next().ok_or(Error::Missing)
    }

    async fn current_placement(&self, record: &Record, now: u64) -> Result<Placement> {
        sqlx::query_as(
            "SELECT l.owner,l.issued_ms,l.expires_ms,s.document
             FROM accelerator_leases l JOIN services s ON s.id=?
             WHERE l.generation=? AND l.instance_id=? AND l.state='active'
               AND l.issued_ms<=? AND l.expires_ms>?
               AND NOT EXISTS(SELECT 1 FROM accelerator_leases newer
                   WHERE newer.pool_id=l.pool_id AND newer.slot=l.slot
                     AND newer.generation>l.generation)",
        )
        .bind(self.service_id.to_string())
        .bind(record.generation)
        .bind(&record.instance)
        .bind(i64::try_from(now).map_err(|_| Error::Invalid)?)
        .bind(i64::try_from(now).map_err(|_| Error::Invalid)?)
        .fetch_optional(&self.asp)
        .await?
        .ok_or(Error::Missing)
    }

    fn authenticate(
        &self,
        context: &Context,
        actor: &ActrId,
        identity: &Identity,
        row: &Record,
        placement: &Placement,
        now: u64,
    ) -> Result<(Execution, Grant)> {
        let audit: Audit = serde_json::from_value(
            actr_protocol::signed_json::parse(&row.projection).map_err(|_| Error::Invalid)?,
        )
        .map_err(|_| Error::Invalid)?;
        let execution = execution(&audit)?;
        let grant = audit.grant;
        let current = CurrentResult {
            id: row.id.as_slice().try_into().map_err(|_| Error::Invalid)?,
            revocation_generation: row.generation.try_into().map_err(|_| Error::Invalid)?,
            deadline_ms: row
                .expires
                .min(row.deadline)
                .try_into()
                .map_err(|_| Error::Invalid)?,
        };
        if now >= current.deadline_ms
            || i64::try_from(now).map_err(|_| Error::Invalid)? >= placement.expires_ms
        {
            return Err(Error::Expired);
        }
        let key = context.config.key().map_err(|_| Error::Trust)?;
        grant
            .receipt(&grant.signature_bytes().map_err(|_| Error::Invalid)?)
            .verify_default(&execution, &current, self.hardware_profile, &key, now)
            .map_err(|_| Error::Invalid)?;
        let claims = &grant.ticket["claims"];
        let ticket_signature = grant.ticket["signature"]
            .as_str()
            .and_then(|s| hex::decode(s).ok())
            .ok_or(Error::Invalid)?;
        check_proof(&key, jcs(claims).as_bytes(), &ticket_signature).map_err(|_| Error::Invalid)?;
        let context_commitment = Binding::parse(&audit.context)
            .map_err(|_| Error::Invalid)?
            .context;
        if claims["domain"] != TICKET_DOMAIN
            || claims["id"] != hex::encode(current.id)
            || claims["context"] != hex::encode(context_commitment)
            || claims["profile"] != hex::encode(context.profile_sha256)
            || execution.profile_sequence != context.profile.sequence
            || execution.realm != actor.realm
            || execution.subject.actr_id != actor.to_string_repr()
            || execution.subject.principal_id != principal_id(&actor.realm, &identity.member)
            || identity.public_key.as_deref().map(hash_bytes) != Some(execution.actr_key_digest)
            || execution.service_id != self.service_id
            || execution.instance_id.to_string() != row.instance
            || execution.lease_generation != current.revocation_generation
        {
            return Err(Error::Changed);
        }
        let owner: Owner = serde_json::from_str(&placement.owner).map_err(|_| Error::Invalid)?;
        let service: Service =
            serde_json::from_str(&placement.document).map_err(|_| Error::Invalid)?;
        let deployment = service.deployment.as_ref().ok_or(Error::Missing)?;
        let reference = deployment.package_ref.as_deref().ok_or(Error::Missing)?;
        let package = context
            .profile
            .selection
            .as_ref()
            .and_then(|selection| selection.packages.get(reference))
            .ok_or(Error::Missing)?;
        owner.validate().map_err(|_| Error::Invalid)?;
        // The historical ledger column is named assignment, but register()
        // stores the signed compute deployment digest there.
        if execution.deployment_digest.as_slice() != row.assignment
            || owner.service_id != self.service_id
            || owner.instance_id != execution.instance_id
            || owner.revision != execution.deployment_revision
            || owner.release_digest != execution.archive_digest
            || service.pool_id != Some(owner.pool_id)
            || placement.issued_ms > i64::try_from(now).map_err(|_| Error::Invalid)?
            || service.id != self.service_id
            || service.state != "running"
            || service.revision != owner.revision
            || service.actr_id.as_deref() != Some(execution.subject.actr_id.as_str())
            || deployment.realm != actor.realm
            || deployment.profile_sequence != execution.profile_sequence
            || deployment
                .realm_profile
                .as_deref()
                .map(|doc| hash_bytes(doc.as_bytes()))
                != Some(context.profile_sha256)
            || package.r#type != identity.kind.to_program_identity()
            || package.fixed_digest().and_then(decode_digest) != Some(execution.archive_digest)
        {
            return Err(Error::Changed);
        }
        Ok((execution, grant))
    }
}

fn execution(audit: &Audit) -> Result<Execution> {
    let f = &audit.context;
    let digest = |i: usize| decode_digest(&f[i]).ok_or(Error::Invalid);
    let number = |i: usize| f[i].parse::<u64>().map_err(|_| Error::Invalid);
    let uuid = |i: usize| Uuid::parse_str(&f[i]).map_err(|_| Error::Invalid);
    let claims = &audit.grant.ticket["claims"];
    let artifact = |name: &str| {
        claims[name]
            .as_str()
            .and_then(decode_digest)
            .ok_or(Error::Invalid)
    };
    let challenge = &audit.grant.challenge;
    if f[19] != "runtime-admission"
        || f[18] != "runtime-verifier"
        || challenge.peer_dh.is_some()
        || audit.grant.claims.id != challenge.id
    {
        return Err(Error::Invalid);
    }
    let execution = Execution {
        challenge_id: challenge.id,
        nonce: challenge.nonce,
        realm: f[3].clone(),
        subject: ActrStateRef {
            actr_id: f[4].clone(),
            principal_id: f[5].clone(),
            revision: number(6)?,
            actr_state_digest: digest(7)?.to_vec().into(),
        },
        actr_key_digest: digest(8)?,
        instance_id: uuid(9)?,
        service_id: uuid(10)?,
        deployment_revision: number(11)?,
        lease_generation: number(12)?,
        profile_sequence: number(13)?,
        policy_digest: digest(14)?,
        deployment_digest: digest(15)?,
        reference_digest: digest(16)?,
        launch_digest: digest(17)?,
        audience: f[18].clone(),
        purpose: Purpose::RuntimeAdmission,
        model_digest: artifact("model_digest")?,
        archive_digest: artifact("archive_digest")?,
        recipient_key_digest: digest(21)?,
        channel_digest: digest(22)?,
        expires_at_ms: challenge.expires_ms,
    };
    if execution.fields().map_err(|_| Error::Invalid)? != *f {
        return Err(Error::Invalid);
    }
    Ok(execution)
}

pub(super) async fn project(
    server: &Verifier,
    caller: &Caller,
    context: &Context,
    actor: &ActrId,
    identity: &Identity,
) -> Result<ActrAssurance> {
    let source = server
        .runtime_assurance
        .as_ref()
        .filter(|source| source.realm == actor.realm)
        .ok_or(Error::Missing)?;
    let now = now_ms();
    let current = source.read(context, actor, identity, now).await?;
    let mut findings = vec![
        Finding {
            code: "CONFIDENTIAL_RUNTIME_VERIFIED".into(),
            result: AssuranceResult::Unknown as i32,
            capability_id: None,
        },
        Finding {
            code: "CONFIDENTIAL_RUNTIME_SCOPE".into(),
            result: AssuranceResult::Unknown as i32,
            capability_id: Some(hex::encode(current.scope)),
        },
    ];
    findings.extend(current.warnings.into_iter().map(|code| Finding {
        code,
        result: AssuranceResult::Unknown as i32,
        capability_id: None,
    }));
    let claims = AssuranceClaims {
        layout_version: LAYOUT_VERSION,
        subject: Some(current.subject.clone()),
        policy_digest: context.policy.digest.to_vec().into(),
        result: AssuranceResult::Unknown as i32,
        findings,
        issued_at_ms: now,
        not_after_ms: current
            .not_after_ms
            .min(now.saturating_add(PROJECTION_TTL_MS)),
    };
    let signature = server
        .sign(
            &actor.realm,
            &context.config,
            &actr_assurance_input(&claims).map_err(|_| Error::Invalid)?,
        )
        .await?;
    let latest = {
        let mut tx = server.pool.begin().await?;
        let latest = server
            .context(&mut tx, caller, &claims.policy_digest)
            .await?;
        if latest.profile_sha256 != context.profile_sha256 {
            return Err(Error::Changed);
        }
        let registered = super::identity(&mut tx, actor)
            .await?
            .ok_or(Error::Missing)?;
        if registered.kind != identity.kind
            || registered.client != identity.client
            || registered.member != identity.member
            || registered.public_key != identity.public_key
        {
            return Err(Error::Changed);
        }
        if *actor != caller.id {
            super::query::authorize_target(
                &mut tx,
                super::query::selection_for_caller(&latest, caller)?,
                caller,
                actor,
                &registered,
            )
            .await?;
        }
        tx.commit().await?;
        source.read(&latest, actor, &registered, now_ms()).await?
    };
    if latest.admission != current.admission
        || latest.subject != current.subject
        || latest.scope != current.scope
        || latest.not_after_ms < claims.not_after_ms
        || now_ms() >= claims.not_after_ms
    {
        return Err(Error::Changed);
    }
    Ok(ActrAssurance {
        claims: Some(claims),
        signature: signature.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn fixture() -> anyhow::Result<(Source, ActrId)> {
        let ledger = SqlitePool::connect("sqlite::memory:").await?;
        let asp = SqlitePool::connect("sqlite::memory:").await?;
        let service_id = Uuid::from_u128(1);
        let actor = canonical_actr_id("1.demo@example.test").map_err(anyhow::Error::msg)?;
        sqlx::raw_sql(
            "CREATE TABLE compute_v1_launch (instance TEXT, service TEXT, assignment BLOB,
                 generation INTEGER, deadline INTEGER, retired INTEGER, ready BLOB);
             CREATE TABLE compute_v1_scope (instance TEXT, scope TEXT, result BLOB, revoked INTEGER);
             CREATE TABLE compute_v1_challenge (id BLOB, result BLOB, instance TEXT,
                 scope TEXT, expires INTEGER, consumed INTEGER);
             CREATE TABLE compute_v1_receipt (id BLOB, projection BLOB);
             INSERT INTO compute_v1_scope VALUES ('first','runtime-admission',X'01',0);
             INSERT INTO compute_v1_challenge VALUES (X'01',X'01','first','runtime-admission',300,1);",
        )
        .execute(&ledger)
        .await?;
        sqlx::query("INSERT INTO compute_v1_launch VALUES ('first',?,X'01',7,400,0,X'01')")
            .bind(service_id.to_string())
            .execute(&ledger)
            .await?;
        sqlx::query("INSERT INTO compute_v1_receipt VALUES (X'01',?)")
            .bind(
                json!({"context":["","","","",actor.to_string_repr()]})
                    .to_string()
                    .into_bytes(),
            )
            .execute(&ledger)
            .await?;
        sqlx::raw_sql(
            "CREATE TABLE services (id TEXT, document TEXT);
             CREATE TABLE accelerator_leases (generation INTEGER, pool_id TEXT, slot INTEGER,
                 instance_id TEXT, owner TEXT, issued_ms INTEGER, expires_ms INTEGER, state TEXT);
             INSERT INTO accelerator_leases VALUES (7,'pool',0,'first','{}',50,200,'active');",
        )
        .execute(&asp)
        .await?;
        sqlx::query("INSERT INTO services VALUES (?, '{}')")
            .bind(service_id.to_string())
            .execute(&asp)
            .await?;
        Ok((
            Source {
                realm: actor.realm.clone(),
                service_id,
                hardware_profile: [1; 32],
                ledger,
                asp,
            },
            actor,
        ))
    }

    #[tokio::test]
    async fn compute_and_gpu_deadlines_are_exclusive() -> anyhow::Result<()> {
        let (source, actor) = fixture().await?;
        let record = source.current_record(&actor, 199).await.unwrap();
        assert!(source.current_placement(&record, 199).await.is_ok());
        assert!(source.current_placement(&record, 200).await.is_err());
        assert!(source.current_record(&actor, 299).await.is_ok());
        assert!(source.current_record(&actor, 300).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn revoked_compute_or_fenced_gpu_cannot_project() -> anyhow::Result<()> {
        let (source, actor) = fixture().await?;
        let record = source.current_record(&actor, 100).await.unwrap();
        sqlx::query("UPDATE accelerator_leases SET state='fenced' WHERE generation=7")
            .execute(&source.asp)
            .await?;
        assert!(source.current_placement(&record, 100).await.is_err());
        sqlx::query("UPDATE compute_v1_scope SET revoked=1 WHERE instance='first'")
            .execute(&source.ledger)
            .await?;
        assert!(source.current_record(&actor, 100).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn replacing_instance_fences_even_a_retained_old_receipt() -> anyhow::Result<()> {
        let (source, actor) = fixture().await?;
        let record = source.current_record(&actor, 100).await.unwrap();
        sqlx::query("INSERT INTO compute_v1_launch VALUES ('replacement',?,X'02',8,400,0,NULL)")
            .bind(source.service_id.to_string())
            .execute(&source.ledger)
            .await?;
        sqlx::query(
            "INSERT INTO accelerator_leases VALUES (8,'pool',0,'replacement','{}',90,200,'active')",
        )
        .execute(&source.asp)
        .await?;
        assert!(source.current_record(&actor, 100).await.is_err());
        assert!(source.current_placement(&record, 100).await.is_err());
        Ok(())
    }
}
