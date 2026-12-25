//! Durable authorization state for attested launches.
//!
//! The verifier supplies freshly authenticated Context values, a digest of
//! the requesting principal and trusted Unix milliseconds. No appraisal,
//! identity lookup or signing call may hold a ledger transaction open.
//! Store only launch identifiers, counters, times and commitments.

use super::release_baseline::Audit as ReleaseBaselineAudit;
use actr_protocol::verifier::{
    compute::{
        Binding,
        context::Context,
        proofs::{CurrentResult, ResultClaims},
    },
    hash_bytes, hash_json,
};
use anyhow::{Context as _, Result, ensure};
use loran_asp::{protocol::accelerator::Lease, store::runtime_projection};
use serde_json::json;
use sqlx::{Acquire, SqliteConnection, SqlitePool};
use std::time::Instant;
use uuid::Uuid;

type Id = [u8; 16];
type Digest = [u8; 32];
const RUNTIME: &str = "runtime-admission";

// These read-only projections deliberately do not hold a transaction across
// databases or signing. Callers must re-read authoritative state before use.
#[derive(sqlx::FromRow)]
pub(in super::super) struct RuntimeProjection {
    pub(in super::super) instance: String,
    pub(in super::super) assignment: Vec<u8>,
    pub(in super::super) generation: i64,
    pub(in super::super) id: Vec<u8>,
    pub(in super::super) projection: Vec<u8>,
}

pub(in super::super) async fn historically_targets(
    pool: &SqlitePool,
    service: String,
    actor: String,
) -> std::result::Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM compute_v1_launch l
             JOIN compute_v1_challenge c ON c.instance=l.instance
             JOIN compute_v1_receipt r ON r.id=c.id
             WHERE l.service=? AND json_extract(CAST(r.projection AS TEXT), '$.context[4]')=?)",
    )
    .bind(service)
    .bind(actor)
    .fetch_one(pool)
    .await
}

pub(in super::super) async fn baseline_audit(
    pool: &SqlitePool,
    id: &[u8],
) -> std::result::Result<Option<(Vec<u8>, Vec<u8>)>, sqlx::Error> {
    let present: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='compute_v1_release_baseline_audit')",
    )
    .fetch_one(pool)
    .await?;
    if !present {
        return Ok(None);
    }
    sqlx::query_as(
        "SELECT commitment, hardware_findings FROM compute_v1_release_baseline_audit WHERE result=?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub(in super::super) async fn current_runtime(
    pool: &SqlitePool,
    service: String,
    actor: String,
    now: i64,
) -> std::result::Result<Vec<RuntimeProjection>, sqlx::Error> {
    sqlx::query_as(
        "SELECT l.instance, l.assignment, l.generation, c.id, a.projection
             FROM compute_v1_launch l
             JOIN compute_v1_scope s ON s.instance=l.instance AND s.scope='runtime-admission'
             JOIN compute_v1_challenge c ON c.result=s.result AND c.instance=l.instance
                 AND c.scope=s.scope
             JOIN compute_v1_receipt a ON a.id=c.id
             JOIN accelerator_leases g ON g.generation=l.generation AND g.instance_id=l.instance
             WHERE l.service=? AND l.retired=0 AND s.revoked=0 AND l.ready=c.id
                 AND c.consumed=1 AND length(a.projection)<=131072
                 AND json_extract(CAST(a.projection AS TEXT), '$.context[4]')=?
                 AND g.state='active' AND g.issued_ms<=?
                 AND NOT EXISTS(SELECT 1 FROM compute_v1_launch newer
                     WHERE newer.service=l.service AND newer.generation>l.generation)
             LIMIT 2",
    )
    .bind(service)
    .bind(actor)
    .bind(now)
    .fetch_all(pool)
    .await
}

#[derive(Clone)]
pub(super) struct Ledger(SqlitePool, Option<Uuid>);

/// Consumed before invoking the appraiser. Dropping this token, including on
/// cancellation or restart, never makes the original challenge reusable.
pub(super) struct Pending {
    challenge: Id,
    caller: Digest,
    context: Digest,
}

pub(super) struct SignedAdmission<'a> {
    pub(super) claims: &'a ResultClaims,
    pub(super) baseline: Option<&'a ReleaseBaselineAudit>,
    pub(super) receipt: &'a [u8],
}

struct Keys {
    instance: String,
    facts: Digest,
    scope: String,
    endpoint: Digest,
    context: Digest,
}

impl Keys {
    fn new(ctx: &Context) -> Result<Self> {
        let fields = ctx.fields().map_err(anyhow::Error::msg)?;
        // The stable slice includes the authenticated Realm, registered Actr
        // and key, state, service, assignment, profile, lease and launch.
        let facts = hash_json(
            "actrium/ledger-launch/1",
            json!([
                &fields[3..18],
                hex::encode(ctx.model_digest),
                hex::encode(ctx.archive_digest)
            ]),
        );
        let scope = RUNTIME.to_owned();
        let endpoint = hash_json("actrium/ledger-endpoint/1", json!(&fields[18..23]));
        let context = Binding::parse(&fields).map_err(anyhow::Error::msg)?.context;
        Ok(Self {
            instance: ctx.instance_id.to_string(),
            facts,
            scope,
            endpoint,
            context,
        })
    }
}

