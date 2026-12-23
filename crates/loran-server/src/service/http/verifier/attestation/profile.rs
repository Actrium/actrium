//! Recheck the approved App Profile against the local Signer and the current
//! Issuer database at registration, before signing, and on every live read.
use actr_protocol::{
    KeyStatus, RealmSigningKeys,
    app_profile::{
        AppPackageSelection, AppProfile, AppStatus, MAX_APP_PROFILE_BYTES, MembershipMode,
    },
    signed_json,
    verifier::{compute::execution::Deployment, hash_bytes},
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::VerifyingKey;
use issuer::app_profile::{AppProfiles, realm_signing_key_id};
use sqlx::{SqliteConnection, SqlitePool};

#[cfg(test)]
const TEST: &str = "provider.example";

/// Recheck every fixed package in the accepted Profile against the Issuer's
/// immutable pins. A local release may be absent from Publisher; an explicitly
/// withdrawn or conflicting release is never treated as a local one.
pub(super) async fn verify_pins(
    conn: &mut SqliteConnection,
    realm: &str,
    selection: &AppPackageSelection,
) -> Result<()> {
    for package in selection.packages.values() {
        let Some(digest) = package.fixed_digest() else {
            continue;
        };
        let valid: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM realm_package_digest d
                WHERE d.realm=?1 AND d.actr_type=?2 AND d.sha256=?3
                AND NOT EXISTS (
                    SELECT 1 FROM publisher_release r WHERE
                        (r.published_sha256=d.sha256 AND (r.status!='published' OR r.actr_type!=d.actr_type))
                        OR (r.actr_type=d.actr_type AND r.published_sha256 IS NOT NULL AND r.published_sha256!=d.sha256)
                        OR (r.status='withdrawn' AND r.candidate_sha256=d.sha256)
                )
            )",
        )
        .bind(realm)
        .bind(&package.r#type)
        .bind(digest)
        .fetch_one(&mut *conn)
        .await?;
        ensure!(valid, "unpinned, withdrawn or conflicting Profile package");
    }
    Ok(())
}

/// The caller verifies the operator's deployment signature independently.
/// Local provider keys come exclusively from the configured Signer. A key in
/// the candidate document or a self-signed discovery response cannot enroll it.
pub(super) async fn verified(
    pool: &SqlitePool,
    raw: &[u8],
    deployment: &Deployment,
    profiles: &AppProfiles,
) -> Result<AppProfile> {
    ensure!(
        Some(profiles.provider_id()) == deployment.realm.split_once('@').map(|(_, domain)| domain)
            && profiles.holds_key_for(&deployment.realm),
        "untrusted provider for the protected Realm"
    );
    let keys = profiles.ensure_signing_keys().await?;
    verify_current(
        pool,
        raw,
        deployment,
        &profiles.provider_endpoints().issuer_url,
        keys,
    )
    .await
}

