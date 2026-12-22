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

// Separate from route authorization. The authenticated Front must already be
// allowed to discover the exact primary; only ASP's live, pinned grants extend
// inspection beyond it. Re-read them for each request, including evidence.
type Bindings = BTreeMap<String, String>;

// A permissive ACL on another replica must not turn it into evidence for a
// downstream package. For a hosted Profile, only the declared direct peers
// and the two endpoints use the ordinary discovery ACL.
fn indirect(selection: &AppPackageSelection, kind: &str) -> bool {
    let front = &selection.packages[&selection.front_package];
    selection.packages.iter().any(|(reference, package)| {
        package.r#type == kind
            && reference != &selection.front_package
            && reference != &selection.primary_package
            && !front
                .dependencies
                .values()
                .any(|target| target == reference)
    })
}

async fn managed_bindings(
    server: &Verifier,
    conn: &mut SqliteConnection,
    context: &Context,
    caller: &Caller,
    scope: &ProfileServiceScope,
) -> Result<Bindings> {
    let selection = selection_for_front(context, caller)?;
    if scope.profile_sequence != context.profile.sequence {
        return Err(Error::Changed);
    }
    let path = server.asp_database.clone().ok_or(Error::Missing)?;
    let realm = caller.id.realm.clone();
    let primary = target_id(&realm, &scope.service_actr_id)?;
    let registration = identity(conn, &primary).await?.ok_or(Error::Forbidden)?;
    authorize_target(conn, selection, caller, &primary, &registration, true).await?;
    let sequence = scope.profile_sequence;
    let selected = selection.clone();
    let grants = tokio::task::spawn_blocking(move || {
        loran_asp::store::discovery::bindings(
            &path,
            &realm,
            &primary.to_string_repr(),
            sequence,
            &selected,
        )
    })
    .await
    .map_err(unavailable)?
    .map_err(unavailable)?;
    let mut bindings = Bindings::new();
    for (reference, id) in grants {
        let kind = &selection.packages[&reference].r#type;
        // Type-keyed desktop snapshots cannot safely disambiguate aliases.
        if !indirect(selection, kind)
            || selection
                .packages
                .values()
                .filter(|p| p.r#type == *kind)
                .count()
                != 1
        {
            continue;
        }
        let target = target_id(&caller.id.realm, &id)?;
        if identity(conn, &target)
            .await?
            .is_some_and(|i| i.kind.to_program_identity() == *kind)
        {
            bindings.insert(kind.clone(), id);
        }
    }
    Ok(bindings)
}

pub(super) async fn binding(
    server: &Verifier,
    caller: Caller,
    request: GetProfileBindingRequest,
) -> Result<GetProfileBindingResponse> {
    let scope = request.scope.ok_or(Error::Invalid)?;
    let mut tx = server.pool.begin().await?;
    let context = server
        .context(&mut tx, &caller, &request.policy_digest)
        .await?;
    let mut bindings = managed_bindings(server, &mut tx, &context, &caller, &scope).await?;
    tx.commit().await?;
    Ok(GetProfileBindingResponse {
        actr_id: bindings.remove(&request.target_type),
    })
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
        Some(selection_for_front(&context, &caller)?)
    } else {
        None
    };
    let registration = identity(&mut tx, &target).await?.ok_or(Error::Missing)?;
    if let Some(selection) = selection {
        let kind = registration.kind.to_program_identity();
        if server.asp_database.is_some() && indirect(selection, &kind) {
            let scope = request.scope.as_ref().ok_or(Error::Forbidden)?;
            let bindings = managed_bindings(server, &mut tx, &context, &caller, scope).await?;
            if bindings.get(&kind) != Some(&request.actr_id) {
                return Err(Error::Forbidden);
            }
        } else {
            authorize_target(&mut tx, selection, &caller, &target, &registration, false).await?;
        }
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
    // One snapshot per batch. Failure of the optional ASP lookup never
    // degrades the Front or directly authorized Service conclusions.
    let bindings = if !request.dependency_actr_ids.is_empty()
        && let Some(service) = &request.service_actr_id
        && server.asp_database.is_some()
    {
        managed_bindings(
            server,
            &mut tx,
            &context,
            &caller,
            &ProfileServiceScope {
                service_actr_id: service.clone(),
                profile_sequence: request.profile_sequence,
            },
        )
        .await
        .unwrap_or_default()
    } else {
        Bindings::new()
    };
    let mut targets = Vec::new();
    for (name, id) in ids {
        let is_front = id == caller.id;
        let is_service = !is_front && request.service_actr_id.as_deref() == Some(&name);
        let item = async {
            let registration = identity(&mut tx, &id).await?.ok_or(Error::Missing)?;
            let kind = registration.kind.to_program_identity();
            if !is_front
                && !is_service
                && server.asp_database.is_some()
                && indirect(selection, &kind)
            {
                if bindings.get(&kind) != Some(&name) {
                    return Err(Error::Forbidden);
                }
            } else if !is_front {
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
