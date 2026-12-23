use super::*;
use actr_protocol::app_profile::AppPackageSelection;
use platform::realm::acl::{ActrAcl, InspectionPolicy};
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
    is_service: bool,
) -> Result<()> {
    let kind = registration.kind.to_program_identity();
    let caller_kind = caller.claims.actr_type.to_program_identity();
    let listed = if is_service {
        selection.packages[&selection.primary_package].r#type == kind
    } else if selection.packages[&selection.front_package].r#type == caller_kind {
        selection
            .packages
            .values()
            .any(|package| package.r#type == kind)
    } else {
        direct_dependency(selection, &caller_kind, &kind)
    };
    if target.realm != caller.id.realm
        || !listed
        || !ActrAcl::can_discover_actr_on(conn, &caller.id.realm, &caller_kind, target, &kind)
            .await
            .map_err(unavailable)?
    {
        return Err(Error::Forbidden);
    }
    Ok(())
}

// Separate from route authorization. The authenticated Front must already be
// allowed to discover the exact primary. Derive Inspect rules afresh from its
// current deployment for each lookup, batch and evidence request.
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

/// The binding lookup is optional for a batch. Keep its error separate from
/// failures that invalidate the caller or the entire Profile snapshot.
struct Read {
    tx: sqlx::Transaction<'static, sqlx::Sqlite>,
    context: Context,
    bindings: Result<Bindings>,
}

impl Read {
    async fn begin(server: &Verifier, caller: &Caller, digest: &[u8]) -> Result<Self> {
        let mut tx = server.pool.begin().await?;
        let context = server.context(&mut tx, caller, digest).await?;
        Ok(Self {
            tx,
            context,
            bindings: Ok(Bindings::new()),
        })
    }

    async fn primary(&mut self, caller: &Caller, scope: &ProfileServiceScope) -> Result<ActrId> {
        let selection = selection_for_front(&self.context, caller)?;
        if self.context.profile.app.status != actr_protocol::app_profile::AppStatus::Active {
            return Err(Error::Forbidden);
        }
        if scope.profile_sequence != self.context.profile.sequence {
            return Err(Error::Changed);
        }
        let primary = target_id(&caller.id.realm, &scope.service_actr_id)?;
        let registration = identity(&mut self.tx, &primary)
            .await?
            .ok_or(Error::Forbidden)?;
        authorize_target(
            &mut self.tx,
            selection,
            caller,
            &primary,
            &registration,
            true,
        )
        .await?;
        Ok(primary)
    }

