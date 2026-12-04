use super::*;
use actr_protocol::realm_profile::{RealmPackage, RealmPackageSelection};
use std::collections::BTreeMap;

struct Selection<'a> {
    documents: &'a RealmPackageSelection,
    primary: &'a RealmPackage,
    front: &'a RealmPackage,
    service_manifest: Option<&'a actr_pack::ActrPackageManifest>,
    front_manifest: Option<&'a actr_pack::ActrPackageManifest>,
}

impl<'a> Selection<'a> {
    fn get(server: &'a Verifier, context: &'a Context) -> Option<Self> {
        let documents = context.profile.selection.as_ref()?;
        let (primary, front) = documents.selected().ok()?;
        let manifest = |package: &RealmPackage| {
            server
                .packages
                .as_ref()?
                .verified_manifest(package.fixed_digest()?)
                .filter(|manifest| manifest.actr_type() == package.r#type)
        };
        Some(Self {
            documents,
            primary,
            front,
            service_manifest: manifest(primary),
            front_manifest: manifest(front),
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

    fn two_members(&self) -> bool {
        let (Some(front), Some(service)) = (self.front_manifest, self.service_manifest) else {
            return false;
        };
        self.documents.packages.len() == 2
            && service.workload.profile == WASM_PROFILE
            && service.dependencies.is_empty()
            && front.dependencies.len() == 1
            && self.primary.actr_type().ok().is_some_and(|kind| {
                actr_pack::realm::check_front_service_dependency(front, &kind).is_ok()
            })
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
    let mut service_confirmed = false;
    let mut members = BTreeMap::new();
    for (name, id) in ids {
        let is_front = id == caller.id;
        let is_service = !is_front && request.service_actr_id.as_deref() == Some(&name);
        let item = match identity(&mut tx, &id).await? {
            Some(registration)
                if is_front
                    || (is_service && selected.matches_service(&registration.kind))
                    || (!is_service && selected.matches_dependency(&registration.kind)) =>
            {
                service_confirmed |= is_service;
                match current(&mut tx, &id, &registration).await {
                    Ok(state) => match state.assurance(&context, now) {
                        Ok(assurance) => {
                            if is_front || is_service {
                                let package = if is_front {
                                    selected.front
                                } else {
                                    selected.primary
                                };
                                let expected_profile =
                                    if is_front { KEEL_PROFILE } else { WASM_PROFILE };
                                if state.evidence.workload.as_ref().is_some_and(|workload| {
                                    workload.profile == expected_profile
                                        && package.fixed_digest().is_some_and(|digest| {
                                            hex::encode(&workload.artifact_digest) == digest
                                        })
                                }) {
                                    members.insert(name.clone(), assurance.clone());
                                }
                            }
                            Ok(assurance.clone())
                        }
                        Err(error) => Err(error),
                    },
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
    let unavailable = |code: &str| ApplicationOutcome::ApplicationUnavailableCode(code.into());
    let mut outcome = if !service_confirmed || !selected.two_members() {
        unavailable("MEMBERS_UNCONFIRMED")
    } else if members.len() != 2 {
        unavailable("MEMBER_ASSURANCE_UNAVAILABLE")
    } else {
        let service_id = request.service_actr_id.ok_or(Error::Invalid)?;
        let mut bindings = Vec::new();
        let mut not_after_ms = u64::MAX;
        let mut result = AssuranceResult::Controlled as i32;
        for (actr_id, assurance) in members {
            let claims = assurance.claims.ok_or(Error::Invalid)?;
            let subject = claims.subject.ok_or(Error::Invalid)?;
            bindings.push(ApplicationAssuranceMember {
                actr_id,
                actr_state_digest: subject.actr_state_digest,
                actr_assurance_signature: assurance.signature,
            });
            not_after_ms = not_after_ms.min(claims.not_after_ms);
            result = weaker_result_value(result, claims.result).map_err(|_| Error::Invalid)?;
        }
        let issued_at_ms = now_ms();
        if issued_at_ms >= not_after_ms {
            unavailable("MEMBER_ASSURANCE_UNAVAILABLE")
        } else {
            let claims = ApplicationAssuranceClaims {
                realm: realm.clone(),
                profile_sequence: request.profile_sequence,
                front_actr_id: front_id,
                service_actr_id: service_id,
                policy_digest: request.policy_digest,
                members: bindings,
                result,
                issued_at_ms,
                not_after_ms,
            };
            let input = application_assurance_input(&claims).map_err(|_| Error::Invalid)?;
            match server.sign(realm, &context.config, &input).await {
                Ok(signature) if now_ms() < not_after_ms => {
                    ApplicationOutcome::Application(ApplicationAssurance {
                        claims: Some(claims),
                        signature: signature.into(),
                    })
                }
                Ok(_) => unavailable("MEMBER_ASSURANCE_UNAVAILABLE"),
                Err(error) => unavailable(error.code()),
            }
        }
    };
    let now = now_ms();
    if let ApplicationOutcome::Application(assurance) = &outcome
        && assurance
            .claims
            .as_ref()
            .is_none_or(|claims| now >= claims.not_after_ms)
    {
        outcome = unavailable("MEMBER_ASSURANCE_UNAVAILABLE");
    }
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