#[derive(sqlx::FromRow)]
struct Head {
    endpoint: Vec<u8>,
    caller: Vec<u8>,
    latest: Vec<u8>,
    result: Option<Vec<u8>>,
    revoked: bool,
}

#[derive(sqlx::FromRow)]
struct Grant {
    id: Vec<u8>,
    issued: i64,
    generation: i64,
}

impl Grant {
    fn id(&self) -> Result<Id> {
        Ok(self.id.as_slice().try_into()?)
    }

    fn live(&self, now: i64) -> Result<()> {
        ensure!(self.issued <= now, "inactive compute grant");
        Ok(())
    }
}

fn integer(n: u64) -> Result<i64> {
    Ok(n.try_into()?)
}

// Waiting for a pooled connection or a SQLite writer consumes validity.
// Use the verifier's sampled time for the persistent rollback watermark,
// and a monotonic lower bound on the time at execution for deadline checks.
fn at_execution(sampled: i64, start: Instant) -> Result<i64> {
    sampled
        .checked_add(start.elapsed().as_millis().try_into()?)
        .context("ledger clock overflow")
}

impl Ledger {
    #[cfg(test)]
    pub(super) async fn open(pool: SqlitePool) -> Result<Self> {
        Self::initialize(pool, None).await
    }

    pub(super) async fn open_authority(pool: SqlitePool, asp_pool: Uuid) -> Result<Self> {
        ensure!(!asp_pool.is_nil(), "missing admission pool");
        Self::initialize(pool, Some(asp_pool)).await
    }

    async fn initialize(pool: SqlitePool, authority: Option<Uuid>) -> Result<Self> {
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS compute_v1_launch (
                instance TEXT PRIMARY KEY NOT NULL, service TEXT NOT NULL,
                assignment BLOB NOT NULL, generation INTEGER NOT NULL, facts BLOB NOT NULL,
                observed INTEGER NOT NULL,
                retired INTEGER NOT NULL DEFAULT 0, ready BLOB,
                UNIQUE(service, generation)
            );
            CREATE TABLE IF NOT EXISTS compute_v1_challenge (
                id BLOB PRIMARY KEY NOT NULL, nonce_hash BLOB UNIQUE NOT NULL,
                instance TEXT NOT NULL REFERENCES compute_v1_launch(instance),
                scope TEXT NOT NULL, context BLOB NOT NULL, caller BLOB NOT NULL,
                created INTEGER NOT NULL, deadline INTEGER NOT NULL,
                consumed INTEGER NOT NULL DEFAULT 0, parent BLOB,
                result BLOB UNIQUE, issued INTEGER, generation INTEGER,
                evidence BLOB UNIQUE, assessment BLOB
            );
            CREATE TABLE IF NOT EXISTS compute_v1_scope (
                instance TEXT NOT NULL REFERENCES compute_v1_launch(instance),
                scope TEXT NOT NULL, endpoint BLOB NOT NULL, caller BLOB NOT NULL,
                latest BLOB NOT NULL REFERENCES compute_v1_challenge(id),
                result BLOB REFERENCES compute_v1_challenge(result),
                revoked INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(instance,scope)
            );
            CREATE TABLE IF NOT EXISTS compute_v1_receipt (
                id BLOB PRIMARY KEY NOT NULL, projection BLOB NOT NULL
            );
            CREATE TABLE IF NOT EXISTS compute_v1_release_baseline_audit (
                result BLOB PRIMARY KEY NOT NULL REFERENCES compute_v1_challenge(result),
                version TEXT NOT NULL, statement BLOB NOT NULL, manifest BLOB NOT NULL,
                revision INTEGER NOT NULL, expires INTEGER NOT NULL, commitment BLOB NOT NULL,
                hardware_findings BLOB NOT NULL
            );",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Self(pool, authority))
    }

