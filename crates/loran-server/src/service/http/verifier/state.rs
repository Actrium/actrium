use super::*;

/// Whether the Host's running state is verified independently of the Hyper's own
/// report. Reserved for a future Host evidence key; `false` keeps `CONTROLLED`
/// (deep green) unreachable.
const HOST_RUNTIME_VERIFIED: bool = false;

pub(super) async fn init(pool: &SqlitePool) -> sqlx::Result<()> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS verifier_actr_state (
            realm TEXT NOT NULL,
            serial_number INTEGER NOT NULL,
            evidence BLOB NOT NULL,
            config_digest BLOB NOT NULL,
            assurance BLOB,
            PRIMARY KEY (realm, serial_number),
            FOREIGN KEY (realm, serial_number)
                REFERENCES issued_actr_identity (realm, serial_number) ON DELETE CASCADE
        )",
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) struct Current {
    pub evidence: SubmitActrStateEvidenceRequest,
    config_digest: Vec<u8>,
    assurance: Option<ActrAssurance>,
}

impl Current {
    pub fn state(&self) -> Result<&ActrStateRef> {
        self.evidence.state.as_ref().ok_or(Error::Invalid)
    }

    /// The cached signature belongs only to the stored configuration and evidence.
    pub fn assurance(&self, context: &Context, now: u64) -> Result<&ActrAssurance> {
        if self.config_digest != context.config_digest {
            return Err(Error::Pending);
        }
        let assurance = self.assurance.as_ref().ok_or(Error::Pending)?;
        let claims = assurance.claims.as_ref().ok_or(Error::Invalid)?;
        if now >= claims.not_after_ms {
            return Err(Error::Expired);
        }
        let state = self.state()?;
        let claims = verify_actr_assurance(&context.config, assurance, &state.actr_id, now)
            .map_err(|_| Error::Invalid)?;
        if claims.subject.as_ref() != Some(state) {
            return Err(Error::Invalid);
        }
        Ok(assurance)
    }
}

pub(super) async fn load(conn: &mut SqliteConnection, id: &ActrId) -> Result<Option<Current>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        evidence: Vec<u8>,
        config_digest: Vec<u8>,
        assurance: Option<Vec<u8>>,
    }
    let row = sqlx::query_as::<_, Row>(
        "SELECT evidence, config_digest, assurance FROM verifier_actr_state
         WHERE realm = ? AND serial_number = ?",
    )
    .bind(&id.realm)
    .bind(id.serial_number as i64)
    .fetch_optional(conn)
    .await?;
    row.map(|row| {
        Ok(Current {
            evidence: SubmitActrStateEvidenceRequest::decode(row.evidence.as_slice())
                .map_err(unavailable)?,
            config_digest: row.config_digest,
            assurance: row
                .assurance
                .as_deref()
                .map(ActrAssurance::decode)
                .transpose()
                .map_err(unavailable)?,
        })
    })
    .transpose()
}

fn response(assurance: ActrAssurance) -> SubmitActrStateEvidenceResponse {
    SubmitActrStateEvidenceResponse {
        assurance: Some(assurance),
    }
}

