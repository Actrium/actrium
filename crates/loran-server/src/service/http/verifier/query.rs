use super::*;
use actr_protocol::app_profile::AppPackageSelection;
use platform::realm::acl::ActrAcl;
use std::collections::BTreeMap;

pub(super) fn selection_for_caller<'a>(
    context: &'a Context,
    caller: &Caller,
) -> Result<&'a AppPackageSelection> {
    let selection = context.profile.selection.as_ref().ok_or(Error::Forbidden)?;
    selection.check().map_err(|_| Error::Trust)?;
    let kind = caller.claims.actr_type.to_program_identity();
    if selection
        .packages
        .values()
        .filter(|package| package.r#type == kind)
        .count()
        != 1
    {
        return Err(Error::Forbidden);
    }
    Ok(selection)
}

// A signed selection is not itself a discovery grant. It narrows the ACL to
// a single directed edge, and ambiguous package identities fail closed.
fn direct_dependency(selection: &AppPackageSelection, caller: &str, target: &str) -> bool {
    let mut sources = selection.packages.values().filter(|p| p.r#type == caller);
    let Some(source) = sources.next() else {
        return false;
    };
    if sources.next().is_some() {
        return false;
    }
    let mut targets = selection
        .packages
        .iter()
        .filter(|(_, p)| p.r#type == target);
    let Some((reference, _)) = targets.next() else {
        return false;
    };
    targets.next().is_none() && source.dependencies.values().any(|value| value == reference)
}

pub(super) async fn authorize_target(
    conn: &mut SqliteConnection,
    selection: &AppPackageSelection,
    caller: &Caller,
    target: &ActrId,
    registration: &Identity,
) -> Result<()> {
    let kind = registration.kind.to_program_identity();
    let caller_kind = caller.claims.actr_type.to_program_identity();
    let listed = if selection.packages[&selection.front_package].r#type == caller_kind {
        selection
            .packages
            .values()
            .any(|package| package.r#type == kind)
    } else {
        direct_dependency(selection, &caller_kind, &kind)
    };
    if target.realm != caller.id.realm
        || !listed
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
        let selection = selection_for_caller(&context, &caller)?;
        if request.include_state_data
            && selection.packages[&selection.front_package].r#type
                != caller.claims.actr_type.to_program_identity()
        {
            return Err(Error::Forbidden);
        }
        Some(selection)
    } else {
        None
    };
    let registration = identity(&mut tx, &target).await?.ok_or(Error::Missing)?;
    if let Some(selection) = selection {
        authorize_target(&mut tx, selection, &caller, &target, &registration).await?;
    }
    let current = match current(&mut tx, &target, &registration).await {
        Err(Error::Missing) if !request.include_state_data => {
            tx.commit().await?;
            let assurance =
                runtime_assurance::project(server, &caller, &context, &target, &registration)
                    .await?;
            if let Some(expected) = request.expected_state_digest
                && assurance
                    .claims
                    .as_ref()
                    .and_then(|claims| claims.subject.as_ref())
                    .is_none_or(|subject| subject.actr_state_digest != expected)
            {
                return Err(Error::Changed);
            }
            return Ok(GetActrAssuranceResponse {
                assurance: Some(assurance),
                ..Default::default()
            });
        }
        result => result?,
    };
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
    let caller_id = caller.id.to_string_repr();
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
    ids.insert(caller_id.clone(), caller.id.clone());

    let mut tx = server.pool.begin().await?;
    let context = server
        .context(&mut tx, &caller, &request.policy_digest)
        .await?;
    if context.profile.sequence != request.profile_sequence {
        return Err(Error::Changed);
    }
    let selection = selection_for_caller(&context, &caller)?;
    if request.service_actr_id.as_deref() == Some(caller_id.as_str()) {
        return Err(Error::Invalid);
    }
    let mut targets = Vec::new();
    for (name, id) in ids {
        let is_caller = id == caller.id;
        let item = async {
            let registration = identity(&mut tx, &id).await?.ok_or(Error::Missing)?;
            if !is_caller {
                if request.service_actr_id.as_deref() == Some(name.as_str())
                    && selection.packages[&selection.front_package].r#type
                        == caller.claims.actr_type.to_program_identity()
                    && selection.packages[&selection.primary_package].r#type
                        != registration.kind.to_program_identity()
                {
                    return Err(Error::Forbidden);
                }
                authorize_target(&mut tx, selection, &caller, &id, &registration).await?;
            }
            let current = match current(&mut tx, &id, &registration).await {
                Err(Error::Missing) => None,
                result => Some(result?),
            };
            Ok((registration, current))
        }
        .await;
        targets.push((name, id, item));
    }
    tx.commit().await?;
    let mut rows = Vec::new();
    for (name, id, target) in targets {
        let item = match target {
            Ok((registration, Some(current))) => {
                checked_assurance(server, &context, &registration.kind, &current).await
            }
            Ok((registration, None)) => {
                runtime_assurance::project(server, &caller, &context, &id, &registration).await
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn direct_dependency_is_directional_and_rejects_ambiguous_types() {
        let selection: AppPackageSelection = serde_json::from_value(json!({
            "primary_package":"gateway","front_package":"front",
            "packages":{
                "front":{"type":"example.org/front@1.0.0","href":"https://example.org/front.actr","sha256":"a".repeat(64),"dependencies":{"service":"gateway"}},
                "gateway":{"type":"example.org/gateway@1.0.0","href":"https://example.org/gateway.actr","sha256":"b".repeat(64),"dependencies":{"model":"model"}},
                "model":{"type":"example.org/model@1.0.0","href":"https://example.org/model.actr","sha256":"c".repeat(64),"dependencies":{"worker":"worker"}},
                "worker":{"type":"example.org/worker@1.0.0","href":"https://example.org/worker.actr","sha256":"d".repeat(64)}
            }
        })).unwrap();
        let front = "example.org/front@1.0.0";
        let gateway = "example.org/gateway@1.0.0";
        let model = "example.org/model@1.0.0";
        let worker = "example.org/worker@1.0.0";
        assert!(direct_dependency(&selection, front, gateway));
        assert!(direct_dependency(&selection, gateway, model));
        assert!(direct_dependency(&selection, model, worker));
        assert!(!direct_dependency(&selection, front, model));
        assert!(!direct_dependency(&selection, worker, model));
        assert!(!direct_dependency(
            &selection,
            "example.org/other@1.0.0",
            model
        ));
        let mut ambiguous = selection.clone();
        ambiguous
            .packages
            .insert("duplicate".into(), selection.packages["model"].clone());
        assert!(!direct_dependency(&ambiguous, gateway, model));
        assert!(!direct_dependency(&ambiguous, model, worker));
    }
}
