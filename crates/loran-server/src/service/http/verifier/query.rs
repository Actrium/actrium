use super::*;
use actr_protocol::app_profile::{AppPackageSelection, AppProfilePackage};
use std::collections::BTreeMap;

struct Selection<'a> {
    documents: &'a AppPackageSelection,
    primary: &'a AppProfilePackage,
    front: &'a AppProfilePackage,
    service_manifest: Option<&'a actr_pack::ActrPackageManifest>,
}

impl<'a> Selection<'a> {
    fn get(server: &'a Verifier, context: &'a Context) -> Option<Self> {
        let documents = context.profile.selection.as_ref()?;
        let (primary, front) = documents.selected().ok()?;
        let service_manifest = server
            .packages
            .as_ref()
            .and_then(|packages| packages.verified_manifest(primary.fixed_digest()?))
            .filter(|manifest| manifest.actr_type() == primary.r#type);
        Some(Self {
            documents,
            primary,
            front,
            service_manifest,
        })
    }

    fn matches_front(&self, kind: &ActrType) -> bool {
        kind.to_string_repr() == self.front.r#type
    }

    fn matches_service(&self, kind: &ActrType) -> bool {
        kind.to_string_repr() == self.primary.r#type
    }

    fn matches_dependency(&self, kind: &ActrType) -> bool {
        let exact = kind.to_string_repr();
        let configured = |alias: &str| {
            self.primary
                .dependencies
                .get(alias)
                .and_then(|reference| self.documents.packages.get(reference))
                .is_some_and(|selected| selected.r#type == exact)
        };
        if let Some(manifest) = self.service_manifest {
            let program = format!("{}/{}", kind.publisher, kind.name);
            return manifest.dependencies.iter().any(|(alias, dependency)| {
                dependency.actr == program
                    && if self.primary.dependencies.contains_key(alias) {
                        configured(alias)
                    } else {
                        semver::VersionReq::parse(&dependency.version)
                            .ok()
                            .zip(semver::Version::parse(&kind.version).ok())
                            .is_some_and(|(requirement, version)| requirement.matches(&version))
                    }
            });
        }
        // Even without a locally verified archive the Profile may identify
        // explicitly bound dependencies. Only the verified archive can prove
        // that there are no additional members.
        self.primary
            .dependencies
            .keys()
            .any(|alias| configured(alias))
    }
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
    if target != caller.id
        && (!Selection::get(server, &context)
            .is_some_and(|selected| selected.matches_front(&caller.claims.actr_type))
            || (request.include_state_data && !context.owner))
    {
        return Err(Error::Forbidden);
    }
    let registration = identity(&mut tx, &target).await?.ok_or(Error::Missing)?;
    if target != caller.id
        && !Selection::get(server, &context).is_some_and(|selected| {
            selected.matches_service(&registration.kind)
                || selected.matches_dependency(&registration.kind)
        })
    {
        return Err(Error::Forbidden);
    }
    let current = current(&mut tx, &target, &registration).await?;
    if let Some(expected) = request.expected_state_digest
        && expected != current.state()?.actr_state_digest
    {
        return Err(Error::Changed);
    }
    let assurance = Some(current.assurance(&context, now_ms())?.clone());
    tx.commit().await?;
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
    let selected = Selection::get(server, &context).ok_or(Error::Forbidden)?;
    if !selected.matches_front(&caller.claims.actr_type) {
        return Err(Error::Forbidden);
    }
    let now = now_ms();
    let mut rows = Vec::new();
    for (name, id) in ids {
        let is_front = id == caller.id;
        let is_service = !is_front && request.service_actr_id.as_deref() == Some(&name);
        let item = match identity(&mut tx, &id).await? {
            Some(registration)
                if is_front
                    || (is_service && selected.matches_service(&registration.kind))
                    || (!is_service && selected.matches_dependency(&registration.kind)) =>
            {
                match current(&mut tx, &id, &registration).await {
                    Ok(state) => state.assurance(&context, now).cloned(),
                    Err(error) => Err(error),
                }
            }
            Some(_) => Err(Error::Forbidden),
            None => Err(Error::Missing),
        };
        rows.push(ActrAssuranceItem {
            actr_id: name,
            outcome: Some(match item {
                Ok(assurance) => actr_assurance_item::Outcome::Assurance(assurance),
                Err(error) => actr_assurance_item::Outcome::UnavailableCode(error.code().into()),
            }),
        });
    }
    tx.commit().await?;
    // V1 does not yet carry a live Front-Service Attach binding proof or validate
    // the cross-member Principal relationship, so the Verifier leaves server-side
    // application membership unconfirmed and returns verified per-node conclusions
    // for the desktop to summarize over its live Attach.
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