pub(super) async fn submit(
    server: &Verifier,
    caller: Caller,
    evidence: SubmitActrStateEvidenceRequest,
) -> Result<SubmitActrStateEvidenceResponse> {
    let state = evidence.state.as_ref().ok_or(Error::Invalid)?;
    if state.actr_id != caller.id.to_string_repr() {
        return Err(Error::Forbidden);
    }
    if state.principal_id != principal_id(&caller.id.realm, &caller.claims.member)
        || state.actr_state_digest.as_ref()
            != evidence_digest(&evidence).map_err(|_| Error::Invalid)?
    {
        return Err(Error::Invalid);
    }

    let context = {
        let mut conn = server.pool.acquire().await?;
        server
            .context(&mut conn, &caller, &evidence.policy_digest)
            .await?
    };
    // Never hold a SQLite connection while reading archives or resolving keys.
    let package_verified =
        package::check(server, &context, &caller.claims.actr_type, &evidence).await?;
    // No independent Host evidence exists yet, so a clean package check is
    // only ever a PRECHECK_CONTROLLED (light green) conclusion.
    let (result, findings) =
        context
            .policy
            .evaluate(&evidence, package_verified, HOST_RUNTIME_VERIFIED);

    // Recheck identity, selection and policy before serializing the revision.
    let mut tx = server.pool.begin_with("BEGIN IMMEDIATE").await?;
    let latest = server
        .context(&mut tx, &caller, &evidence.policy_digest)
        .await?;
    if latest.config_digest != context.config_digest {
        return Err(Error::Changed);
    }
    let now = now_ms();
    let mut write_pending = true;
    if let Some(current) = load(&mut tx, &caller.id).await? {
        let previous = current.state()?;
        if previous.principal_id != state.principal_id {
            return Err(Error::Invalid);
        }
        match state.revision.cmp(&previous.revision) {
            std::cmp::Ordering::Less => return Err(Error::Changed),
            std::cmp::Ordering::Equal => {
                if previous != state {
                    return Err(Error::Invalid);
                }
                // Store availability and Publisher trust can change without a new revision.
                if let Ok(assurance) = current.assurance(&context, now)
                    && let Some(claims) = &assurance.claims
                    && claims.result == result as i32
                    && claims.findings == findings
                {
                    write_pending = false;
                    if claims.not_after_ms - now > (context.policy.ttl_ms / 3).min(60_000) {
                        return Ok(response(assurance.clone()));
                    }
                }
            }
            std::cmp::Ordering::Greater => {}
        }
    }
    if write_pending {
        sqlx::query(
            "INSERT INTO verifier_actr_state (realm, serial_number, evidence, config_digest)
             VALUES (?, ?, ?, ?)
             ON CONFLICT (realm, serial_number) DO UPDATE SET
                evidence = excluded.evidence, config_digest = excluded.config_digest, assurance = NULL",
        ).bind(&caller.id.realm).bind(caller.id.serial_number as i64)
            .bind(evidence.encode_to_vec()).bind(context.config_digest.as_slice())
            .execute(&mut *tx).await?;
    }
    tx.commit().await?;

    let issued = now_ms();
    let claims = AssuranceClaims {
        layout_version: LAYOUT_VERSION,
        subject: Some(state.clone()),
        policy_digest: evidence.policy_digest.clone(),
        result: result as i32,
        findings,
        issued_at_ms: issued,
        not_after_ms: issued
            .checked_add(context.policy.ttl_ms)
            .ok_or(Error::Policy)?,
    };
    let input = actr_assurance_input(&claims).map_err(|_| Error::Invalid)?;
    let signature = server
        .sign(&caller.id.realm, &context.config, &input)
        .await?;
    let assurance = ActrAssurance {
        claims: Some(claims),
        signature: signature.into(),
    };

    let mut tx = server.pool.begin_with("BEGIN IMMEDIATE").await?;
    let latest = server
        .context(&mut tx, &caller, &evidence.policy_digest)
        .await?;
    let current = load(&mut tx, &caller.id).await?.ok_or(Error::Changed)?;
    if current.state()? != state
        || current.config_digest != context.config_digest
        || latest.config_digest != context.config_digest
    {
        return Err(Error::Changed);
    }
    let now = now_ms();
    if let Ok(existing) = current.assurance(&context, now)
        && existing
            .claims
            .as_ref()
            .is_some_and(|claims| claims.issued_at_ms >= issued)
    {
        if existing.claims.as_ref().map(|c| (c.result, &c.findings))
            != assurance.claims.as_ref().map(|c| (c.result, &c.findings))
        {
            return Err(Error::Changed);
        }
        return Ok(response(existing.clone()));
    }
    verify_actr_assurance(&context.config, &assurance, &state.actr_id, now)
        .map_err(|_| Error::Expired)?;
    sqlx::query(
        "UPDATE verifier_actr_state SET assurance = ? WHERE realm = ? AND serial_number = ?",
    )
    .bind(assurance.encode_to_vec())
    .bind(&caller.id.realm)
    .bind(caller.id.serial_number as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(response(assurance))
}