    /// Called only for an authoritative ASP assignment. A new generation
    /// fences all earlier instances for the Service, including pending work.
    pub(super) async fn register(&self, ctx: &Context, now_ms: u64) -> Result<()> {
        let keys = Keys::new(ctx)?;
        let now = integer(now_ms)?;
        ensure!(now > 0, "invalid launch timestamp");
        let start = Instant::now();
        let mut tx = self.0.begin_with("BEGIN IMMEDIATE").await?;
        let execution_time = at_execution(now, start)?;
        if let Some(pool) = self.1 {
            runtime_projection::admission_slot(&mut tx, pool, ctx, execution_time).await?;
        }
        let service = ctx.service_id.to_string();
        let generation = integer(ctx.lease_generation)?;
        let last: Option<(i64, i64)> = sqlx::query_as(
            "SELECT generation,observed FROM compute_v1_launch WHERE service=?
             ORDER BY generation DESC LIMIT 1",
        )
        .bind(&service)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((prior, observed)) = last {
            ensure!(
                generation >= prior && now >= observed,
                "stale launch generation"
            );
            if generation == prior {
                let matched = sqlx::query(
                    "UPDATE compute_v1_launch SET observed=?
                     WHERE instance=? AND service=? AND generation=? AND facts=?
                     AND retired=0",
                )
                .bind(now)
                .bind(keys.instance)
                .bind(service)
                .bind(generation)
                .bind(keys.facts.as_slice())
                .execute(&mut *tx)
                .await?;
                ensure!(matched.rows_affected() == 1, "conflicting registration");
                tx.commit().await?;
                return Ok(());
            }
            sqlx::query(
                "UPDATE compute_v1_launch SET retired=1,ready=NULL WHERE service=? AND retired=0",
            )
            .bind(&service)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO compute_v1_launch
                (instance,service,assignment,generation,facts,observed)
             VALUES(?,?,?,?,?,?)",
        )
        .bind(keys.instance)
        .bind(service)
        .bind(ctx.deployment_digest.as_slice())
        .bind(generation)
        .bind(keys.facts.as_slice())
        .bind(now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Retain attempted consumption and the launch's trusted time high-water
    /// mark even if subsequent validation fails. The operation itself uses a
    /// savepoint so a failed publication cannot partially advance a pointer.
    async fn checked<T>(
        &self,
        ctx: &Context,
        now_ms: u64,
        consume: bool,
        op: impl AsyncFnOnce(&mut SqliteConnection, &Keys, i64) -> Result<T>,
    ) -> Result<T> {
        let start = Instant::now();
        let mut tx = self.0.begin_with("BEGIN IMMEDIATE").await?;
        if consume {
            let row =
                sqlx::query("UPDATE compute_v1_challenge SET consumed=1 WHERE id=? AND consumed=0")
                    .bind(ctx.challenge_id.as_slice())
                    .execute(&mut *tx)
                    .await?;
            ensure!(row.rows_affected() == 1, "unknown or consumed challenge");
        }
        let result = async {
            let sampled = integer(now_ms)?;
            let keys = Keys::new(ctx)?;
            let updated = sqlx::query(
                "UPDATE compute_v1_launch SET observed=?
                 WHERE instance=? AND facts=? AND retired=0 AND observed<=?",
            )
            .bind(sampled)
            .bind(&keys.instance)
            .bind(keys.facts.as_slice())
            .bind(sampled)
            .execute(&mut *tx)
            .await?;
            ensure!(updated.rows_affected() == 1, "inactive or changed launch");
            let mut changes = tx.begin().await?;
            let now = at_execution(sampled, start)?;
            if let Some(pool) = self.1 {
                runtime_projection::admission_slot(&mut changes, pool, ctx, now).await?;
            }
            let output = op(&mut changes, &keys, now).await;
            if output.is_ok() {
                changes.commit().await?;
            } else {
                changes.rollback().await?;
            }
            output
        }
        .await;
        tx.commit().await?;
        result
    }

    /// Verify the launch and its active accelerator slot without modifying deadlines.
    pub(super) async fn heartbeat(&self, ctx: &Context, now_ms: u64) -> Result<()> {
        self.checked(ctx, now_ms, false, async |_, _, _| Ok(()))
            .await
    }

    async fn head(db: &mut SqliteConnection, k: &Keys) -> Result<Option<Head>> {
        let h = sqlx::query_as::<_, Head>(
            "SELECT endpoint,caller,latest,result,revoked FROM compute_v1_scope
             WHERE instance=? AND scope=?",
        )
        .bind(&k.instance)
        .bind(&k.scope)
        .fetch_optional(db)
        .await?;
        if let Some(h) = &h {
            ensure!(
                !h.revoked && h.endpoint == k.endpoint,
                "revoked or substituted channel"
            );
        }
        Ok(h)
    }

    async fn grant(db: &mut SqliteConnection, id: &[u8], now: i64) -> Result<Grant> {
        let grant = sqlx::query_as::<_, Grant>(
            "SELECT result AS id,issued,generation
             FROM compute_v1_challenge WHERE result=? AND parent IS NULL",
        )
        .bind(id)
        .fetch_one(db)
        .await?;
        grant.live(now)?;
        Ok(grant)
    }

    /// Only the trusted launcher may report successful verification and
    /// publication of the model already bound in the admission's launch facts.
    pub(super) async fn mark_ready(
        &self,
        ctx: &Context,
        admission_id: Id,
        now_ms: u64,
    ) -> Result<()> {
        self.checked(ctx, now_ms, false, async |db, k, now| {
            let h = Self::head(db, k).await?.context("admission missing")?;
            ensure!(
                h.result.as_deref() == Some(admission_id.as_slice()),
                "wrong admission"
            );
            Self::grant(db, &admission_id, now).await?;
            sqlx::query("UPDATE compute_v1_launch SET ready=? WHERE instance=?")
                .bind(admission_id.as_slice())
                .bind(&k.instance)
                .execute(db)
                .await?;
            Ok(())
        })
        .await
    }

    pub(super) async fn issue(&self, ctx: &Context, caller: Digest, now_ms: u64) -> Result<()> {
        self.checked(ctx, now_ms, false, async |db, k, now| {
            let deadline = integer(ctx.expires_at_ms)?;
            ensure!(
                caller != [0; 32]
                    && ctx.challenge_id != [0; 16]
                    && deadline > now
                    && deadline - now <= 120_000,
                "invalid challenge"
            );
            let old = Self::head(db, k).await?;
            if let Some(old) = &old {
                ensure!(old.caller == caller, "different scope owner");
                ensure!(
                    old.result.is_none(),
                    "startup-once admission cannot be renewed"
                );
            }
            sqlx::query(
                "INSERT INTO compute_v1_challenge
                (id,nonce_hash,instance,scope,context,caller,created,deadline,parent)
                VALUES(?,?,?,?,?,?,?,?,NULL)",
            )
            .bind(ctx.challenge_id.as_slice())
            .bind(hash_bytes(&ctx.nonce).to_vec())
            .bind(&k.instance)
            .bind(&k.scope)
            .bind(k.context.as_slice())
            .bind(caller.as_slice())
            .bind(integer(now_ms)?)
            .bind(deadline)
            .execute(&mut *db)
            .await?;
            sqlx::query(
                "INSERT INTO compute_v1_scope(instance,scope,endpoint,caller,latest)
                VALUES(?,?,?,?,?) ON CONFLICT(instance,scope) DO UPDATE SET latest=excluded.latest",
            )
            .bind(&k.instance)
            .bind(&k.scope)
            .bind(k.endpoint.as_slice())
            .bind(caller.as_slice())
            .bind(ctx.challenge_id.as_slice())
            .execute(db)
            .await?;
            Ok(())
        })
        .await
    }

    /// A known challenge is burned even if the submitted context, caller or
    /// nonce is wrong. Authentication of the transport precedes this step.
    pub(super) async fn consume(
        &self,
        ctx: &Context,
        caller: Digest,
        now_ms: u64,
    ) -> Result<Pending> {
        self.checked(ctx, now_ms, true, async |db, k, now| {
            let matched: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM compute_v1_challenge
                 WHERE id=? AND context=? AND caller=? AND deadline>?)",
            )
            .bind(ctx.challenge_id.as_slice())
            .bind(k.context.as_slice())
            .bind(caller.as_slice())
            .bind(now)
            .fetch_one(&mut *db)
            .await?;
            ensure!(matched, "wrong challenge owner or binding");
            let pending = Pending {
                challenge: ctx.challenge_id,
                caller,
                context: k.context,
            };
            Self::validate(db, k, now, &pending, ctx).await?;
            Ok(pending)
        })
        .await
    }

