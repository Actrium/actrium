//! Authorization for an already authenticated physical RPC channel.
use super::*;
use actr_protocol::{
    app_profile::{AppPackageSelection, AppProfilePackage},
    verifier::rpc::{Channel, Claims, Grant, Request, signing_input},
};
use platform::realm::acl::ActrAcl;

struct Prepared {
    context: Context,
    service_id: ActrId,
    service: Identity,
    measured: bool,
}

struct RuntimeBinding {
    admission: [u8; 16],
    instance: uuid::Uuid,
    actor_key_digest: [u8; 32],
    lease_generation: u64,
    launch_digest: [u8; 32],
    deployment_digest: [u8; 32],
    guest_digest: [u8; 32],
    authority_digest: [u8; 32],
}

impl RuntimeBinding {
    fn from_admission(current: runtime_assurance::RpcAdmission) -> Self {
        Self {
            admission: current.admission,
            instance: current.execution.instance_id,
            actor_key_digest: current.execution.actr_key_digest,
            lease_generation: current.execution.lease_generation,
            launch_digest: current.execution.launch_digest,
            deployment_digest: current.execution.deployment_digest,
            guest_digest: current.guest_key_digest,
            authority_digest: current.authority_digest,
        }
    }

    fn authorize(&self, channel: &Channel) -> Result<()> {
        if self.instance.to_string() != channel.service_runtime
            || hash_bytes(&channel.service_key) != self.actor_key_digest
        {
            return Err(Error::Forbidden);
        }
        Ok(())
    }
}