async fn verify_current(
    pool: &SqlitePool,
    raw: &[u8],
    deployment: &Deployment,
    issuer_url: &str,
    keys: &RealmSigningKeys,
) -> Result<AppProfile> {
    let domain = actr_protocol::uri::parse_realm_name(&deployment.realm)?
        .domain()
        .to_owned();
    ensure!(
        raw.len() <= MAX_APP_PROFILE_BYTES
            && hash_bytes(raw) == deployment.profile
            && deployment
                .realm
                .split_once('@')
                .is_some_and(|(_, d)| d == domain)
            && deployment.profile_sequence > 0
            && deployment.archive != [0; 32]
            && deployment.generation > 0
            && deployment.generation < (1 << 53),
        "invalid or unapproved application deployment"
    );
    let profile = AppProfile::verify(raw, &deployment.realm, keys)?;
    let signer = keys
        .keys
        .iter()
        .find(|k| k.id == profile.signature.key_id)
        .context("missing current Realm signing key")?;
    let signing_bytes: [u8; 32] = STANDARD
        .decode(&signer.public_key)?
        .try_into()
        .ok()
        .context("invalid Realm signing key")?;
    ensure!(
        signer.id == realm_signing_key_id(&domain)
            && signer.status == KeyStatus::Active
            && !VerifyingKey::from_bytes(&signing_bytes)?.is_weak()
            && profile.provider.id == domain
            && profile.issuer.url == issuer_url
            && profile.sequence == deployment.profile_sequence
            && profile.app.status == AppStatus::Active
            && profile.policy.membership == MembershipMode::InviteOnly,
        "wrong Realm signer, provider, sequence or membership"
    );
    {
        let verifier = profile
            .verifier
            .as_ref()
            .context("missing signed Verifier")?;
        ensure!(
            verifier.key().map_err(anyhow::Error::msg)?.to_bytes() == deployment.verifier,
            "unexpected Realm verifier"
        );
    }
    let selection = profile
        .selection
        .as_ref()
        .context("missing protected package selection")?;
    selection.check().map_err(anyhow::Error::msg)?;
    let service = selection
        .packages
        .get(&deployment.package_ref)
        .context("missing approved Service reference")?;
    let archive = hex::encode(deployment.archive);
    ensure!(
        service.extensions.get("measured_rpc") == Some(&serde_json::Value::Bool(true))
            && deployment.package_ref != selection.front_package
            && service.fixed_digest() == Some(archive.as_str())
            && selection
                .packages
                .values()
                .filter(|package| package.r#type == service.r#type)
                .count()
                == 1,
        "unapproved Service selection"
    );

    // Profiles are stored verbatim. An operator export may differ in JSON
    // formatting, so validate each byte digest and compare the entire signed
    // document, including every extension and the detached signature.
    let mut tx = pool.begin().await?;
    let (document, digest, key_id, public): (String, String, i64, String) = sqlx::query_as(
        "SELECT p.document,p.digest,i.key_id,i.public_key FROM realm_profile p
         JOIN realm r ON r.name=p.realm AND r.status='active' AND r.enabled=1
           AND (r.expires_at IS NULL OR r.expires_at>unixepoch())
         JOIN realm_issuer_key i ON i.realm=p.realm AND i.state='current'
         JOIN realm_package_digest s ON s.realm=p.realm AND s.actr_type=?3 AND s.sha256=?4
         WHERE p.realm=?1 AND p.sequence=?2",
    )
    .bind(&deployment.realm)
    .bind(i64::try_from(profile.sequence)?)
    .bind(&service.r#type)
    .bind(archive)
    .fetch_optional(&mut *tx)
    .await?
    .context("inactive Realm, superseded Profile or unpinned release")?;
    let issuer = profile
        .issuer_key(key_id.try_into()?)
        .context("missing current issuer key")?;
    ensure!(
        issuer.status == KeyStatus::Active
            && issuer.public_key == public
            && document.len() <= MAX_APP_PROFILE_BYTES
            && hex::encode(hash_bytes(document.as_bytes())) == digest
            && signed_json::parse(document.as_bytes())? == signed_json::parse(raw)?,
        "Profile no longer matches accepted issuer state"
    );
    verify_pins(&mut tx, &deployment.realm, selection).await?;
    tx.commit().await?;
    Ok(profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use actr_protocol::app_profile::{jcs, sign_document};
    use ed25519_dalek::{Signer, SigningKey};
    use issuer::app_profile::unsigned_realm_signing_keys;
    use serde_json::{Value, json};
    use uuid::Uuid;

    const ISSUER: &str = "https://provider.example/issuer";
    const SERVICE: &str = "example.org/service@1.0.0";
    const PRIMARY: &str = "example.org/gateway@1.0.0";
    const WORKER: &str = "example.org/worker@1.0.0";
    const FRONT: &str = "example.org/client@1.0.0";

    struct Fixture {
        pool: SqlitePool,
        keys: RealmSigningKeys,
        raw: Vec<u8>,
        deployment: Deployment,
    }

    fn sign(value: &mut Value, seed: u8) -> Vec<u8> {
        sign_document(
            value,
            &realm_signing_key_id(TEST),
            &SigningKey::from_bytes(&[seed; 32]),
        );
        serde_json::to_vec_pretty(value).unwrap()
    }

    impl Fixture {
        async fn new() -> Result<Self> {
            let provider = SigningKey::from_bytes(&[1; 32]);
            let (mut keys, payload) = unsigned_realm_signing_keys(
                &realm_signing_key_id(TEST),
                provider.verifying_key().as_bytes(),
            );
            keys.signature.value = STANDARD.encode(provider.sign(payload.as_bytes()).to_bytes());
            let issuer =
                STANDARD.encode(SigningKey::from_bytes(&[2; 32]).verifying_key().as_bytes());
            let realm = format!("k7m2q9xh@{TEST}");
            let mut doc = json!({
                "schema":"actr.app/v1","sequence":7,
                "app":{"name":realm,"display_name":"Fixture","status":"active","application_template_id":"demo"},
                "issuer":{"url":ISSUER,"keys":[{"id":"3","algorithm":"Ed25519","public_key":issuer,"status":"active"}]},
                "provider":{"id":TEST,"signaling":[],"ice":[]},
                "policy":{"membership":"invite-only"},"issued_at":"2026-01-01T00:00:00Z",
                "verifier":{"url":"https://provider.example/verifier/v1","policy_digest":hex::encode([17;32]),"public_key":hex::encode(SigningKey::from_bytes(&[19;32]).verifying_key().to_bytes())},
                "primary_package":"primary","front_package":"front",
                "packages":{
                    "primary":{"type":PRIMARY,"href":"https://provider.example/gateway.actr","sha256":hex::encode([6;32]),"dependencies":{"model":"service"}},
                    "service":{"measured_rpc":true,"type":SERVICE,"href":format!("https://provider.example/packages/{}.actr",hex::encode([8;32])),"sha256":hex::encode([8;32]),"dependencies":{"worker":"worker"}},
                    "worker":{"measured_rpc":true,"type":WORKER,"href":"https://provider.example/worker.actr","sha256":hex::encode([7;32])},
                    "front":{"type":FRONT,"href":format!("https://provider.example/packages/{}.actr",hex::encode([9;32])),"sha256":hex::encode([9;32]),
                        "dependencies":{"service":"primary"}}
                },
                "x-extra":{"version":11}
            });
            let raw = sign(&mut doc, 1);
            let canonical = jcs(&doc);
            let deployment = Deployment {
                realm: realm.clone(),
                service: Uuid::new_v4(),
                pool: Uuid::new_v4(),
                profile: hash_bytes(&raw),
                profile_sequence: 7,
                package_ref: "service".into(),
                archive: [8; 32],
                release: [10; 32],
                manifest: [11; 32],
                model: [12; 32],
                guest: [13; 32],
                reference: [14; 32],
                hardware_profile: [15; 32],
                inventory: [16; 32],
                device: [17; 32],
                launcher: SigningKey::from_bytes(&[18; 32]).verifying_key().to_bytes(),
                verifier: SigningKey::from_bytes(&[19; 32]).verifying_key().to_bytes(),
                generation: 1,
            };
            let pool = sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .connect("sqlite::memory:")
                .await?;
            sqlx::raw_sql(
                "CREATE TABLE realm(name TEXT, status TEXT, enabled INTEGER, expires_at INTEGER);
                 CREATE TABLE realm_profile(realm TEXT,sequence INTEGER,document TEXT,digest TEXT);
                 CREATE TABLE realm_issuer_key(realm TEXT,key_id INTEGER,public_key TEXT,state TEXT);
                 CREATE TABLE realm_package_digest(realm TEXT,actr_type TEXT,sha256 TEXT);
                 CREATE TABLE publisher_release(actr_type TEXT,candidate_sha256 TEXT,published_sha256 TEXT,status TEXT);"
            ).execute(&pool).await?;
            sqlx::query("INSERT INTO realm VALUES (?,'active',1,NULL)")
                .bind(&realm)
                .execute(&pool)
                .await?;
            sqlx::query("INSERT INTO realm_profile VALUES (?,7,?,?)")
                .bind(&realm)
                .bind(&canonical)
                .bind(hex::encode(hash_bytes(canonical.as_bytes())))
                .execute(&pool)
                .await?;
            sqlx::query("INSERT INTO realm_issuer_key VALUES (?,3,?,'current')")
                .bind(&realm)
                .bind(issuer)
                .execute(&pool)
                .await?;
            for (kind, digest) in [
                (PRIMARY, [6; 32]),
                (WORKER, [7; 32]),
                (SERVICE, [8; 32]),
                (FRONT, [9; 32]),
            ] {
                sqlx::query("INSERT INTO realm_package_digest VALUES (?,?,?)")
                    .bind(&realm)
                    .bind(kind)
                    .bind(hex::encode(digest))
                    .execute(&pool)
                    .await?;
            }
            Ok(Self {
                pool,
                keys,
                raw,
                deployment,
            })
        }

        async fn check(&self) -> Result<AppProfile> {
            verify_current(&self.pool, &self.raw, &self.deployment, ISSUER, &self.keys).await
        }
    }

    #[tokio::test]
    async fn verifies_original_bytes_and_rechecks_active_selection() -> Result<()> {
        let f = Fixture::new().await?;
        let profile = f.check().await?;
        assert_eq!(profile.document(), f.raw);
        // Even a correctly signed package is ineligible without measured_rpc.
        let unmarked = Deployment {
            package_ref: "primary".into(),
            archive: [6; 32],
            ..f.deployment.clone()
        };
        assert!(
            verify_current(&f.pool, &f.raw, &unmarked, ISSUER, &f.keys)
                .await
                .is_err()
        );
        // The same signed Profile can independently scope another non-Front
        // Service. A separate operator release is still required by the router.
        let other = Deployment {
            package_ref: "worker".into(),
            archive: [7; 32],
            ..f.deployment.clone()
        };
        verify_current(&f.pool, &f.raw, &other, ISSUER, &f.keys).await?;
        for mutation in [
            "UPDATE realm SET status='retired'",
            "UPDATE realm SET enabled=0",
            "UPDATE realm SET expires_at=1",
            "UPDATE realm_profile SET sequence=8",
            "UPDATE realm_profile SET digest='untrusted'",
            "UPDATE realm_issuer_key SET state='next'",
            "UPDATE realm_issuer_key SET public_key='wrong'",
            "DELETE FROM realm_package_digest WHERE actr_type LIKE '%service%'",
            "UPDATE realm_package_digest SET sha256='changed' WHERE actr_type LIKE '%service%'",
            "DELETE FROM realm_package_digest WHERE actr_type LIKE '%client%'",
            "UPDATE realm_package_digest SET sha256='changed' WHERE actr_type LIKE '%client%'",
            "UPDATE realm_package_digest SET realm='other' WHERE actr_type LIKE '%client%'",
            "DELETE FROM realm_package_digest WHERE actr_type LIKE '%gateway%'",
            "DELETE FROM realm_package_digest WHERE actr_type LIKE '%worker%'",
            "INSERT INTO publisher_release SELECT actr_type,sha256,NULL,'withdrawn' FROM realm_package_digest WHERE actr_type LIKE '%worker%'",
        ] {
            let f = Fixture::new().await?;
            sqlx::query(mutation).execute(&f.pool).await?;
            assert!(f.check().await.is_err(), "accepted {mutation}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn duplicated_target_type_is_ambiguous_even_with_the_same_digest() -> Result<()> {
        let mut f = Fixture::new().await?;
        let mut document = signed_json::parse(&f.raw)?;
        document["packages"]["duplicate"] = document["packages"]["service"].clone();
        f.raw = sign(&mut document, 1);
        f.deployment.profile = hash_bytes(&f.raw);
        let canonical = jcs(&document);
        sqlx::query("UPDATE realm_profile SET document=?,digest=?")
            .bind(&canonical)
            .bind(hex::encode(hash_bytes(canonical.as_bytes())))
            .execute(&f.pool)
            .await?;
        assert!(f.check().await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn independent_issuer_and_operator_pins_are_both_required() -> Result<()> {
        let mut f = Fixture::new().await?;
        f.raw.push(b'\n');
        assert!(f.check().await.is_err());
        f.raw.pop();
        let mut bad = signed_json::parse(&f.raw)?;
        f.raw = sign(&mut bad, 5);
        f.deployment.profile = hash_bytes(&f.raw);
        assert!(f.check().await.is_err());
        // Even a valid signature under the trusted key is insufficient
        // when a signed extension differs from the current database record.
        bad["x-extra"]["version"] = json!(12);
        f.raw = sign(&mut bad, 1);
        f.deployment.profile = hash_bytes(&f.raw);
        assert!(f.check().await.is_err());
        let f = Fixture::new().await?;
        for deployment in [
            Deployment {
                package_ref: "front".into(),
                ..f.deployment.clone()
            },
            Deployment {
                package_ref: "primary".into(),
                ..f.deployment.clone()
            },
            Deployment {
                package_ref: "missing".into(),
                ..f.deployment.clone()
            },
            Deployment {
                profile_sequence: 8,
                ..f.deployment.clone()
            },
            Deployment {
                realm: "foreign@example.org".into(),
                ..f.deployment.clone()
            },
            Deployment {
                archive: [48; 32],
                ..f.deployment.clone()
            },
            Deployment {
                generation: 0,
                ..f.deployment.clone()
            },
        ] {
            assert!(
                verify_current(&f.pool, &f.raw, &deployment, ISSUER, &f.keys)
                    .await
                    .is_err()
            );
        }
        assert!(
            verify_current(
                &f.pool,
                &f.raw,
                &f.deployment,
                "https://other.example/issuer",
                &f.keys
            )
            .await
            .is_err()
        );
        Ok(())
    }
}