    async fn validate(
        db: &mut SqliteConnection,
        k: &Keys,
        now: i64,
        p: &Pending,
        ctx: &Context,
    ) -> Result<i64> {
        ensure!(
            ctx.challenge_id == p.challenge && k.context == p.context,
            "different challenge"
        );
        let h = Self::head(db, k).await?.context("unknown channel")?;
        ensure!(
            h.caller == p.caller && h.latest == p.challenge && h.result.is_none(),
            "newer challenge or grant"
        );
        let created: i64 = sqlx::query_scalar(
            "SELECT created FROM compute_v1_challenge
             WHERE id=? AND consumed=1 AND result IS NULL AND deadline>? AND caller=? AND context=?
               AND parent IS NULL",
        )
        .bind(p.challenge.as_slice())
        .bind(now)
        .bind(p.caller.as_slice())
        .bind(p.context.as_slice())
        .fetch_optional(&mut *db)
        .await?
        .context("expired or changed challenge")?;
        Ok(created)
    }

    /// Check again after appraisal, before sending anything to the Signer.
    pub(super) async fn recheck(&self, p: &Pending, ctx: &Context, now_ms: u64) -> Result<()> {
        self.checked(ctx, now_ms, false, async |db, k, now| {
            Self::validate(db, k, now, p, ctx).await?;
            Ok(())
        })
        .await
    }

    /// The caller must verify the returned Realm signature over these exact
    /// claims and the assessment first.
    #[cfg(test)]
    pub(super) async fn commit(
        &self,
        p: Pending,
        ctx: &Context,
        claims: &ResultClaims,
        now_ms: u64,
        release_baseline: Option<&ReleaseBaselineAudit>,
        receipt: &[u8],
    ) -> Result<()> {
        self.publish(
            p,
            ctx,
            now_ms,
            SignedAdmission {
                claims,
                baseline: release_baseline,
                receipt,
            },
            None,
        )
        .await
    }

