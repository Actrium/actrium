use super::*;
use crate::service::managed_invites::{ManagedInvites, delivery_encryptor};
use actr_protocol::realm_membership::invite_id;
use ed25519_dalek::{Signer as _, SigningKey};
use loran_asp::{
    protocol::{Action, ServiceAdmission, Task},
    server::ServiceInviteAuthority,
};
use platform::{
    config::LoranConfig,
    realm::{AppProfileRecord, Realm, RealmStatus, membership::OpenOwner},
    storage::db::set_db_path,
};
use serde_json::{Value, json};

fn signed(
    op: MembershipOp,
    realm: &str,
    key: &SigningKey,
    fields: impl FnOnce(&mut MembershipRequest),
) -> MembershipRequest {
    let mut request =
        MembershipRequest::new(op, realm, "provider.example", &Uuid::new_v4().to_string());
    fields(&mut request);
    MembershipRequest::parse(&serde_json::to_vec(&request.sign(key)).unwrap()).unwrap()
}

fn task(
    service_id: Uuid,
    pool_id: Uuid,
    kind: &str,
    digest: &str,
    realm: &str,
    profile: &str,
) -> Task {
    let deployment = serde_json::from_value(json!({
        "package": {
            "name":kind, "profile":"actr.component/1",
            "service":{"sha256":digest,"actor_type":kind,"public_key":"","key_id":""}
        },
        "realm":realm, "issuer":"https://provider.example/issuer",
        "signaling":"wss://provider.example/signaling", "ice_urls":[],
        "service_href":"https://provider.example/package.actr",
        "open_join":false,"profile_sequence":1,"realm_profile":profile,
        "cpu_millis":100,"memory_bytes":1024,"storage_bytes":1024
    }))
    .unwrap();
    Task {
        operation_id: Uuid::new_v4(),
        pool_id,
        service_id,
        revision: 1,
        action: Action::Start,
        deployment,
        realm_client: None,
        agent_redeems_invite: true,
    }
}

fn offered(admission: ServiceAdmission) -> String {
    match admission {
        ServiceAdmission::JoinRequired { service_invite, .. } => service_invite,
        _ => panic!("expected an actr invitation"),
    }
}

fn redeem_proof(task: &Task, package: &str, seed: u8, code: String) -> MembershipRequest {
    let key = SigningKey::from_bytes(&[seed; 32]);
    signed(
        MembershipOp::RedeemManagedServiceInvite,
        &task.deployment.realm,
        &key,
        |request| {
            request.public_key = Some(STANDARD.encode(key.verifying_key().to_bytes()));
            request.invite = Some(code);
            request.managed_task = Some(task.managed_scope(package));
        },
    )
}

#[tokio::test]
async fn owner_bootstraps_once_for_open_and_invite_only_deployments() {
    let directory = tempfile::tempdir().unwrap();
    set_db_path(directory.path()).await.unwrap();
    exercise_owner_bootstrap(MembershipMode::InviteOnly, false).await;
    exercise_owner_bootstrap(MembershipMode::Open, false).await;
    exercise_owner_bootstrap(MembershipMode::Open, true).await;
}

