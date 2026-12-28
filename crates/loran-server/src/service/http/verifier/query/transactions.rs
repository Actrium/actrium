//! Exercise the real read paths with a one-connection pool. The test provider
//! must be able to use the only connection while resolving a deployment.
use super::*;
use issuer::{app_profile::ProviderEndpoints, signer_client_wrapper::create_signer_client};
use platform::{config::verifier::VerifierConfig, storage::db::Database};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const REALM: &str = "app@example.com";
const FRONT: &str = "example.com/front@1.0.0";
const SERVICE: &str = "example.com/service@1.0.0";
const WORKER: &str = "example.com/worker@1.0.0";
const PRIMARY_ID: &str = "2.app@example.com";
const WORKER_ID: &str = "3.app@example.com";

#[derive(Clone, Copy, Debug)]
enum DuringLookup {
    Bound,
    Busy,
    RevokePrimary,
    UpdateProfile,
}

#[derive(Debug)]
struct Provider(SqlitePool, DuringLookup);

#[async_trait::async_trait]
impl BindingProvider for Provider {
    async fn resolve(
        &self,
        _: &ActrId,
        _: u64,
        _: &AppPackageSelection,
    ) -> anyhow::Result<Bindings> {
        let mut conn = self
            .0
            .acquire()
            .await
            .expect("ASP lookup held the main database connection");
        match self.1 {
            DuringLookup::Bound => {}
            DuringLookup::Busy => anyhow::bail!("temporary ASP read failure"),
            DuringLookup::RevokePrimary => {
                sqlx::query("UPDATE actr_acl SET access = 0 WHERE realm = ?")
                    .bind(REALM)
                    .execute(&mut *conn)
                    .await?;
            }
            DuringLookup::UpdateProfile => {
                sqlx::query("UPDATE realm_profile SET sequence = 2, document = json_set(document, '$.sequence', 2) WHERE realm = ?")
                    .bind(REALM).execute(&mut *conn).await?;
            }
        }
        Ok(BTreeMap::from([("worker".into(), WORKER_ID.into())]))
    }
}

