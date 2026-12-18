use super::*;
use actr_protocol::app_profile::AppPackageSelection;
use platform::realm::acl::ActrAcl;
use std::collections::BTreeMap;

fn selection_for_front<'a>(
    context: &'a Context,
    caller: &Caller,
) -> Result<&'a AppPackageSelection> {
    let selection = context.profile.selection.as_ref().ok_or(Error::Forbidden)?;
    let (_, front) = selection.selected().map_err(|_| Error::Trust)?;
    if caller.claims.actr_type.to_program_identity() != front.r#type {
        return Err(Error::Forbidden);
    }
    Ok(selection)
}

async fn authorize_target(
    conn: &mut SqliteConnection,
    selection: &AppPackageSelection,
    caller: &Caller,
    target: &ActrId,
    registration: &Identity,
    is_service: bool,
) -> Result<()> {
    let kind = registration.kind.to_program_identity();
    let listed = if is_service {
        selection.packages[&selection.primary_package].r#type == kind
    } else {
        selection
            .packages
            .values()
            .any(|package| package.r#type == kind)
    };
    if !listed
        || !ActrAcl::can_discover_actr_on(
            conn,
            &caller.id.realm,
            &caller.claims.actr_type.to_program_identity(),
            target,
            &kind,
        )
        .await
        .map_err(unavailable)?
    {
        return Err(Error::Forbidden);
    }
    Ok(())
}

async fn current(
    conn: &mut SqliteConnection,
    target: &ActrId,
    registration: &Identity,
) -> Result<state::Current> {
    let current = state::load(conn, target).await?.ok_or(Error::Missing)?;
    if current.state()?.actr_id != target.to_string_repr()
        || current.state()?.principal_id != principal_id(&target.realm, &registration.member)
    {
        return Err(Error::Missing);
    }
    Ok(current)
}

// Revalidate a passing verdict after releasing the query transaction. A
// published package can disappear or lose its signing key during its TTL.
async fn checked_assurance(
    server: &Verifier,
    context: &Context,
    kind: &ActrType,
    current: &state::Current,
) -> Result<ActrAssurance> {
    let assurance = current.assurance(context, now_ms())?;
    if matches!(
        assurance.claims.as_ref().map(|c| c.result()),
        Some(AssuranceResult::Controlled | AssuranceResult::PrecheckControlled)
    ) && !package::check(server, context, kind, &current.evidence).await?
    {
        return Err(Error::Pending);
    }
    if assurance
        .claims
        .as_ref()
        .is_some_and(|c| now_ms() >= c.not_after_ms)
    {
        return Err(Error::Expired);
    }
    Ok(assurance.clone())
}

pub(super) async fn actr(
    server: &Verifier,
    caller: Caller,
    request: GetActrAssuranceRequest,
) -> Result<GetActrAssuranceResponse> {
    let target = target_id(&caller.id.realm, &request.actr_id)?;
    if request
        .expected_state_digest
        .as_ref()
        .is_some_and(|d| d.len() != 32)
        || (request.include_state_data && request.expected_state_digest.is_none())
    {
        return Err(Error::Invalid);
    }
    let mut tx = server.pool.begin().await?;
    let context = server
        .context(&mut tx, &caller, &request.policy_digest)
        .await?;
    let selection = if target != caller.id {
        if request.include_state_data && !context.owner {
            return Err(Error::Forbidden);
        }
        Some(selection_for_front(&context, &caller)?)
    } else {
        None
    };
    let registration = identity(&mut tx, &target).await?.ok_or(Error::Missing)?;
    if let Some(selection) = selection {
        authorize_target(&mut tx, selection, &caller, &target, &registration, false).await?;
    }
    let current = current(&mut tx, &target, &registration).await?;
    if let Some(expected) = request.expected_state_digest
        && expected != current.state()?.actr_state_digest
    {
        return Err(Error::Changed);
    }
    tx.commit().await?;
    let assurance = Some(checked_assurance(server, &context, &registration.kind, &current).await?);
    Ok(if request.include_state_data {
        GetActrAssuranceResponse {
            assurance,
            layout_version: Some(current.evidence.layout_version),
            workload: current.evidence.workload,
            capabilities: current.evidence.capabilities,
            host: current.evidence.host,
        }
    } else {
        GetActrAssuranceResponse {
            assurance,
            ..Default::default()
        }
    })
}

pub(super) async fn application(
    server: &Verifier,
    caller: Caller,
    request: GetApplicationAssuranceRequest,
) -> Result<GetApplicationAssuranceResponse> {
    use get_application_assurance_response::ApplicationOutcome;
    let realm = &caller.id.realm;
    let front_id = caller.id.to_string_repr();
    if request.dependency_actr_ids.len() > MAX_TARGETS {
        return Err(Error::Invalid);
    }
    let mut ids = BTreeMap::new();
    for id in &request.dependency_actr_ids {
        ids.insert(id.clone(), target_id(realm, id)?);
    }
    if let Some(id) = &request.service_actr_id {
        ids.insert(id.clone(), target_id(realm, id)?);
    }
    ids.insert(front_id.clone(), caller.id.clone());

    let mut tx = server.pool.begin().await?;
    let context = server
        .context(&mut tx, &caller, &request.policy_digest)
        .await?;
    if context.profile.sequence != request.profile_sequence {
        return Err(Error::Changed);
    }
    let selection = selection_for_front(&context, &caller)?;
    if request.service_actr_id.as_deref() == Some(front_id.as_str()) {
        return Err(Error::Invalid);
    }
    let mut targets = Vec::new();
    for (name, id) in ids {
        let is_front = id == caller.id;
        let is_service = !is_front && request.service_actr_id.as_deref() == Some(&name);
        let item = async {
            let registration = identity(&mut tx, &id).await?.ok_or(Error::Missing)?;
            if !is_front {
                authorize_target(&mut tx, selection, &caller, &id, &registration, is_service)
                    .await?;
            }
            let current = current(&mut tx, &id, &registration).await?;
            Ok((registration.kind, current))
        }
        .await;
        targets.push((name, item));
    }
    tx.commit().await?;
    let mut rows = Vec::new();
    for (name, target) in targets {
        let item = match target {
            Ok((kind, current)) => checked_assurance(server, &context, &kind, &current).await,
            Err(error) => Err(error),
        };
        rows.push(ActrAssuranceItem {
            actr_id: name,
            outcome: Some(match item {
                Ok(assurance) => actr_assurance_item::Outcome::Assurance(assurance),
                Err(error) => actr_assurance_item::Outcome::UnavailableCode(error.code().into()),
            }),
        });
    }
    // V1 does not yet carry a live Front-Service Attach binding proof or validate
    // the cross-member Principal relationship, so the Verifier leaves server-side
    // application membership unconfirmed and returns eligible per-node conclusions
    // for the desktop to summarize over the Profile's observable packages.
    let outcome = ApplicationOutcome::ApplicationUnavailableCode("MEMBERS_UNCONFIRMED".into());
    let now = now_ms();
    for row in &mut rows {
        if let Some(actr_assurance_item::Outcome::Assurance(assurance)) = &row.outcome
            && assurance
                .claims
                .as_ref()
                .is_none_or(|claims| now >= claims.not_after_ms)
        {
            row.outcome = Some(actr_assurance_item::Outcome::UnavailableCode(
                Error::Expired.code().into(),
            ));
        }
    }
    Ok(GetApplicationAssuranceResponse {
        application_outcome: Some(outcome),
        actrs: rows,
    })
}