async fn exercise_owner_bootstrap(mode: MembershipMode, cancel_before_receipt: bool) {
    let db = get_database().get_pool();
    let operation = Uuid::new_v4();
    let realm = format!("app-{}@provider.example", operation.simple());
    let config = LoranConfig::default();
    let delivery = delivery_encryptor(&config).unwrap();
    let authority = ManagedInvites::new(&config, "provider.example".into()).unwrap();
    let owner = SigningKey::from_bytes(&[39; 32]);
    let owner_key = owner.verifying_key().to_bytes();
    let limits = membership::Limits::from(&config.realm);
    let pending = Realm {
        name: realm.clone(),
        status: RealmStatus::Pending,
        policy: platform::realm::RealmPolicy {
            membership: mode,
            ..Default::default()
        },
        ..Default::default()
    };
    if mode == MembershipMode::Open {
        let payload = format!("actr.open-owner/v1\n{realm}\nmanaged");
        let signature = STANDARD.encode(owner.sign(payload.as_bytes()).to_bytes());
        let verified = || OpenOwner::verify(&realm, "managed", &owner_key, &signature).unwrap();
        let other_key = SigningKey::from_bytes(&[41; 32]).verifying_key().to_bytes();
        assert!(OpenOwner::verify(&realm, "managed", &other_key, &signature).is_err());
        assert!(
            OpenOwner::verify("other@provider.example", "managed", &owner_key, &signature).is_err()
        );
        assert!(OpenOwner::verify(&realm, "other", &owner_key, &signature).is_err());
        // A failed device insert must roll back both the member and the Realm.
        let mut blocked = config.realm.clone();
        blocked.max_clients_per_member = Some(0);
        assert!(
            pending
                .clone()
                .insert_with_open_owner(&blocked, None, verified())
                .await
                .is_err()
        );
        assert!(Realm::get(&realm).await.unwrap().is_none());
        pending
            .insert_with_open_owner(&config.realm, None, verified())
            .await
            .unwrap();
        let bound = membership::client_key(&realm, &client_key_id(&owner_key))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(bound.role, actr_protocol::realm_membership::Role::Owner);
        assert_eq!(
            membership::join_open(&realm, &owner_key, "Owner", limits)
                .await
                .unwrap_err()
                .code,
            membership::Code::RealmUnavailable
        );
    } else {
        pending.insert(None).await.unwrap();
    }
    let primary = Uuid::new_v4();
    let dependency = Uuid::new_v4();
    let pool_a = Uuid::new_v4();
    let pool_b = Uuid::new_v4();
    let digest_a = "a".repeat(64);
    let digest_b = "b".repeat(64);
    let kind_a = "provider.example/primary@1.0.0";
    let kind_b = "provider.example/dependency@1.0.0";
    let profile: Value = json!({
        "schema":"actr.app/v1","sequence":1,
        "app":{"name":realm,"display_name":"Managed","application_template_id":"managed","status":"active"},
        "policy":{"membership":mode},
        "issuer":{"url":"https://provider.example/issuer","keys":[]},
        "provider":{"id":"provider.example","signaling":[],"ice":[]},
        "issued_at":"2026-12-03T00:00:00Z",
        "signature":{"key_id":"accepted-fixture","algorithm":"Ed25519","value":""},
        "primary_package":"primary","front_package":"ui",
        "packages":{
            "primary":{"href":"https://provider.example/p.actr","sha256":digest_a,"type":kind_a,"dependencies":{"dep":"dependency"}},
            "dependency":{"href":"https://provider.example/d.actr","sha256":digest_b,"type":kind_b},
            "ui":{"href":"https://provider.example/ui.actr","sha256":"c".repeat(64),"type":"provider.example/ui@1.0.0"}
        }
    });
    let profile = profile.to_string();
    let dispatch = serde_json::to_string(&DispatchApplication {
        operation_id: operation,
        service_id: primary,
        dependency_services: BTreeMap::from([("dependency".into(), dependency)]),
        placements: BTreeMap::from([(primary, pool_a), (dependency, pool_b)]),
        realm_profile: profile.clone(),
        agent_redeems_invite: mode == MembershipMode::InviteOnly,
    })
    .unwrap();
    sqlx::query(
        "INSERT INTO asp_application_dispatch(operation_id,fingerprint,realm) VALUES (?1,'{}',?2)",
    )
    .bind(operation.to_string())
    .bind(&realm)
    .execute(db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO asp_application_plan(operation_id,signed_profile) VALUES (?1,?2)")
        .bind(operation.to_string())
        .bind(&profile)
        .execute(db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO asp_application_owner(operation_id,public_key,key_id,staged_dispatch) VALUES (?1,?2,?3,?4)",
    ).bind(operation.to_string()).bind(owner_key.as_slice()).bind(client_key_id(&owner_key))
        .bind(&dispatch).execute(db).await.unwrap();

    let (_, activated, invite) = AppProfileRecord::store_issued(
        &serde_json::from_str(&profile).unwrap(),
        &profile,
        None,
        None,
    )
    .await
    .unwrap();
    assert!(activated && invite.is_none());
    if mode == MembershipMode::Open {
        // Cancel at the earliest point after publication, before Console
        // has received any response or signed the deployment.
        if cancel_before_receipt {
            crate::service::http::admin_api::asp::record_application_cancellation(
                db,
                &operation.to_string(),
            )
            .await
            .unwrap();
            assert!(
                creation_receipt_with_delivery(&delivery, operation)
                    .await
                    .is_err()
            );
        }
        let existing = membership::join_open(&realm, &owner_key, "Owner", limits)
            .await
            .unwrap();
        assert_eq!(existing["role"], "owner");
        let guest = SigningKey::from_bytes(&[40; 32]).verifying_key().to_bytes();
        let viewer = membership::join_open(&realm, &guest, "Guest", limits)
            .await
            .unwrap();
        assert_eq!(viewer["role"], "viewer");
        assert_ne!(viewer["member_id"], existing["member_id"]);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM realm_open_join WHERE realm=?")
                .bind(&realm)
                .fetch_one(db)
                .await
                .unwrap(),
            1
        );
        if cancel_before_receipt {
            return;
        }
    }
    let creation = creation_receipt_with_delivery(&delivery, operation)
        .await
        .unwrap();
    let invite = creation.owner_invite;
    let recovered = creation_receipt_with_delivery(&delivery, operation)
        .await
        .unwrap();
    assert_eq!(recovered.owner_invite, invite);
    let mut plan = creation.managed_plan;
    if mode == MembershipMode::InviteOnly {
        plan.service_invites = owner_codes([primary.to_string(), dependency.to_string()]);
    }
    let proof = || {
        signed(
            MembershipOp::AuthorizeManagedServices,
            &realm,
            &owner,
            |request| {
                request.managed_plan = Some(plan.clone());
            },
        )
    };
    if mode == MembershipMode::InviteOnly {
        assert!(
            authorize_with_delivery("provider.example", &delivery, operation, proof())
                .await
                .is_err()
        );
    }
    let queued: Option<String> =
        sqlx::query_scalar("SELECT dispatch FROM asp_application_dispatch WHERE operation_id=?1")
            .bind(operation.to_string())
            .fetch_one(db)
            .await
            .unwrap();
    assert!(queued.is_none());

    if mode == MembershipMode::Open {
        assert!(invite.is_none());
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM realm_invite WHERE realm=?")
            .bind(&realm)
            .fetch_one(db)
            .await
            .unwrap();
        assert_eq!(count, 0);
    } else {
        let invite = RealmInvite::decode(&invite.unwrap()).unwrap();
        let hash = invite_secret_hash(&invite.secret).unwrap();
        membership::join_owner_device(
            &realm,
            &hash,
            &owner_key,
            "Owner",
            limits,
            OwnerDevice::First,
        )
        .await
        .unwrap();
        assert_eq!(
            invite_id(&invite.secret).unwrap(),
            sqlx::query_scalar::<_, String>("SELECT invite_id FROM realm_invite WHERE realm=?1")
                .bind(&realm)
                .fetch_one(db)
                .await
                .unwrap()
        );
    }
    assert!(
        creation_receipt_with_delivery(&delivery, operation)
            .await
            .unwrap()
            .owner_invite
            .is_none()
    );
    let wrong_mode = signed(
        MembershipOp::AuthorizeManagedServices,
        &realm,
        &owner,
        |request| {
            let mut other = plan.clone();
            other.service_invites = if mode == MembershipMode::Open {
                owner_codes([primary.to_string(), dependency.to_string()])
            } else {
                BTreeMap::new()
            };
            request.managed_plan = Some(other);
        },
    );
    assert!(
        authorize_with_delivery("provider.example", &delivery, operation, wrong_mode)
            .await
            .is_err()
    );
    authorize_with_delivery("provider.example", &delivery, operation, proof())
        .await
        .unwrap();

    if mode == MembershipMode::Open {
        let replay = authorize_with_delivery("provider.example", &delivery, operation, proof())
            .await
            .unwrap();
        assert!(!replay.agent_redeems_invite);
        let saved: String = sqlx::query_scalar(
            "SELECT dispatch FROM asp_application_dispatch WHERE operation_id=?1",
        )
        .bind(operation.to_string())
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!(saved, dispatch);
        let invites: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM asp_service_invite WHERE application_operation=?1",
        )
        .bind(operation.to_string())
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!(invites, 0);
        return;
    }

    let task_a = task(primary, pool_a, kind_a, &digest_a, &realm, &profile);
    let task_b = task(dependency, pool_b, kind_b, &digest_b, &realm, &profile);
    let code_a = offered(authority.offer(&task_a).await.unwrap());
    let code_b = offered(authority.offer(&task_b).await.unwrap());
    assert_eq!(code_a, plan.service_invites[&primary.to_string()]);
    assert_eq!(code_b, plan.service_invites[&dependency.to_string()]);
    assert_ne!(code_a, code_b);
    let wrong_slot = redeem_proof(&task_b, "dependency", 42, code_a.clone());
    assert!(
        authority
            .redeem(&task_b, &wrong_slot, &[9; 32])
            .await
            .is_err()
    );
    let first = redeem_proof(&task_a, "primary", 41, code_a);
    let key_a = authority
        .redeem(&task_a, &first, &[9; 32])
        .await
        .unwrap()
        .key_id;
    assert_eq!(
        authority
            .redeem(&task_a, &first, &[9; 32])
            .await
            .unwrap()
            .key_id,
        key_a
    );

    sqlx::query("UPDATE asp_service_invite SET expires_at=unixepoch()-1 WHERE service_id=?1")
        .bind(dependency.to_string())
        .execute(db)
        .await
        .unwrap();
    assert!(matches!(
        authority.offer(&task_b).await.unwrap(),
        ServiceAdmission::AwaitingInvite
    ));
    let mut renewal = plan.clone();
    renewal.service_invites = owner_codes([dependency.to_string()]);
    let proof = signed(
        MembershipOp::AuthorizeManagedServices,
        &realm,
        &owner,
        |request| {
            request.managed_plan = Some(renewal.clone());
        },
    );
    authorize_with_delivery("provider.example", &delivery, operation, proof)
        .await
        .unwrap();
    let current = offered(authority.offer(&task_b).await.unwrap());
    assert_ne!(current, code_b);
    let second = redeem_proof(&task_b, "dependency", 42, current);
    let key_b = authority
        .redeem(&task_b, &second, &[9; 32])
        .await
        .unwrap()
        .key_id;
    let slots: Vec<(String, String)> = sqlx::query_as(
        "SELECT package_ref,client_key_id FROM managed_service_client WHERE realm=?1 ORDER BY package_ref",
    ).bind(realm).fetch_all(db).await.unwrap();
    assert_eq!(
        slots,
        vec![("dependency".into(), key_b), ("primary".into(), key_a)]
    );
}
