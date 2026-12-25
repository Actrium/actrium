//! The outer Verifier authenticates the launcher and consumes its signed
//! one-time challenge. Only the ASP store can grant a generation or deadline.
use actr_protocol::{
    signed_json,
    verifier::{decode_digest, hash_bytes, now_ms},
};
use anyhow::{Context, Result, ensure};
use loran_asp::{
    protocol::{
        Package,
        accelerator::{Lease, NO_EXPIRY_MS, Observation, Owner, is_expired},
    },
    store::{
        Store,
        accelerator::{self, State},
    },
};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    owner: Owner,
    lease: Option<Lease>,
    device_digest: [u8; 32],
    deployment_digest: [u8; 32],
    challenge: [u8; 32],
    cleanup: Option<Cleanup>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cleanup {
    cgroup_drained: bool,
    nodes_removed: bool,
    engine_idle: bool,
}

#[derive(Clone)]
pub(super) struct Slots {
    store: Arc<Store>,
    pool_id: Uuid,
    service_id: Uuid,
    realm: String,
    approved_profile: Arc<Value>,
    approved_package: Arc<Value>,
    release_digest: [u8; 32],
    device_digest: [u8; 32],
    deployment_digest: [u8; 32],
    gate: Arc<Mutex<()>>,
}

impl Slots {
    pub(super) fn new(
        store: Arc<Store>,
        pool_id: Uuid,
        service_id: Uuid,
        document: &[u8],
        package: &Package,
        device_digest: [u8; 32],
        deployment_digest: [u8; 32],
    ) -> Result<Self> {
        // The router authenticated the entire Profile and selected Service.
        // Pin both across changes to the ASP database.
        let profile = signed_json::parse(document)?;
        let realm = profile["app"]["name"]
            .as_str()
            .context("missing approved Realm")?
            .to_owned();
        let release_digest =
            decode_digest(&package.service.sha256).context("invalid Service digest")?;
        ensure!(
            !pool_id.is_nil()
                && !service_id.is_nil()
                && !realm.trim().is_empty()
                && package.front.is_none()
                && release_digest != [0; 32]
                && device_digest != [0; 32]
                && deployment_digest != [0; 32],
            "incomplete accelerator assignment"
        );
        Ok(Self {
            store,
            pool_id,
            service_id,
            realm,
            approved_profile: Arc::new(profile),
            approved_package: Arc::new(serde_json::to_value(package)?),
            release_digest,
            device_digest,
            deployment_digest,
            gate: Arc::new(Mutex::new(())),
        })
    }