// A Profile permits one directed edge, not every package visible to a Front.
fn selected_target<'a>(
    selection: &'a AppPackageSelection,
    caller: &ActrType,
    service: &ActrType,
) -> Result<&'a AppProfilePackage> {
    selection.check().map_err(|_| Error::Trust)?;
    let caller = caller.to_program_identity();
    let service = service.to_program_identity();
    if caller == service {
        return Err(Error::Forbidden);
    }
    let mut sources = selection.packages.values().filter(|p| p.r#type == caller);
    let source = sources.next().ok_or(Error::Forbidden)?;
    if sources.next().is_some() {
        return Err(Error::Forbidden);
    }
    let mut targets = selection
        .packages
        .iter()
        .filter(|(_, package)| package.r#type == service);
    let (reference, target) = targets.next().ok_or(Error::Forbidden)?;
    if targets.next().is_some() || !source.dependencies.values().any(|value| value == reference) {
        return Err(Error::Forbidden);
    }
    Ok(target)
}

fn profile_requires_measured(target: &AppProfilePackage) -> Result<bool> {
    match target.extensions.get("measured_rpc") {
        None | Some(serde_json::Value::Bool(false)) => Ok(false),
        Some(serde_json::Value::Bool(true)) => Ok(true),
        Some(_) => Err(Error::Trust),
    }
}

fn authorization_mode(
    required: bool,
    configured_realm: bool,
    configured_target: bool,
) -> Result<bool> {
    if configured_target {
        if !required {
            return Err(Error::Policy);
        }
        Ok(true)
    } else if required {
        if configured_realm {
            Err(Error::Missing)
        } else {
            Err(Error::NotConfigured)
        }
    } else {
        Ok(false)
    }
}

async fn authorize_pair(
    conn: &mut SqliteConnection,
    selection: &AppPackageSelection,
    caller_id: &ActrId,
    service_id: &ActrId,
    caller: &Identity,
    service: &Identity,
) -> Result<bool> {
    let target = selected_target(selection, &caller.kind, &service.kind)?;
    let required = profile_requires_measured(target)?;
    if !ActrAcl::can_discover_actr_on(
        conn,
        &caller_id.realm,
        &caller.kind.to_program_identity(),
        service_id,
        &service.kind.to_program_identity(),
    )
    .await
    .map_err(unavailable)?
    {
        return Err(Error::Forbidden);
    }
    Ok(required)
}

async fn prepare(server: &Verifier, requester: &Caller, request: &Request) -> Result<Prepared> {
    let channel = request.channel.as_ref().ok_or(Error::Invalid)?;
    let caller_id = target_id(&requester.id.realm, &channel.caller)?;
    let service_id = target_id(&requester.id.realm, &channel.service)?;
    if caller_id == service_id
        || (requester.id != caller_id && requester.id != service_id)
        || request.requester != requester.id.to_string_repr()
    {
        return Err(Error::Forbidden);
    }

    // Take the accepted Profile, both live identities, and ACL from one
    // snapshot. No external operation holds this transaction open.
    let mut tx = server.pool.begin().await?;
    let context = server
        .context(&mut tx, requester, &request.policy_digest)
        .await?;
    if context.profile.sequence != request.profile_sequence {
        return Err(Error::Changed);
    }
    let caller = identity(&mut tx, &caller_id).await?.ok_or(Error::Missing)?;
    let service = identity(&mut tx, &service_id)
        .await?
        .ok_or(Error::Missing)?;
    if caller.public_key.as_deref() != Some(channel.caller_key.as_slice())
        || service.public_key.as_deref() != Some(channel.service_key.as_slice())
        || channel.caller_key == channel.service_key
    {
        return Err(Error::Changed);
    }
    let selection = context.profile.selection.as_ref().ok_or(Error::Forbidden)?;
    let required = authorize_pair(
        &mut tx,
        selection,
        &caller_id,
        &service_id,
        &caller,
        &service,
    )
    .await?;
    tx.commit().await?;

    let (configured_realm, configured_target) = match &server.runtime_assurance {
        Some(source) => (
            source.is_for_realm(&service_id.realm),
            source.targets(&service_id, &service).await?,
        ),
        None => (false, false),
    };
    let measured = authorization_mode(required, configured_realm, configured_target)?;
    Ok(Prepared {
        context,
        service_id,
        service,
        measured,
    })
}

async fn runtime(
    server: &Verifier,
    prepared: &Prepared,
    channel: &Channel,
) -> Result<Option<RuntimeBinding>> {
    if !prepared.measured {
        return Ok(None);
    }
    let source = server
        .runtime_assurance
        .as_ref()
        .ok_or(Error::NotConfigured)?;
    let current = source
        .read_for_rpc(
            &prepared.context,
            &prepared.service_id,
            &prepared.service,
            now_ms(),
        )
        .await?;
    let binding = RuntimeBinding::from_admission(current);
    binding.authorize(channel)?;
    Ok(Some(binding))
}

pub(super) async fn query(server: &Verifier, caller: Caller, request: Request) -> Result<Grant> {
    request.validate().map_err(|_| Error::Invalid)?;
    let channel = request.channel.as_ref().ok_or(Error::Invalid)?;
    // A fresh request nonce is consumed even if policy or later signing fails.
    let nonce = hash_json(
        "actrium/rpc-authorization-nonce/1",
        serde_json::json!([caller.id.to_string_repr(), hex::encode(&request.nonce)]),
    );
    server
        .nonces
        .set(
            &hex::encode(nonce),
            Some("verifier-rpc/1"),
            Duration::from_secs(120),
        )
        .await
        .map_err(|error| match error {
            NonceError::DuplicateNonce => Error::Unauthenticated,
            error => unavailable(error),
        })?;

    let prepared = prepare(server, &caller, &request).await?;
    let binding = runtime(server, &prepared, channel).await?;
    let now = now_ms();
    let deadline = caller.claims.expires_at.saturating_mul(1000);
    if now >= deadline {
        return Err(Error::Expired);
    }
    let mut claims = Claims {
        request_digest: request.digest().to_vec(),
        issued_at_ms: now,
        not_after_ms: deadline,
        measured: binding.is_some(),
        debug: false,
        instance: String::new(),
        lease_generation: 0,
        admission: Vec::new(),
        launch_digest: Vec::new(),
        deployment_digest: Vec::new(),
        guest_digest: Vec::new(),
        profile_digest: prepared.context.profile_sha256.to_vec(),
        authority_digest: prepared.context.profile_sha256.to_vec(),
    };
    if let Some(binding) = &binding {
        claims.debug = false;
        claims.instance = binding.instance.to_string();
        claims.lease_generation = binding.lease_generation;
        claims.admission = binding.admission.to_vec();
        claims.launch_digest = binding.launch_digest.to_vec();
        claims.deployment_digest = binding.deployment_digest.to_vec();
        claims.guest_digest = binding.guest_digest.to_vec();
        claims.authority_digest = binding.authority_digest.to_vec();
    }
    let signature = server
        .sign(
            &caller.id.realm,
            &prepared.context.config,
            &signing_input(&claims).map_err(|_| Error::Invalid)?,
        )
        .await?;

    Ok(Grant {
        claims: Some(claims),
        signature,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const FRONT: &str = "example.org/front@1.0.0";
    const SERVICE: &str = "example.org/service@1.0.0";

    fn selection() -> AppPackageSelection {
        serde_json::from_value(json!({
            "primary_package":"service",
            "front_package":"front",
            "packages":{
                "front":{
                    "type":FRONT,
                    "href":"https://example.org/front.actr",
                    "sha256":hex::encode([1;32]),
                    "dependencies":{"service":"service"}
                },
                "service":{
                    "type":SERVICE,
                    "href":"https://example.org/service.actr",
                    "sha256":hex::encode([2;32])
                }
            }
        }))
        .unwrap()
    }

    fn kind(name: &str) -> ActrType {
        ActrType::from_program_identity(name).unwrap()
    }

    fn identity_for(name: &str, public_key: u8) -> Identity {
        Identity {
            kind: kind(name),
            member: "member".into(),
            client: "client".into(),
            public_key: Some(vec![public_key; 32]),
            owner: false,
        }
    }

    fn channel() -> Channel {
        Channel {
            caller: "1.demo@example.org".into(),
            service: "2.demo@example.org".into(),
            caller_runtime: "front-instance".into(),
            service_runtime: uuid::Uuid::from_u128(1).to_string(),
            transport: "relay".into(),
            channel_id: "channel-1".into(),
            caller_key: vec![1; 32],
            service_key: vec![2; 32],
            caller_noise: vec![3; 32],
            service_noise: vec![4; 32],
            handshake_hash: vec![5; 32],
            transcript_digest: vec![6; 32],
            transport_binding: vec![7; 32],
            generation: 1,
        }
    }

    fn binding() -> RuntimeBinding {
        RuntimeBinding {
            admission: [8; 16],
            instance: uuid::Uuid::from_u128(1),
            actor_key_digest: hash_bytes(&[2; 32]),
            lease_generation: 3,
            launch_digest: [9; 32],
            deployment_digest: [10; 32],
            guest_digest: [11; 32],
            authority_digest: [13; 32],
        }
    }

    #[test]
    fn signed_selection_requires_an_unambiguous_direct_dependency() {
        let mut profile = selection();
        assert!(selected_target(&profile, &kind(FRONT), &kind(SERVICE)).is_ok());
        assert!(selected_target(&profile, &kind(SERVICE), &kind(FRONT)).is_err());
        assert!(selected_target(&profile, &kind(FRONT), &kind(FRONT)).is_err());
        profile
            .packages
            .get_mut("front")
            .unwrap()
            .dependencies
            .clear();
        assert!(selected_target(&profile, &kind(FRONT), &kind(SERVICE)).is_err());
        let mut profile = selection();
        let duplicate = profile.packages["service"].clone();
        profile.packages.insert("duplicate".into(), duplicate);
        assert!(selected_target(&profile, &kind(FRONT), &kind(SERVICE)).is_err());
    }

    #[test]
    fn malformed_measured_policy_cannot_select_ordinary_authorization() {
        let mut target = selection().packages.remove("service").unwrap();
        assert!(!profile_requires_measured(&target).unwrap());
        target.extensions.insert("measured_rpc".into(), json!(true));
        assert!(profile_requires_measured(&target).unwrap());
        target
            .extensions
            .insert("measured_rpc".into(), json!(false));
        assert!(!profile_requires_measured(&target).unwrap());
        for invalid in [json!(null), json!("false"), json!(0), json!({})] {
            target.extensions.insert("measured_rpc".into(), invalid);
            assert!(profile_requires_measured(&target).is_err());
        }
        assert!(!authorization_mode(false, false, false).unwrap());
        assert!(authorization_mode(true, true, true).unwrap());
        assert!(authorization_mode(false, true, true).is_err());
        assert!(!authorization_mode(false, true, false).unwrap());
        assert!(authorization_mode(true, true, false).is_err());
        assert!(authorization_mode(true, false, false).is_err());
    }

    #[tokio::test]
    async fn current_acl_and_direct_profile_edge_are_both_required() {
        let pool = SqlitePool::connect("sqlite::memory:").await.unwrap();
        sqlx::raw_sql(
            "CREATE TABLE actr_instance_acl(realm TEXT, serial_number INTEGER, acl BLOB);
             CREATE TABLE actr_acl(realm TEXT, source_realm TEXT, from_type TEXT,
                 to_type TEXT, access INTEGER, owner_key_id TEXT);
             CREATE TABLE managed_service_client(realm TEXT, client_key_id TEXT);
             CREATE TABLE managed_actr_registration(realm TEXT, client_key_id TEXT, managed_service INTEGER);
             INSERT INTO actr_acl VALUES('demo@example.org','demo@example.org',
                 'example.org/front@1.0.0','example.org/service@1.0.0',1,NULL);",
        )
        .execute(&pool)
        .await
        .unwrap();
        let caller_id = canonical_actr_id("1.demo@example.org").unwrap();
        let service_id = canonical_actr_id("2.demo@example.org").unwrap();
        let caller = identity_for(FRONT, 1);
        let service = identity_for(SERVICE, 2);
        let mut selection = selection();
        selection
            .packages
            .get_mut("service")
            .unwrap()
            .extensions
            .insert("measured_rpc".into(), json!(true));
        let mut connection = pool.acquire().await.unwrap();
        assert!(
            authorize_pair(
                &mut connection,
                &selection,
                &caller_id,
                &service_id,
                &caller,
                &service,
            )
            .await
            .unwrap()
        );
        sqlx::query("UPDATE actr_acl SET access=0")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert!(matches!(
            authorize_pair(
                &mut connection,
                &selection,
                &caller_id,
                &service_id,
                &caller,
                &service,
            )
            .await,
            Err(Error::Forbidden)
        ));
        sqlx::query("UPDATE actr_acl SET access=1")
            .execute(&mut *connection)
            .await
            .unwrap();
        selection
            .packages
            .get_mut("front")
            .unwrap()
            .dependencies
            .clear();
        assert!(
            authorize_pair(
                &mut connection,
                &selection,
                &caller_id,
                &service_id,
                &caller,
                &service,
            )
            .await
            .is_err()
        );
    }

    #[test]
    fn measured_grant_requires_the_current_instance_and_service_key() {
        let current = binding();
        let mut actual = channel();
        assert!(current.authorize(&actual).is_ok());
        actual.service_runtime = uuid::Uuid::from_u128(2).to_string();
        assert!(current.authorize(&actual).is_err());
        actual = channel();
        actual.service_key[0] ^= 1;
        assert!(current.authorize(&actual).is_err());
    }
}