fn caller() -> Caller {
    Caller {
        id: ActrId {
            realm: REALM.into(),
            serial_number: 1,
        },
        public_key: [0; 32],
        claims: IdentityClaims {
            actr_type: ActrType::from_program_identity(FRONT).unwrap(),
            member: "m".into(),
            client_key: "k".into(),
            expires_at: u64::MAX,
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn batch_uses_profile_while_detail_rechecks_deployment_authorization() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Database::new(dir.path()).await?;
    db.get_pool().close().await;
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(2))
        .connect_with(SqliteConnectOptions::new().filename(dir.path().join("loran.db")))
        .await?;
    state::init(&pool).await?;
    let config: VerifierConfig = toml::from_str(
        r#"
        default_policy = "bundled-v1"
        [inspection]
        enabled = true
        scope = "app_binding"
    "#,
    )?;
    let policies = Arc::new(config.load(dir.path(), "https://example.com/verifier/v1".into()));
    let digest = policies.default_policy().unwrap().1.unwrap().digest;
    let public_key = ed25519_dalek::SigningKey::from_bytes(&[4; 32]).verifying_key();
    let document = serde_json::json!({
        "schema":"actr.app/v1","sequence":1,"issued_at":"2026-01-01T00:00:00Z",
        "app":{"name":REALM,"display_name":"Demo","status":"active","application_template_id":"demo"},
        "issuer":{"url":"https://example.com/issuer","keys":[]},
        "provider":{"id":"example.com","signaling":[],"ice":[]},
        "policy":{"membership":"invite-only"},
        "signature":{"key_id":"test","algorithm":"Ed25519","value":""},
        "verifier":{"url":policies.url,"public_key":hex::encode(public_key.to_bytes()),"policy_digest":hex::encode(digest)},
        "front_package":"front","primary_package":"primary",
        "packages":{
            "front":{"href":"https://example.com/f","type":FRONT,"sha256":"f".repeat(64),"dependencies":{"service":"primary"}},
            "primary":{"href":"https://example.com/p","type":SERVICE,"sha256":"a".repeat(64),"dependencies":{"worker":"worker"}},
            "worker":{"href":"https://example.com/w","type":WORKER,"sha256":"b".repeat(64)}
        }
    });
    sqlx::raw_sql("
        INSERT INTO realm(name,created_at) VALUES ('app@example.com',0);
        INSERT INTO realm_member(realm,member_id,role,status,created_at) VALUES ('app@example.com','m','owner','active',0);
        INSERT INTO realm_client_key(realm,key_id,public_key,member_id,registered_at) VALUES ('app@example.com','k',zeroblob(32),'m',0);
    ").execute(&pool).await?;
    for (n, kind) in [
        (1, FRONT),
        (2, SERVICE),
        (3, WORKER),
        (4, WORKER),
        (5, FRONT),
        (6, SERVICE),
    ] {
        sqlx::query("INSERT INTO issued_actr_identity(realm,serial_number,actr_type,member_id,client_key_id,issued_at,actr_public_key) VALUES (?,?,?,'m','k',0,zeroblob(32))")
            .bind(REALM).bind(n).bind(kind).execute(&pool).await?;
    }
    sqlx::query("INSERT INTO realm_profile(realm,sequence,digest,document,accepted_at) VALUES (?,1,'test',?,0)")
        .bind(REALM).bind(document.to_string()).execute(&pool).await?;
    sqlx::query("INSERT INTO realm_verifier_policy(realm,policy_version,policy_digest) VALUES (?,'bundled-v1',?)")
        .bind(REALM).bind(digest.as_slice()).execute(&pool).await?;
    sqlx::query(
        "INSERT INTO actr_acl(realm,source_realm,from_type,to_type,access) VALUES (?,?,?,?,1)",
    )
    .bind(REALM)
    .bind(REALM)
    .bind(FRONT)
    .bind(SERVICE)
    .execute(&pool)
    .await?;
    let profiles = AppProfiles::new(
        ProviderEndpoints {
            provider_id: "example.com".into(),
            issuer_url: String::new(),
            signaling: vec![],
            ice: vec![],
            apps_base: String::new(),
            observability_defaults: Default::default(),
        },
        create_signer_client(&Default::default(), "").await?,
        60,
        dir.path().into(),
    );
    let mut server = Verifier {
        bindings: Some(Arc::new(Provider(pool.clone(), DuringLookup::Busy))),
        profiles: Arc::new(profiles),
        policies,
        pool: pool.clone(),
        packages: None,
        runtime_assurance: None,
        nonces: SqliteNonceStorage::new_async(dir.path()).await?,
    };
    let scope = ProfileServiceScope {
        service_actr_id: PRIMARY_ID.into(),
        profile_sequence: 1,
    };
    // Inspect off on a hosted server is an empty managed result, never a
    // signal to fall back to ordinary type-wide candidate enumeration.
    let inspection = Arc::get_mut(&mut server.policies)
        .unwrap()
        .inspection
        .take();
    let lookup = GetProfileBindingRequest {
        scope: Some(scope.clone()),
        policy_digest: digest.to_vec().into(),
        target_type: WORKER.into(),
    };
    assert!(
        binding(&server, caller(), lookup.clone())
            .await
            .unwrap()
            .actr_id
            .is_none()
    );
    let request = GetApplicationAssuranceRequest {
        policy_digest: digest.to_vec().into(),
        service_actr_id: Some(PRIMARY_ID.into()),
        profile_sequence: 1,
        dependency_actr_ids: vec![
            WORKER_ID.into(),
            "4.app@example.com".into(),
            "5.app@example.com".into(),
            "6.app@example.com".into(),
        ],
    };
    // With Inspect disabled, only the bound worker may reach the evidence read.
    // An ASP failure must leave both workers unavailable, even with a live replica.
    for mode in [DuringLookup::Bound, DuringLookup::Busy] {
        server.bindings = Some(Arc::new(Provider(pool.clone(), mode)));
        let batch = application(&server, caller(), request.clone())
            .await
            .unwrap();
        assert_eq!(batch.actrs.len(), 6);
        for row in batch.actrs {
            let denied = matches!(
                row.actr_id.as_str(),
                "4.app@example.com" | "5.app@example.com" | "6.app@example.com"
            ) || (row.actr_id == WORKER_ID && matches!(mode, DuringLookup::Busy));
            let expected = if denied {
                "PERMISSION_DENIED"
            } else {
                "EVIDENCE_UNAVAILABLE"
            };
            assert!(
                matches!(row.outcome, Some(actr_assurance_item::Outcome::UnavailableCode(ref code)) if code == expected),
                "{row:?}"
            );
        }
    }
    Arc::get_mut(&mut server.policies).unwrap().inspection = inspection;
    server.bindings = Some(Arc::new(Provider(
        pool.clone(),
        DuringLookup::RevokePrimary,
    )));
    let detail = actr(
        &server,
        caller(),
        GetActrAssuranceRequest {
            actr_id: WORKER_ID.into(),
            scope: Some(scope.clone()),
            policy_digest: digest.to_vec().into(),
            ..Default::default()
        },
    )
    .await;
    assert!(matches!(detail, Err(Error::Forbidden)));
    sqlx::query("UPDATE actr_acl SET access=1 WHERE realm=?")
        .bind(REALM)
        .execute(&pool)
        .await?;
    server.bindings = Some(Arc::new(Provider(pool, DuringLookup::UpdateProfile)));
    assert!(matches!(
        binding(&server, caller(), lookup).await,
        Err(Error::Changed)
    ));
    Ok(())
}