    async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Slots) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        // Serialize time sampling with SQL. Keep the guard in the worker so
        // canceling a waiting HTTP request cannot reorder ASP timestamps.
        let slots = self.clone();
        let guard = self.gate.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            f(&slots)
        })
        .await?
    }

    fn check_owner(&self, owner: &Owner) -> Result<()> {
        owner.validate()?;
        ensure!(
            owner.pool_id == self.pool_id
                && owner.service_id == self.service_id
                && owner.release_digest == self.release_digest,
            "accelerator owner outside configured assignment"
        );
        Ok(())
    }

    fn check_placement(&self) -> Result<()> {
        // ASP authenticates this profile during provisioning. Recheck the
        // selected application and package here; accelerator transactions
        // check the claimed Start/Restart, revision, pool, profile and state.
        let service = self.store.service(self.service_id)?;
        let deployment = service
            .deployment
            .as_ref()
            .context("missing ASP deployment")?;
        let document = deployment
            .realm_profile
            .as_deref()
            .context("missing deployed profile")?;
        let profile = signed_json::parse(document.as_bytes())?;
        ensure!(
            service.realm.as_ref() == Some(&self.realm)
                && deployment.realm == self.realm
                && profile == *self.approved_profile
                && serde_json::to_value(&service.package)? == *self.approved_package
                && serde_json::to_value(&deployment.package)? == *self.approved_package
                && service
                    .application
                    .as_ref()
                    .is_none_or(|app| app.signed_profile.as_deref() == Some(document))
                && profile["app"]["name"] == self.realm
                && profile["app"]["status"] == "active"
                && profile["policy"]["membership"]
                    == if deployment.open_join {
                        "open"
                    } else {
                        "invite-only"
                    }
                && deployment.profile_sequence > 0
                && profile["sequence"] == deployment.profile_sequence,
            "wrong ASP application or profile"
        );
        ensure!(
            self.store
                .pools()?
                .iter()
                .any(|pool| pool.id == self.pool_id && pool.enabled && pool.online),
            "ASP pool offline"
        );
        Ok(())
    }

    /// Re-read the current ASP token, including any authoritative renewal.
    pub(super) async fn current(&self, owner: &Owner, generation: u64) -> Result<Lease> {
        self.check_owner(owner)?;
        let owner = *owner;
        self.blocking(move |slots| {
            slots.check_placement()?;
            let (lease, state) =
                accelerator::status(&slots.store, slots.pool_id, owner.slot, now_ms())?
                    .context("missing accelerator assignment")?;
            ensure!(
                state == State::Active
                    && lease.owner == owner
                    && lease.generation == generation
                    && !is_expired(lease.expires_at_ms, now_ms()),
                "inactive accelerator generation"
            );
            Ok(lease)
        })
        .await
    }

    /// Fence an allocation when the signed response or current authorization
    /// could not be confirmed. The launcher may recover the exact generation.
    pub(super) async fn quarantine_unanswered(
        &self,
        op: &str,
        request: &Value,
        result: &Value,
    ) -> Result<()> {
        if op == "acquire" {
            let lease = result
                .get("observation")
                .and_then(|value| value.get("lease"))
                .context("missing allocated lease")?;
            let mut fenced = request.clone();
            fenced["lease"] = lease.clone();
            self.handle("quarantine", &fenced)
                .await
                .context("failed to quarantine an uncertain lease")?;
        }
        Ok(())
    }

    pub(super) async fn handle(&self, op: &str, body: &Value) -> Result<Observation> {
        ensure!(
            body["owner"].is_object()
                && body.get("lease").is_some()
                && (body["lease"].is_null() || body["lease"]["owner"].is_object())
                && (body["cleanup"].is_null() || body["cleanup"].is_object()),
            "invalid accelerator request"
        );
        let request: Request = serde_json::from_value(body.clone())?;
        self.check_owner(&request.owner)?;
        ensure!(
            request.challenge != [0; 32]
                && request.device_digest == self.device_digest
                && request.deployment_digest == self.deployment_digest
                && (op == "release") == request.cleanup.is_some()
                && request
                    .lease
                    .is_none_or(|lease| lease.owner == request.owner),
            "inconsistent accelerator request"
        );
        let op = op.to_owned();
        self.blocking(move |slots| slots.execute(&op, request))
            .await
    }

    fn execute(&self, op: &str, request: Request) -> Result<Observation> {
        let revoked = matches!(op, "revoke" | "fence-generation" | "quarantine" | "release");
        // Even after a failed cold start clears the deployment, allow only
        // the exact stored token to fence or clean up that same generation.
        if !revoked {
            self.check_placement()?;
        }
        let now = now_ms();
        let store = &self.store;
        let proof = accelerator::CleanupProof {
            scope: hash_bytes(
                &[
                    b"actrium/device-cleanup-scope/1".as_slice(),
                    &self.device_digest,
                    &self.deployment_digest,
                ]
                .concat(),
            ),
            challenge: request.challenge,
        };
        let lease = match (op, request.lease) {
            ("acquire", None) => accelerator::acquire(store, request.owner, now, NO_EXPIRY_MS)?,
            ("status", Some(lease)) => accelerator::current_generation(store, lease, now)?,
            ("revoke", Some(lease)) => {
                accelerator::revoke(store, lease, now, proof)?;
                lease
            }
            ("fence-generation", Some(lease)) => {
                accelerator::fence_generation(store, lease, now, proof)?
            }
            ("quarantine", Some(lease)) => {
                accelerator::cleanup(store, lease, now, accelerator::Cleanup::Quarantine)?;
                lease
            }
            ("release", Some(lease)) => {
                let cleanup = request.cleanup.context("missing cleanup")?;
                ensure!(
                    cleanup.cgroup_drained && cleanup.nodes_removed && cleanup.engine_idle,
                    "release requires complete cleanup"
                );
                accelerator::cleanup(store, lease, now, accelerator::Cleanup::Release(proof))?;
                lease
            }
            _ => anyhow::bail!("invalid accelerator operation or token"),
        };
        ensure!(
            revoked || !is_expired(lease.expires_at_ms, now_ms()),
            "expired accelerator token"
        );
        let observation = Observation {
            lease,
            observed_at_ms: now,
            device_digest: self.device_digest,
            deployment_digest: self.deployment_digest,
            challenge: request.challenge,
            revoked,
        };
        observation.signing_input()?;
        Ok(observation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};

    // Use the real ASP schema and transactions without provisioning a live agent.
    struct Fixture {
        slots: Slots,
        owner: Owner,
        db: SqliteConnection,
        _dir: tempfile::TempDir,
    }

    async fn fixture() -> Result<Fixture> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("asp.db");
        let store = Arc::new(Store::open(&path)?);
        let mut db =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(path)).await?;
        let owner = Owner {
            pool_id: Uuid::new_v4(),
            service_id: Uuid::new_v4(),
            operation_id: Uuid::new_v4(),
            instance_id: Uuid::new_v4(),
            revision: 1,
            slot: 0,
            release_digest: [0xab; 32],
        };
        let realm = "slot@test.example";
        let profile = json!({
            "app":{"name":realm,"status":"active"},"sequence":1,
            "primary_package":"service","front_package":"front","policy":{"membership":"invite-only"},
            "packages":{
                "service":{"sha256":hex::encode(owner.release_digest),"type":"example.org/model@1.0.0","href":"https://test.example/service.actr"},
                "front":{"sha256":hex::encode([0xcd;32]),"type":"example.org/client@1.0.0","href":"https://test.example/front.actr","dependencies":{"service":"service"}}
            }
        }).to_string();
        let package = json!({
            "name":"test","profile":"actr.container/1",
            "service":{"actor_type":"example.org/model@1.0.0","public_key":"fixture",
                       "key_id":"key","sha256":hex::encode(owner.release_digest)},
            "front":null
        });
        let capacity = json!({
            "backend":"vm","profiles":["actr.container/1"],"architecture":"x86_64",
            "cpu_millis":1000,"memory_bytes":1024,"storage_bytes":1024
        });
        let service = json!({
            "id":owner.service_id,"pool_id":owner.pool_id,"name":"test","package":package,
            "state":"pending","revision":owner.revision,"realm":realm,
            "application":{"signed_profile":profile},
            "deployment":{"package":package,"realm":realm,"realm_profile":profile,
                "issuer":"","signaling":"","ice_urls":[],"service_href":"","open_join":false,"generate_peer_acl":true,
                "profile_sequence":1,"cpu_millis":1000,"memory_bytes":1024,"storage_bytes":1024}
        });
        let operation = json!({
            "id":owner.operation_id,"service_id":owner.service_id,"revision":owner.revision,
            "action":"start","phase":"running","detail":"","needs_realm":false,"claimed":true
        });
        sqlx::query("INSERT INTO pools VALUES (?,'test','certificate',1,?,?)")
            .bind(owner.pool_id.to_string())
            .bind(capacity.to_string())
            .bind(i64::try_from(now_ms() / 1000)?)
            .execute(&mut db)
            .await?;
        sqlx::query("INSERT INTO services VALUES (?,?)")
            .bind(owner.service_id.to_string())
            .bind(service.to_string())
            .execute(&mut db)
            .await?;
        sqlx::query("INSERT INTO operations VALUES (?,?,?,NULL)")
            .bind(owner.operation_id.to_string())
            .bind(owner.service_id.to_string())
            .bind(operation.to_string())
            .execute(&mut db)
            .await?;
        let slots = Slots::new(
            store,
            owner.pool_id,
            owner.service_id,
            profile.as_bytes(),
            &serde_json::from_value(package)?,
            [2; 32],
            [3; 32],
        )?;
        Ok(Fixture {
            slots,
            owner,
            db,
            _dir: dir,
        })
    }

    fn body(owner: Owner, lease: Option<Lease>) -> Value {
        json!({"owner":owner,"lease":lease,"challenge":([1u8;32]),
            "device_digest":([2u8;32]),"deployment_digest":([3u8;32])})
    }

    fn witness(lease: Lease) -> Value {
        let mut request = body(lease.owner, Some(lease));
        request["challenge"] = json!(([4u8; 32]));
        request["cleanup"] = json!({"cgroup_drained":true,"nodes_removed":true,"engine_idle":true});
        request
    }

    #[tokio::test]
    async fn unanswered_allocation_is_quarantined_and_can_be_cleaned() -> Result<()> {
        let Fixture {
            slots, owner, _dir, ..
        } = fixture().await?;
        let request = body(owner, None);
        let observation = slots.handle("acquire", &request).await?;
        let lease = observation.lease;
        slots
            .quarantine_unanswered("acquire", &request, &json!({"observation":observation}))
            .await?;
        assert_eq!(
            accelerator::status(&slots.store, owner.pool_id, 0, now_ms())?
                .unwrap()
                .1,
            State::Quarantined
        );
        assert!(slots.current(&owner, lease.generation).await.is_err());
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let revoke = body(owner, Some(lease));
        assert!(slots.handle("revoke", &revoke).await?.revoked);
        assert!(slots.handle("release", &witness(lease)).await?.revoked);
        assert_eq!(
            accelerator::status(&slots.store, owner.pool_id, 0, now_ms())?
                .unwrap()
                .1,
            State::Released
        );
        Ok(())
    }

    #[tokio::test]
    async fn observe_a_combined_renewal_without_a_second_renewal() -> Result<()> {
        let Fixture {
            slots,
            owner,
            mut db,
            _dir,
        } = fixture().await?;
        let acquire = body(owner, None);
        let (first, retry) = tokio::join!(
            slots.handle("acquire", &acquire),
            slots.handle("acquire", &acquire)
        );
        let first = first?;
        assert!(!first.revoked);
        let lease = first.lease;
        assert_eq!(retry?.lease, lease);
        assert_eq!(lease.expires_at_ms, NO_EXPIRY_MS);
        let request = body(owner, Some(lease));
        assert!(!slots.handle("status", &request).await?.revoked);
        sqlx::query("UPDATE services SET document=json_set(document,'$.state','running')")
            .execute(&mut db)
            .await?;
        sqlx::query("UPDATE operations SET document=json_set(document,'$.phase','succeeded')")
            .execute(&mut db)
            .await?;
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
        let issued = now_ms();
        assert_eq!(
            loran_asp::store::runtime_projection::renew_with_admission(
                &mut tx,
                lease,
                issued,
                NO_EXPIRY_MS,
                i64::try_from(issued)?,
            )
            .await?,
            0
        );
        tx.commit().await?;
        let observed = slots.handle("status", &request).await?;
        assert!(!observed.revoked);
        assert_eq!(observed.lease, lease);
        assert_eq!(slots.current(&owner, lease.generation).await?, lease);
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
        let issued = now_ms();
        loran_asp::store::runtime_projection::renew_with_admission(
            &mut tx,
            lease,
            issued,
            issued + 60_000,
            i64::try_from(issued)?,
        )
        .await?;
        tx.commit().await?;
        let renewed = slots.handle("status", &request).await?;
        assert!(!renewed.revoked);
        assert_eq!(renewed.lease.expires_at_ms, issued + 60_000);
        assert_eq!(
            slots.current(&owner, lease.generation).await?,
            renewed.lease
        );
        assert!(slots.current(&owner, lease.generation + 1).await.is_err());
        for op in ["renew", "revoke", "quarantine"] {
            assert!(slots.handle(op, &request).await.is_err());
        }
        assert!(
            slots
                .handle(
                    "acquire",
                    &body(
                        Owner {
                            instance_id: Uuid::new_v4(),
                            ..owner
                        },
                        None
                    )
                )
                .await
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn switching_only_the_front_denies_observation_but_preserves_cleanup() -> Result<()> {
        let Fixture {
            slots,
            owner,
            mut db,
            _dir,
        } = fixture().await?;
        let lease = slots.handle("acquire", &body(owner, None)).await?.lease;
        let request = body(owner, Some(lease));
        // Change both stored copies, leaving the Service digest and generation intact.
        sqlx::query("UPDATE services SET document=replace(document,?1,?2)")
            .bind(hex::encode([0xcd; 32]))
            .bind(hex::encode([0xce; 32]))
            .execute(&mut db)
            .await?;
        assert!(slots.current(&owner, lease.generation).await.is_err());
        assert!(slots.handle("status", &request).await.is_err());
        assert!(slots.handle("revoke", &request).await?.revoked);
        assert!(slots.handle("release", &witness(lease)).await?.revoked);
        Ok(())
    }

    #[tokio::test]
    async fn revoked_slot_requires_separate_exact_cleanup_even_after_failure() -> Result<()> {
        let Fixture {
            slots,
            owner,
            mut db,
            _dir,
        } = fixture().await?;
        let lease = slots.handle("acquire", &body(owner, None)).await?.lease;
        let request = body(owner, Some(lease));
        let clean = witness(lease);
        assert!(slots.handle("release", &clean).await.is_err());
        sqlx::query("UPDATE services SET document=json_set(document,'$.state','failed','$.deployment',NULL,'$.pool_id',NULL)").execute(&mut db).await?;
        sqlx::query("UPDATE operations SET document=json_set(document,'$.phase','failed')")
            .execute(&mut db)
            .await?;
        assert!(slots.current(&owner, lease.generation).await.is_err());
        assert!(slots.handle("release", &clean).await.is_err());
        assert!(slots.handle("revoke", &request).await?.revoked);
        assert!(slots.handle("status", &request).await.is_err());
        assert!(slots.handle("release", &request).await.is_err());
        let mut invalid = clean.clone();
        invalid["challenge"] = request["challenge"].clone();
        assert!(slots.handle("release", &invalid).await.is_err());
        for key in ["engine_idle", "nodes_removed", "cgroup_drained"] {
            let mut invalid = clean.clone();
            invalid["cleanup"][key] = json!(false);
            assert!(slots.handle("release", &invalid).await.is_err());
        }
        assert!(
            slots
                .handle(
                    "release",
                    &witness(Lease {
                        generation: lease.generation + 1,
                        ..lease
                    })
                )
                .await
                .is_err()
        );
        assert!(slots.handle("quarantine", &request).await?.revoked);
        assert_eq!(
            accelerator::status(&slots.store, owner.pool_id, 0, now_ms())?,
            Some((lease, State::Quarantined))
        );
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        assert!(slots.handle("release", &clean).await?.revoked);
        assert_eq!(
            accelerator::status(&slots.store, owner.pool_id, 0, now_ms())?,
            Some((lease, State::Released))
        );
        Ok(())
    }

    #[tokio::test]
    async fn superseding_operation_waits_for_cleanup_and_rejects_stale_tokens() -> Result<()> {
        let Fixture {
            slots,
            owner,
            mut db,
            _dir,
        } = fixture().await?;
        let first = slots.handle("acquire", &body(owner, None)).await?.lease;
        let next = Owner {
            operation_id: Uuid::new_v4(),
            instance_id: Uuid::new_v4(),
            revision: owner.revision + 1,
            ..owner
        };
        sqlx::query("UPDATE services SET document=json_set(document,'$.revision',2)")
            .execute(&mut db)
            .await?;
        sqlx::query("INSERT INTO operations SELECT ?1,service_id,json_set(document,'$.id',?1,'$.revision',2,'$.action','restart'),NULL FROM operations")
            .bind(next.operation_id.to_string()).execute(&mut db).await?;
        let acquire = body(next, None);
        let old = body(owner, Some(first));
        assert!(slots.handle("acquire", &acquire).await.is_err());
        assert!(slots.handle("revoke", &old).await?.revoked);
        assert!(slots.handle("acquire", &acquire).await.is_err());
        // A reopened authority retains the exact fence. The old fence
        // challenge is still invalid as a cleanup challenge.
        let slots = Slots {
            store: Arc::new(Store::open(&_dir.path().join("asp.db"))?),
            gate: Arc::new(Mutex::new(())),
            ..slots
        };
        let replacement = Slots {
            deployment_digest: [12; 32],
            ..slots.clone()
        };
        let mut different = witness(first);
        different["deployment_digest"] = json!(([12u8; 32]));
        assert!(replacement.handle("release", &different).await.is_err());
        let mut different_fence = old.clone();
        different_fence["deployment_digest"] = different["deployment_digest"].clone();
        assert!(
            replacement
                .handle("revoke", &different_fence)
                .await
                .is_err()
        );

        let mut repeated = witness(first);
        repeated["challenge"] = old["challenge"].clone();
        assert!(slots.handle("release", &repeated).await.is_err());
        slots.handle("release", &witness(first)).await?;
        let mut acknowledged = witness(first);
        acknowledged["challenge"] = json!(([5u8; 32]));
        slots.handle("release", &acknowledged).await?;
        let second = slots.handle("acquire", &acquire).await?.lease;
        assert!(second.generation > first.generation);
        assert!(slots.handle("release", &witness(first)).await.is_err());
        assert!(slots.handle("revoke", &old).await.is_err());
        assert_eq!(slots.current(&next, second.generation).await?, second);
        Ok(())
    }

    #[tokio::test]
    async fn reject_bad_scope_or_unassigned_dispatch() -> Result<()> {
        let Fixture {
            slots,
            owner,
            mut db,
            _dir,
        } = fixture().await?;
        let request = body(owner, None);
        for field in ["challenge", "device_digest", "deployment_digest"] {
            let mut invalid = request.clone();
            invalid[field] = json!(([0u8; 32]));
            assert!(slots.handle("acquire", &invalid).await.is_err());
        }
        for owner in [
            Owner {
                revision: 2,
                ..owner
            },
            Owner {
                release_digest: [7; 32],
                ..owner
            },
            Owner {
                operation_id: Uuid::new_v4(),
                ..owner
            },
            Owner {
                pool_id: Uuid::new_v4(),
                ..owner
            },
            Owner {
                service_id: Uuid::new_v4(),
                ..owner
            },
        ] {
            assert!(slots.handle("acquire", &body(owner, None)).await.is_err());
        }
        for statement in [
            "UPDATE pools SET last_seen=0",
            "UPDATE operations SET document=json_set(document,'$.claimed',json('false'))",
            "UPDATE services SET document=json_set(document,'$.realm','foreign')",
            "UPDATE services SET document=json_set(document,'$.deployment.realm','foreign')",
            "UPDATE services SET document=json_set(document,'$.deployment.profile_sequence',2)",
            "UPDATE services SET document=json_set(document,'$.deployment.open_join',json('true'))",
            "UPDATE services SET document=json_set(document,'$.package.service.actor_type','foreign')",
            "UPDATE services SET document=json_set(document,'$.application.signed_profile','foreign')",
            "UPDATE services SET document=json_set(document,'$.deployment.package.service.sha256','foreign')",
            "UPDATE services SET document=json_set(document,'$.deployment.package.front',json('{\"actor_type\":\"foreign\"}'))",
            "UPDATE services SET document=replace(document,'front.actr','replaced.actr')",
        ] {
            let Fixture {
                slots,
                owner,
                mut db,
                _dir,
            } = fixture().await?;
            sqlx::query(statement).execute(&mut db).await?;
            assert!(
                slots.handle("acquire", &body(owner, None)).await.is_err(),
                "{statement}"
            );
        }
        let lease = slots.handle("acquire", &request).await?.lease;
        sqlx::query("UPDATE accelerator_leases SET issued_ms=1, expires_ms=2, observed_ms=1")
            .execute(&mut db)
            .await?;
        assert!(slots.current(&owner, lease.generation).await.is_err());
        assert!(slots.handle("acquire", &request).await.is_err());
        assert_eq!(
            accelerator::status(&slots.store, owner.pool_id, 0, now_ms())?
                .unwrap()
                .1,
            State::Fenced
        );
        Ok(())
    }
}