    async fn with_bindings(
        mut self,
        server: &Verifier,
        caller: &Caller,
        digest: &[u8],
        scope: &ProfileServiceScope,
    ) -> Result<Self> {
        let primary = match self.primary(caller, scope).await {
            Ok(primary) => primary,
            Err(error) => {
                self.bindings = Err(error);
                return Ok(self);
            }
        };
        let provider = server
            .bindings
            .as_deref()
            .ok_or(Error::BindingUnsupported)?;
        let Some(policy) = server.policies.inspection.as_ref() else {
            return Ok(self);
        };
        let selection = selection_for_front(&self.context, caller)?;
        let from = &selection.packages[&selection.front_package].r#type;
        if !selection.packages.values().any(|package| {
            policy.allows_type(&primary.realm, from, &package.r#type)
                && indirect(selection, &package.r#type)
        }) {
            return Ok(self);
        }

        self.tx.commit().await?;
        let grants = provider
            .resolve(&primary, scope.profile_sequence, selection)
            .await
            .map_err(unavailable);
        // Never use the old authorization after waiting on a different database.
        // The main transaction now covers revalidation and evidence reads only.
        let mut fresh = Self::begin(server, caller, digest).await?;
        if fresh.context.profile.sequence != self.context.profile.sequence
            || fresh.context.config_digest != self.context.config_digest
        {
            return Err(Error::Changed);
        }
        fresh.bindings = async {
            let primary = fresh.primary(caller, scope).await?;
            let selection = selection_for_front(&fresh.context, caller)?;
            authorized_bindings(&mut fresh.tx, policy, &primary, selection, grants?).await
        }
        .await;
        Ok(fresh)
    }
}

fn require_binding(bindings: &Result<Bindings>, kind: &str, id: &str) -> Result<()> {
    let bindings = bindings.as_ref().map_err(|error| *error)?;
    if bindings.get(kind).is_some_and(|bound| bound == id) {
        Ok(())
    } else {
        Err(Error::Forbidden)
    }
}

async fn authorized_bindings(
    conn: &mut SqliteConnection,
    policy: &InspectionPolicy,
    primary: &ActrId,
    selection: &AppPackageSelection,
    grants: Bindings,
) -> Result<Bindings> {
    let realm = &primary.realm;
    let mut bindings = Bindings::new();
    for (reference, id) in grants {
        let Some(package) = selection.packages.get(&reference) else {
            continue;
        };
        let kind = &package.r#type;
        let target = target_id(realm, &id)?;
        let Some(rule) = policy.rule_for_binding(selection, primary, &reference, &target) else {
            continue;
        };
        if ActrAcl::can_inspect_actr_on(conn, &rule)
            .await
            .map_err(unavailable)?
            && identity(conn, &target)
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
    let read = Read::begin(server, &caller, &request.policy_digest)
        .await?
        .with_bindings(server, &caller, &request.policy_digest, &scope)
        .await?;
    let mut bindings = read.bindings?;
    read.tx.commit().await?;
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

pub(super) enum TargetAuthorization<'a> {
    SelfCaller,
    Direct {
        is_service: bool,
    },
    IndirectBinding {
        scope: &'a ProfileServiceScope,
        actr_id: &'a str,
    },
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn recheck_indirect_binding(
    server: &Verifier,
    caller: &Caller,
    policy_digest: &[u8],
    expected_profile_sha256: [u8; 32],
    scope: &ProfileServiceScope,
    actor: &ActrId,
    expected_identity: &Identity,
    actr_id: &str,
) -> Result<Context> {
    let mut read = Read::begin(server, caller, policy_digest)
        .await?
        .with_bindings(server, caller, policy_digest, scope)
        .await?;
    if read.context.profile_sha256 != expected_profile_sha256 {
        return Err(Error::Changed);
    }
    let registered = identity(&mut read.tx, actor).await?.ok_or(Error::Missing)?;
    if registered.kind != expected_identity.kind
        || registered.client != expected_identity.client
        || registered.member != expected_identity.member
        || registered.public_key != expected_identity.public_key
    {
        return Err(Error::Changed);
    }
    let kind = registered.kind.to_program_identity();
    require_binding(&read.bindings, &kind, actr_id)?;
    read.tx.commit().await?;
    Ok(read.context)
}

/// Prefer a current hardware-backed projection when the same reported state
/// also has an active runtime admission. Preserve an explicit egress finding
/// from the ordinary policy even if that admission is not yet complete.
async fn reported_assurance(
    server: &Verifier,
    caller: &Caller,
    context: &Context,
    id: &ActrId,
    registration: &Identity,
    current: &state::Current,
    auth: TargetAuthorization<'_>,
) -> Result<ActrAssurance> {
    let reported = checked_assurance(server, context, &registration.kind, current).await;
    if reported.as_ref().is_ok_and(|assurance| {
        assurance
            .claims
            .as_ref()
            .is_some_and(|claims| claims.result == AssuranceResult::Uncontrolled as i32)
    }) {
        return reported;
    }
    match runtime_assurance::project(server, caller, context, id, registration, auth).await {
        Ok(assurance) => {
            if assurance
                .claims
                .as_ref()
                .and_then(|claims| claims.subject.as_ref())
                != Some(current.state()?)
            {
                return Err(Error::Changed);
            }
            Ok(assurance)
        }
        Err(Error::Missing | Error::NotConfigured) => reported,
        Err(error) => Err(error),
    }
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
    let mut read = Read::begin(server, &caller, &request.policy_digest).await?;
    let selection = if target != caller.id {
        Some(if request.include_state_data {
            selection_for_front(&read.context, &caller)?
        } else {
            selection_for_caller(&read.context, &caller)?
        })
    } else {
        None
    };
    let mut registration = identity(&mut read.tx, &target)
        .await?
        .ok_or(Error::Missing)?;
    let target_auth = if let Some(selection) = selection {
        let caller_is_front = selection.packages[&selection.front_package].r#type
            == caller.claims.actr_type.to_program_identity();
        let kind = registration.kind.to_program_identity();
        if caller_is_front && server.bindings.is_some() && indirect(selection, &kind) {
            let scope = request.scope.as_ref().ok_or(Error::Forbidden)?;
            read = read
                .with_bindings(server, &caller, &request.policy_digest, scope)
                .await?;
            registration = identity(&mut read.tx, &target)
                .await?
                .ok_or(Error::Missing)?;
            let kind = registration.kind.to_program_identity();
            require_binding(&read.bindings, &kind, &request.actr_id)?;
            TargetAuthorization::IndirectBinding {
                scope,
                actr_id: &request.actr_id,
            }
        } else {
            authorize_target(
                &mut read.tx,
                selection,
                &caller,
                &target,
                &registration,
                false,
            )
            .await?;
            TargetAuthorization::Direct { is_service: false }
        }
    } else {
        TargetAuthorization::SelfCaller
    };
    let Read {
        mut tx, context, ..
    } = read;
    let current = match current(&mut tx, &target, &registration).await {
        Err(Error::Missing) if !request.include_state_data => {
            tx.commit().await?;
            let assurance = runtime_assurance::project(
                server,
                &caller,
                &context,
                &target,
                &registration,
                target_auth,
            )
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
    let assurance = Some(
        reported_assurance(
            server,
            &caller,
            &context,
            &target,
            &registration,
            &current,
            target_auth,
        )
        .await?,
    );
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

    let mut read = Read::begin(server, &caller, &request.policy_digest).await?;
    if read.context.profile.sequence != request.profile_sequence {
        return Err(Error::Changed);
    }
    // Reject callers outside the Profile before reporting a malformed primary.
    let selection = selection_for_caller(&read.context, &caller)?;
    let caller_is_front = selection.packages[&selection.front_package].r#type
        == caller.claims.actr_type.to_program_identity();
    if request.service_actr_id.as_deref() == Some(caller_id.as_str()) {
        return Err(Error::Invalid);
    }
    let mut binding_scope = None;
    if caller_is_front
        && !request.dependency_actr_ids.is_empty()
        && let Some(service) = &request.service_actr_id
        && server.bindings.is_some()
    {
        let scope = ProfileServiceScope {
            service_actr_id: service.clone(),
            profile_sequence: request.profile_sequence,
        };
        read = read
            .with_bindings(server, &caller, &request.policy_digest, &scope)
            .await?;
        binding_scope = Some(scope);
    }
    let Read {
        mut tx,
        context,
        bindings,
    } = read;
    let selection = selection_for_caller(&context, &caller)?;
    let caller_is_front = selection.packages[&selection.front_package].r#type
        == caller.claims.actr_type.to_program_identity();
    let mut targets = Vec::new();
    for (name, id) in ids {
        let is_self = id == caller.id;
        let is_service =
            caller_is_front && !is_self && request.service_actr_id.as_deref() == Some(&name);
        let item = async {
            let registration = identity(&mut tx, &id).await?.ok_or(Error::Missing)?;
            let kind = registration.kind.to_program_identity();
            let is_indirect = if is_self {
                false
            } else if caller_is_front
                && !is_service
                && server.bindings.is_some()
                && indirect(selection, &kind)
            {
                require_binding(&bindings, &kind, &name)?;
                if binding_scope.is_none() {
                    return Err(Error::Forbidden);
                }
                true
            } else {
                authorize_target(&mut tx, selection, &caller, &id, &registration, is_service)
                    .await?;
                false
            };
            let current = match current(&mut tx, &id, &registration).await {
                Err(Error::Missing) => None,
                result => Some(result?),
            };
            Ok((registration, current, is_self, is_service, is_indirect))
        }
        .await;
        targets.push((name, id, item));
    }
    tx.commit().await?;
    let mut rows = Vec::new();
    for (name, id, target) in targets {
        let item = match target {
            Ok((registration, current, is_self, is_service, is_indirect)) => {
                let auth = if is_self {
                    TargetAuthorization::SelfCaller
                } else if is_indirect {
                    TargetAuthorization::IndirectBinding {
                        scope: binding_scope.as_ref().ok_or(Error::Forbidden)?,
                        actr_id: &name,
                    }
                } else {
                    TargetAuthorization::Direct { is_service }
                };
                match current {
                    Some(current) => {
                        reported_assurance(
                            server,
                            &caller,
                            &context,
                            &id,
                            &registration,
                            &current,
                            auth,
                        )
                        .await
                    }
                    None => {
                        runtime_assurance::project(
                            server,
                            &caller,
                            &context,
                            &id,
                            &registration,
                            auth,
                        )
                        .await
                    }
                }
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
    use platform::{config::ServicesConfig, storage::db::Database};

    const SEARCH: &str = "example.com/search@0.1.2";
    const TARGET: &str = "2.chat@example.com";

    struct Deployment;

    #[async_trait::async_trait]
    impl BindingProvider for Deployment {
        async fn resolve(
            &self,
            primary: &ActrId,
            sequence: u64,
            _: &AppPackageSelection,
        ) -> anyhow::Result<Bindings> {
            let id = match (primary.to_string_repr().as_str(), sequence) {
                ("1.chat@example.com", 1) => TARGET,
                ("1.chat@example.com", 2) => "4.chat@example.com",
                ("1.notes@example.com", 1) => "2.notes@example.com",
                _ => return Ok(Bindings::new()),
            };
            Ok(BTreeMap::from([("worker".into(), id.into())]))
        }
    }

    #[tokio::test]
    async fn inspection_follows_each_live_app_and_revision() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let database = Database::new(dir.path()).await?;
        let mut conn = database.get_pool().acquire().await?;
        sqlx::raw_sql("
            INSERT INTO realm(name, created_at) VALUES ('chat@example.com', 0);
            INSERT INTO realm_member(realm, member_id, role, status, created_at)
                VALUES ('chat@example.com','m','owner','active',0);
            INSERT INTO realm_client_key(realm, key_id, public_key, member_id, registered_at)
                VALUES ('chat@example.com','k',zeroblob(32),'m',0);
            INSERT INTO issued_actr_identity(realm,serial_number,actr_type,member_id,client_key_id,issued_at)
                VALUES ('chat@example.com',2,'example.com/search@0.1.2','m','k',0),
                       ('chat@example.com',3,'example.com/search@0.1.2','m','k',0),
                       ('chat@example.com',4,'example.com/search@0.1.3','m','k',0);
            INSERT INTO realm(name, created_at) VALUES ('notes@example.com', 0);
            INSERT INTO realm_member(realm, member_id, role, status, created_at)
                VALUES ('notes@example.com','m','owner','active',0);
            INSERT INTO realm_client_key(realm, key_id, public_key, member_id, registered_at)
                VALUES ('notes@example.com','k',zeroblob(32),'m',0);
            INSERT INTO issued_actr_identity(realm,serial_number,actr_type,member_id,client_key_id,issued_at)
                VALUES ('notes@example.com',2,'example.com/indexer@1.0.0','m','k',0);
        ").execute(&mut *conn).await?;
        let selection: AppPackageSelection = serde_json::from_value(serde_json::json!({
            "front_package":"front", "primary_package":"qwen",
            "packages":{
                "front":{"href":"https://example.com/f","type":"example.com/front@0.1.5","sha256":"f".repeat(64),"dependencies":{"service":"qwen"}},
                "qwen":{"href":"https://example.com/q","type":"example.com/qwen@0.1.4","sha256":"a".repeat(64),"dependencies":{"search":"worker"}},
                "worker":{"href":"https://example.com/s","type":SEARCH,"sha256":"b".repeat(64)}
            }
        }))?;
        let config: ServicesConfig = toml::from_str(
            r#"
            [verifier.inspection]
            enabled = true
            scope = "app_binding"
        "#,
        )?;
        let verifier = config.verifier.unwrap();
        let policy = verifier.inspection.as_ref().unwrap();
        let primary = ActrId::from_string_repr("1.chat@example.com")?;
        let other = ActrId::from_string_repr("1.notes@example.com")?;
        let bound = ActrId::from_string_repr(TARGET)?;
        assert!(
            policy
                .rule_for_binding(&selection, &other, "worker", &bound)
                .is_none()
        );
        let mut updated = selection.clone();
        updated.packages.get_mut("front").unwrap().r#type = "example.com/front@0.1.6".into();
        updated.packages.get_mut("worker").unwrap().r#type = "example.com/search@0.1.3".into();
        let mut notes = selection.clone();
        notes.packages.get_mut("front").unwrap().r#type = "example.com/notes@1.0.0".into();
        notes.packages.get_mut("worker").unwrap().r#type = "example.com/indexer@1.0.0".into();
        let mut direct = selection.clone();
        direct
            .packages
            .get_mut("front")
            .unwrap()
            .dependencies
            .insert("direct".into(), "worker".into());
        let mut ambiguous = selection.clone();
        ambiguous
            .packages
            .insert("copy".into(), selection.packages["worker"].clone());

        // Reuse the same loaded policy as applications change. Compare the
        // entire result to ensure no old target or same-type replica leaks in.
        for (root, sequence, profile, expected) in [
            (&primary, 1, &selection, Some((SEARCH, TARGET))),
            (
                &other,
                1,
                &notes,
                Some(("example.com/indexer@1.0.0", "2.notes@example.com")),
            ),
            (&primary, 2, &selection, None),
            (
                &primary,
                2,
                &updated,
                Some(("example.com/search@0.1.3", "4.chat@example.com")),
            ),
            (&primary, 3, &updated, None),
            (&primary, 1, &direct, None),
            (&primary, 1, &ambiguous, None),
        ] {
            let grants = Deployment.resolve(root, sequence, profile).await?;
            let result = authorized_bindings(&mut conn, policy, root, profile, grants)
                .await
                .unwrap();
            assert_eq!(
                result,
                expected
                    .into_iter()
                    .map(|(kind, id)| (kind.to_owned(), id.to_owned()))
                    .collect::<Bindings>()
            );
        }
        Ok(())
    }

    #[test]
    fn direct_dependency_is_directional_and_rejects_ambiguous_types() {
        let selection: AppPackageSelection = serde_json::from_value(serde_json::json!({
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

#[cfg(test)]
mod transactions;