    pub(super) async fn commit_authority(
        &self,
        p: Pending,
        ctx: &Context,
        now_ms: u64,
        result: SignedAdmission<'_>,
        prior: Lease,
    ) -> Result<()> {
        ensure!(
            self.1 == Some(prior.owner.pool_id)
                && prior.owner.service_id == ctx.service_id
                && prior.owner.instance_id == ctx.instance_id
                && prior.owner.revision == ctx.deployment_revision
                && prior.owner.release_digest == ctx.archive_digest
                && prior.generation == ctx.lease_generation,
            "admission does not match the accelerator assignment"
        );
        self.publish(p, ctx, now_ms, result, Some(prior)).await
    }

    async fn publish(
        &self,
        p: Pending,
        ctx: &Context,
        now_ms: u64,
        result: SignedAdmission<'_>,
        prior: Option<Lease>,
    ) -> Result<()> {
        self.checked(ctx, now_ms, false, async |db, k, now| {
            let created = Self::validate(db, k, now, &p, ctx).await?;
            let claims = result.claims;
            claims.signing_input(ctx).map_err(anyhow::Error::msg)?;
            let issued = integer(claims.issued_at_ms)?;
            let generation = integer(claims.revocation_generation)?;
            if let Some(prior) = prior {
                runtime_projection::record_admission(db, prior, claims.issued_at_ms, now).await?;
            }
            ensure!(
                claims.id == p.challenge
                    && claims.revocation_generation == ctx.lease_generation
                    && created <= issued
                    && issued <= now,
                "result outside authorization window"
            );
            let updated = sqlx::query(
                "UPDATE compute_v1_challenge SET result=?, issued=?,
                     generation=?, evidence=?, assessment=?
                 WHERE id=? AND consumed=1 AND result IS NULL",
            )
            .bind(claims.id.as_slice())
            .bind(issued)
            .bind(generation)
            .bind(claims.evidence_digest.as_slice())
            .bind(claims.assessment_digest.as_slice())
            .bind(p.challenge.as_slice())
            .execute(&mut *db)
            .await?;
            ensure!(updated.rows_affected() == 1, "challenge already committed");
            let changed = sqlx::query(
                "UPDATE compute_v1_scope SET result=?
                WHERE instance=? AND scope=? AND latest=? AND result IS NULL AND revoked=0",
            )
            .bind(claims.id.as_slice())
            .bind(&k.instance)
            .bind(&k.scope)
            .bind(p.challenge.as_slice())
            .execute(&mut *db)
            .await?;
            ensure!(changed.rows_affected() == 1, "lost publication race");
            sqlx::query("INSERT INTO compute_v1_receipt(id,projection) VALUES(?,?)")
                .bind(claims.id.as_slice())
                .bind(result.receipt)
                .execute(&mut *db)
                .await
                .context("runtime admission receipt persistence failed")?;
            if let Some(audit) = result.baseline {
                ensure!(
                    audit.assessment_digest == claims.assessment_digest
                        && audit.expires_ms > u64::try_from(now)?
                        && audit.expires_ms
                            <= u64::try_from(now)?
                                .saturating_add(super::release_baseline::MAX_STATUS_TTL_MS),
                    "release baseline does not match the grant"
                );
                sqlx::query(
                    "INSERT INTO compute_v1_release_baseline_audit
                     (result,version,statement,manifest,revision,expires,commitment,hardware_findings)
                     VALUES(?,?,?,?,?,?,?,?)",
                )
                .bind(claims.id.as_slice())
                .bind(&audit.version)
                .bind(audit.statement_sha256.as_slice())
                .bind(audit.provision_trust_sha256.as_slice())
                .bind(integer(audit.revision)?)
                .bind(integer(audit.expires_ms)?)
                .bind(audit.commitment.as_slice())
                .bind(audit.hardware_findings.as_slice())
                .execute(&mut *db)
                .await?;
            }
            // Launch readiness must be explicitly confirmed after admission commits.
            sqlx::query("UPDATE compute_v1_launch SET ready=NULL WHERE instance=?")
                .bind(&k.instance)
                .execute(db)
                .await?;
            Ok(())
        })
        .await
    }

    pub(super) async fn current(&self, ctx: &Context, now_ms: u64) -> Result<CurrentResult> {
        self.checked(ctx, now_ms, false, async |db, k, now| {
            let h = Self::head(db, k).await?.context("unknown channel")?;
            Self::live_result(db, &h, now).await
        })
        .await
    }

    /// Recover a committed grant under a freshly authenticated request. A
    /// consumed challenge is never appraised or signed again.
    pub(super) async fn recover_receipt(
        &self,
        ctx: &Context,
        caller: Digest,
        now_ms: u64,
    ) -> Result<(CurrentResult, Vec<u8>)> {
        self.checked(ctx, now_ms, false, async |db, k, now| {
            let head = Self::head(db, k).await?.context("unknown channel")?;
            ensure!(
                head.caller == caller
                    && head.result.as_deref() == Some(ctx.challenge_id.as_slice()),
                "receipt no longer current for this caller"
            );
            let current = Self::live_result(db, &head, now).await?;
            let projection = sqlx::query_scalar(
                "SELECT projection FROM compute_v1_receipt
                 WHERE id=? AND length(projection)<=131072",
            )
            .bind(current.id.as_slice())
            .fetch_one(db)
            .await?;
            Ok((current, projection))
        })
        .await
    }

