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
    let selection = (target != caller.id)
        .then(|| selection_for_front(&read.context, &caller))
        .transpose()?;
    let mut registration = identity(&mut read.tx, &target)
        .await?
        .ok_or(Error::Missing)?;
    if let Some(selection) = selection {
        let kind = registration.kind.to_program_identity();
        if server.bindings.is_some() && indirect(selection, &kind) {
            let scope = request.scope.as_ref().ok_or(Error::Forbidden)?;
            read = read
                .with_bindings(server, &caller, &request.policy_digest, scope)
                .await?;
            require_binding(&read.bindings, &kind, &request.actr_id)?;
            registration = identity(&mut read.tx, &target)
                .await?
                .ok_or(Error::Missing)?;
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
        }
    }
    let Read {
        mut tx, context, ..
    } = read;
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

    let mut read = Read::begin(server, &caller, &request.policy_digest).await?;
    if read.context.profile.sequence != request.profile_sequence {
        return Err(Error::Changed);
    }
    // Reject non-Front callers before reporting a malformed primary.
    selection_for_front(&read.context, &caller)?;
    if request.service_actr_id.as_deref() == Some(front_id.as_str()) {
        return Err(Error::Invalid);
    }
    if !request.dependency_actr_ids.is_empty()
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
    }
    let Read {
        mut tx,
        context,
        bindings,
    } = read;
    let selection = selection_for_front(&context, &caller)?;
    let mut targets = Vec::new();
    for (name, id) in ids {
        let is_front = id == caller.id;
        let is_service = !is_front && request.service_actr_id.as_deref() == Some(&name);
        let item = async {
            let registration = identity(&mut tx, &id).await?.ok_or(Error::Missing)?;
            let kind = registration.kind.to_program_identity();
            if !is_front && !is_service && server.bindings.is_some() && indirect(selection, &kind) {
                require_binding(&bindings, &kind, &name)?;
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
}

#[cfg(test)]
mod transactions;