    async fn live_result(
        db: &mut SqliteConnection,
        head: &Head,
        now: i64,
    ) -> Result<CurrentResult> {
        let g = Self::grant(db, head.result.as_deref().context("no active grant")?, now).await?;
        Ok(CurrentResult {
            id: g.id()?,
            revocation_generation: g.generation.try_into()?,
        })
    }

    pub(super) async fn invalidate(&self, ctx: &Context, now_ms: u64) -> Result<()> {
        let keys = Keys::new(ctx)?;
        let now = integer(now_ms)?;
        let mut tx = self.0.begin_with("BEGIN IMMEDIATE").await?;
        let changed = sqlx::query(
            "UPDATE compute_v1_launch SET retired=1,ready=NULL,observed=max(observed,?)
            WHERE instance=? AND facts=?",
        )
        .bind(now)
        .bind(keys.instance)
        .bind(keys.facts.as_slice())
        .execute(&mut *tx)
        .await?;
        ensure!(changed.rows_affected() == 1, "unknown or mismatched launch");
        if let Some(pool) = self.1 {
            runtime_projection::fence_admission_slot(&mut tx, pool, ctx, now).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use actr_protocol::verifier::{ActrStateRef, compute::context::Purpose, principal_id};
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use uuid::Uuid;

    const CALLER: Digest = [99; 32];

    async fn open(file: &tempfile::NamedTempFile) -> Ledger {
        let opts = SqliteConnectOptions::new()
            .filename(file.path())
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(opts)
            .await
            .unwrap();
        Ledger::open(pool).await.unwrap()
    }

    fn launch() -> Context {
        let realm = "k7m2q9xh@demo.example";
        Context {
            challenge_id: [1; 16],
            nonce: [2; 32],
            realm: realm.into(),
            subject: ActrStateRef {
                actr_id: format!("2af01.{realm}"),
                principal_id: principal_id(realm, "alice"),
                revision: 12,
                actr_state_digest: vec![3; 32].into(),
            },
            actr_key_digest: [4; 32],
            instance_id: Uuid::new_v4(),
            service_id: Uuid::new_v4(),
            deployment_revision: 17,
            lease_generation: 8,
            profile_sequence: 5,
            policy_digest: [5; 32],
            deployment_digest: [6; 32],
            reference_digest: [7; 32],
            launch_digest: [8; 32],
            audience: "launcher.test".into(),
            purpose: Purpose::RuntimeAdmission,
            model_digest: [9; 32],
            archive_digest: [10; 32],
            recipient_key_digest: [11; 32],
            channel_digest: [12; 32],
            expires_at_ms: 10_000,
        }
    }

    fn next(ctx: &Context, n: u8) -> Context {
        Context {
            challenge_id: [n; 16],
            nonce: [n; 32],
            ..ctx.clone()
        }
    }

    fn claims(ctx: &Context, now: u64) -> ResultClaims {
        ResultClaims {
            id: ctx.challenge_id,
            revocation_generation: ctx.lease_generation,
            issued_at_ms: now,
            evidence_digest: hash_bytes(&ctx.nonce),
            assessment_digest: [41; 32],
        }
    }

    async fn pending(db: &Ledger, ctx: &Context, now: u64) -> Pending {
        db.issue(ctx, CALLER, now).await.unwrap();
        let p = db.consume(ctx, CALLER, now).await.unwrap();
        db.recheck(&p, ctx, now).await.unwrap();
        p
    }

    async fn grant(db: &Ledger, ctx: &Context, now: u64) {
        let p = pending(db, ctx, now).await;
        db.commit(p, ctx, &claims(ctx, now), now, None, b"{}")
            .await
            .unwrap();
    }

    async fn ready(db: &Ledger, ctx: &Context) {
        db.register(ctx, 100).await.unwrap();
        grant(db, ctx, 110).await;
        db.mark_ready(ctx, ctx.challenge_id, 115).await.unwrap();
    }

    #[tokio::test]
    async fn invalid_attempts_burn_challenges_and_restarts_preserve_tombstones() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let db = open(&file).await;
        let c = launch();
        db.register(&c, 100).await.unwrap();
        db.register(&c, 100).await.unwrap();
        for i in 3..=7 {
            let context = next(&c, i);
            db.issue(&context, CALLER, 102).await.unwrap();
            let mut bad = context.clone();
            let mut actor = CALLER;
            match i {
                3 => actor[0] ^= 1,
                4 => bad.nonce[0] ^= 1,
                5 => bad.expires_at_ms += 1,
                6 => bad.channel_digest[1] ^= 1,
                _ => bad.subject.actr_id.clear(),
            }
            assert!(db.consume(&bad, actor, 102).await.is_err());
            assert!(db.consume(&context, CALLER, 102).await.is_err());
            let mut duplicate = next(&c, i + 35);
            duplicate.nonce = context.nonce;
            assert!(db.issue(&duplicate, CALLER, 102).await.is_err());
        }
        // A valid unconsumed challenge may survive a same-state restart.
        let fresh = next(&c, 8);
        db.issue(&fresh, CALLER, 105).await.unwrap();
        db.0.close().await;
        let db = open(&file).await;
        let _dropped = db.consume(&fresh, CALLER, 106).await.unwrap();
        db.0.close().await;
        let db = open(&file).await;
        assert!(db.consume(&fresh, CALLER, 107).await.is_err());
        assert!(db.issue(&fresh, CALLER, 107).await.is_err());
        let expired = next(&c, 9);
        db.issue(&expired, CALLER, 108).await.unwrap();
        assert!(
            db.consume(&expired, CALLER, expired.expires_at_ms)
                .await
                .is_err()
        );
        assert!(db.consume(&expired, CALLER, 109).await.is_err());
    }

    #[tokio::test]
    async fn concurrent_consumption_and_delayed_signatures_have_one_winner() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let db = open(&file).await;
        let peer = open(&file).await;
        let c = launch();
        db.register(&c, 100).await.unwrap();
        db.issue(&c, CALLER, 101).await.unwrap();
        let other = c.clone();
        let task = tokio::spawn(async move { peer.consume(&other, CALLER, 102).await });
        let left = db.consume(&c, CALLER, 102).await;
        let right = task.await.unwrap();
        assert_ne!(left.is_ok(), right.is_ok());
        let p = left.or(right).unwrap();
        db.recheck(&p, &c, 103).await.unwrap();
        let replacement = next(&c, 3);
        let new = pending(&db, &replacement, 105).await;
        assert!(db.recheck(&p, &c, 106).await.is_err());
        db.commit(
            new,
            &replacement,
            &claims(&replacement, 107),
            107,
            None,
            b"{}",
        )
        .await
        .unwrap();
        assert!(
            db.commit(p, &c, &claims(&c, 104), 108, None, b"{}")
                .await
                .is_err()
        );
        assert_eq!(
            db.current(&c, 109).await.unwrap().id,
            replacement.challenge_id
        );
        // Once committed, no second challenge can be issued for this instance.
        assert!(db.issue(&next(&c, 4), CALLER, 110).await.is_err());
    }

    #[tokio::test]
    async fn admission_requires_explicit_model_readiness() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let db = open(&file).await;
        let c = launch();
        db.register(&c, 100).await.unwrap();
        grant(&db, &c, 110).await;
        let ready_id: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT ready FROM compute_v1_launch WHERE instance=?")
                .bind(c.instance_id.to_string())
                .fetch_one(&db.0)
                .await
                .unwrap();
        assert!(ready_id.is_none());
        let mut wrong = c.clone();
        wrong.model_digest[0] ^= 1;
        assert!(db.mark_ready(&wrong, c.challenge_id, 112).await.is_err());
        assert!(db.mark_ready(&c, [99; 16], 112).await.is_err());
        db.mark_ready(&c, c.challenge_id, 115).await.unwrap();
        let ready_id: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT ready FROM compute_v1_launch WHERE instance=?")
                .bind(c.instance_id.to_string())
                .fetch_one(&db.0)
                .await
                .unwrap();
        assert_eq!(ready_id.as_deref(), Some(c.challenge_id.as_slice()));
    }

    #[tokio::test]
    async fn lost_reply_recovers_only_the_current_callers_receipt() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let db = open(&file).await;
        let first = launch();
        db.register(&first, 100).await.unwrap();
        let request = pending(&db, &first, 118).await;
        let receipt = b"committed signed receipt";
        db.commit(request, &first, &claims(&first, 120), 120, None, receipt)
            .await
            .unwrap();
        let restarted = open(&file).await;
        let (current, recovered) = restarted
            .recover_receipt(&first, CALLER, 121)
            .await
            .unwrap();
        assert_eq!(current.id, first.challenge_id);
        assert_eq!(recovered, receipt);
        assert!(
            restarted
                .recover_receipt(&next(&first, 3), CALLER, 121)
                .await
                .is_err()
        );
        assert!(
            restarted
                .recover_receipt(&first, [0; 32], 121)
                .await
                .is_err()
        );
        restarted.invalidate(&first, 122).await.unwrap();
        assert!(
            restarted
                .recover_receipt(&first, CALLER, 123)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn invalidation_survives_restart_and_denies_pending_and_committed_admission() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let db = open(&file).await;
        let c = launch();
        db.register(&c, 100).await.unwrap();
        let pending = pending(&db, &c, 120).await;
        db.invalidate(&c, 121).await.unwrap();
        assert!(
            db.commit(pending, &c, &claims(&c, 120), 122, None, b"{}")
                .await
                .is_err()
        );
        db.0.close().await;
        let db = open(&file).await;
        assert!(db.current(&c, 123).await.is_err());
        assert!(db.register(&c, 124).await.is_err());
    }

    #[tokio::test]
    async fn identity_replacement_and_generation_fencing_survive_restart() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let db = open(&file).await;
        let c = launch();
        ready(&db, &c).await;
        for change in [
            |x: &mut Context| x.subject.revision += 1,
            |x: &mut Context| x.actr_key_digest[0] ^= 1,
            |x: &mut Context| x.profile_sequence += 1,
            |x: &mut Context| x.policy_digest[0] ^= 1,
            |x: &mut Context| x.deployment_digest[0] ^= 1,
            |x: &mut Context| x.reference_digest[0] ^= 1,
            |x: &mut Context| x.launch_digest[0] ^= 1,
            |x: &mut Context| x.service_id = Uuid::new_v4(),
            |x: &mut Context| x.instance_id = Uuid::new_v4(),
            |x: &mut Context| x.archive_digest[0] ^= 1,
            |x: &mut Context| x.model_digest[0] ^= 1,
            |x: &mut Context| x.lease_generation += 1,
        ] {
            let mut changed = c.clone();
            change(&mut changed);
            assert!(db.current(&changed, 120).await.is_err());
            assert!(db.heartbeat(&changed, 120).await.is_err());
        }
        let mut newer = next(&c, 4);
        newer.instance_id = Uuid::new_v4();
        assert!(db.register(&newer, 131).await.is_err());
        newer.lease_generation += 1;
        db.register(&newer, 132).await.unwrap();
        let p = pending(&db, &newer, 133).await;
        let mut even_newer = next(&newer, 5);
        even_newer.instance_id = Uuid::new_v4();
        even_newer.lease_generation += 1;
        db.register(&even_newer, 134).await.unwrap();
        assert!(
            db.commit(p, &newer, &claims(&newer, 133), 135, None, b"{}")
                .await
                .is_err()
        );
        db.heartbeat(&even_newer, 1400).await.unwrap();
        // Clock rollback is rejected.
        assert!(db.heartbeat(&even_newer, 1399).await.is_err());
        db.0.close().await;
        let db = open(&file).await;
        assert!(db.heartbeat(&even_newer, 1399).await.is_err());
        assert!(db.register(&c, 3100).await.is_err());
        assert!(db.current(&c, 3101).await.is_err());
    }

    #[tokio::test]
    async fn waiting_for_a_writer_cannot_extend_a_challenge() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let db = open(&file).await;
        let c = launch();
        db.register(&c, 100).await.unwrap();
        db.issue(&c, CALLER, 101).await.unwrap();
        let lock = db.0.begin_with("BEGIN IMMEDIATE").await.unwrap();
        let (result, ()) = tokio::join!(db.consume(&c, CALLER, c.expires_at_ms - 10), async {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            lock.commit().await.unwrap();
        });
        assert!(result.is_err());
        assert!(db.consume(&c, CALLER, c.expires_at_ms - 10).await.is_err());
    }

    #[tokio::test]
    async fn failed_publication_spends_the_challenge_without_committing() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let db = open(&file).await;
        let c = launch();
        db.register(&c, 100).await.unwrap();
        for n in 3..=5 {
            let attempt = next(&c, n);
            let p = pending(&db, &attempt, 200).await;
            let mut result = claims(&attempt, 200);
            match n {
                3 => result.revocation_generation += 1,
                4 => result.id = [77; 16],
                _ => {
                    sqlx::query("INSERT INTO compute_v1_receipt(id,projection) VALUES(?,?)")
                        .bind(result.id.as_slice())
                        .bind(b"existing receipt".as_slice())
                        .execute(&db.0)
                        .await
                        .unwrap();
                }
            }
            assert!(
                db.commit(p, &attempt, &result, 200, None, b"{}")
                    .await
                    .is_err()
            );
            assert!(db.consume(&attempt, CALLER, 200).await.is_err());
            assert!(db.current(&c, 200).await.is_err());
        }
        let valid = next(&c, 6);
        grant(&db, &valid, 201).await;
        assert_eq!(db.current(&c, 202).await.unwrap().id, valid.challenge_id);
    }

    #[tokio::test]
    async fn startup_once_admission_stays_live_without_renewal_until_invalidated() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let db = open(&file).await;
        let c = launch();
        db.register(&c, 100).await.unwrap();
        db.register(&c, 101).await.unwrap();
        grant(&db, &c, 110).await;
        db.mark_ready(&c, c.challenge_id, 115).await.unwrap();

        let far_future = 100 + 86_400_000 * 30;
        let current = db.current(&c, far_future).await.unwrap();
        assert_eq!(current.id, c.challenge_id);
        db.heartbeat(&c, far_future + 1).await.unwrap();

        // Renewal of an already committed startup-once admission is refused.
        let mut renewal = next(&c, 3);
        renewal.expires_at_ms = far_future + 60_000;
        assert!(db.issue(&renewal, CALLER, far_future + 2).await.is_err());

        // Explicit invalidation still retires the launch permanently.
        db.invalidate(&c, far_future + 3).await.unwrap();
        assert!(db.current(&c, far_future + 4).await.is_err());
    }
}
