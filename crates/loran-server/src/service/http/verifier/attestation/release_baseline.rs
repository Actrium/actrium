//! Independently approved release baselines for protected workloads.
//!
//! The authority is injected by the operator, never selected from a request.
//! It must validate the release signature and current signing-key status,
//! approval and revocation state before returning a snapshot. Its boot pins
//! must come from the authenticated release and reference, and it must supply
//! the exact manifest and inventory preimages needed for independent checks.
use super::ledger::Ledger;
use actr_protocol::{
    app_profile::jcs,
    signed_json,
    verifier::{
        compute::{NO_EXPIRY_MS, context::Context as ComputeContext},
        decode_digest, hash_bytes, hash_json, now_ms,
    },
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::time::timeout;

const MAX_DOCUMENT_BYTES: usize = 64 * 1024;
const AUTHORITY_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_STATUS_TTL_MS: u64 = 300_000;
const TRUST_FORMAT: &str = "nahwa.provision-trust/1";
const TOOL_ROLES: [&str; 11] = [
    "actr",
    "agent/actr",
    "launcher/actr",
    "actr-oci-supervisor",
    "bwrap",
    "syd-oci",
    "jit-guard",
    "nahwa-collector",
    "seccomp/lib/libseccomp.so.2",
    "nvat/usr/bin/nvattest",
    "nvat/usr/lib/x86_64-linux-gnu/libnvat.so.2",
];

/// A snapshot from a trusted, independently configured release policy store.
/// The authority must reverify the release signature against a currently
/// trusted key and reject revoked keys, versions, and approvals on every call.
/// `provision_trust_sha256` must be authenticated by the release statement.
/// `reference_digest`, `launch_digest` and `boot_digest` must come from the
/// approved release and its independently verified boot reference. In
/// particular, matching an operator's deployment alone is insufficient.
/// `inventory` is an exact preimage of the challenged launch inventory. It may
/// be transported by an untrusted party because this module verifies its
/// canonical digest against the authenticated deployment before using it.
#[derive(Clone)]
pub struct ApprovedReleaseBaseline {
    pub version: String,
    pub statement_sha256: [u8; 32],
    pub provision_trust_sha256: [u8; 32],
    pub provision_trust: Vec<u8>,
    pub inventory: Vec<u8>,
    pub reference_digest: [u8; 32],
    pub launch_digest: [u8; 32],
    pub boot_digest: [u8; 32],
    /// Durable approval revision. Every replacement or revocation must change
    /// it; it must not be rolled back when the policy store is restored.
    pub revision: u64,
    /// Deadline for this online status result, capped at MAX_STATUS_TTL_MS.
    pub expires_ms: u64,
}

/// Query authoritative policy state without trusting a Guest-selected source.
/// Return `None` for an unknown, revoked or disallowed reference. Failure to
/// obtain or authenticate the current policy must return an error.
#[async_trait::async_trait]
pub trait ReleaseBaselineAuthority: Send + Sync {
    async fn current(&self, reference_digest: [u8; 32]) -> Result<Option<ApprovedReleaseBaseline>>;
}

/// Selected by independently configured verifier policy, never by the release.
#[derive(Clone, Copy)]
pub(super) enum TrustBinding {
    FreshAsp { profile_sha256: [u8; 32] },
}

#[derive(Clone)]
pub(super) struct Scope {
    pub trust: TrustBinding,
    pub inventory: [u8; 32],
    pub reference: [u8; 32],
    pub launch: [u8; 32],
    pub boot: [u8; 32],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProvisionTrust {
    format: String,
    asp_profile_sha256: String,
    tools: BTreeMap<String, String>,
}

fn parsed(raw: &[u8]) -> Result<Value> {
    ensure!(
        (1..=MAX_DOCUMENT_BYTES).contains(&raw.len()),
        "invalid baseline document size"
    );
    signed_json::parse(raw).map_err(|_| anyhow::anyhow!("invalid baseline document"))
}

fn pin(text: &str) -> Option<[u8; 32]> {
    decode_digest(text).filter(|value| *value != [0; 32])
}

impl ApprovedReleaseBaseline {
    fn validate(&self, expected: &Scope, now: u64) -> Result<[u8; 32]> {
        let version =
            semver::Version::parse(&self.version).context("invalid OS release version")?;
        ensure!(
            version.to_string() == self.version
                && self.version.len() <= 128
                && version.build.is_empty()
                && self.revision > 0
                && self.revision < (1 << 53)
                && now < self.expires_ms
                && self.expires_ms <= now.saturating_add(MAX_STATUS_TTL_MS)
                && self.expires_ms < (1 << 53)
                && self.statement_sha256 != [0; 32]
                && self.provision_trust_sha256 != [0; 32]
                && self.reference_digest == expected.reference
                && self.launch_digest == expected.launch
                && self.boot_digest == expected.boot
                && ![
                    expected.inventory,
                    expected.reference,
                    expected.launch,
                    expected.boot
                ]
                .contains(&[0; 32]),
            "invalid or mismatched release baseline"
        );
        let manifest = parsed(&self.provision_trust)?;
        ensure!(
            hash_bytes(&self.provision_trust) == self.provision_trust_sha256,
            "release trust manifest digest mismatch"
        );
        let mut canonical = jcs(&manifest).into_bytes();
        canonical.push(b'\n');
        ensure!(
            canonical == self.provision_trust,
            "noncanonical release trust manifest"
        );
        let TrustBinding::FreshAsp { profile_sha256 } = expected.trust;
        let trust: ProvisionTrust = serde_json::from_value(manifest)
            .map_err(|_| anyhow::anyhow!("invalid release trust manifest"))?;
        ensure!(
            profile_sha256 != [0; 32]
                && trust.format == TRUST_FORMAT
                && pin(&trust.asp_profile_sha256) == Some(profile_sha256),
            "unapproved fresh ASP profile"
        );
        let trusted_tools = trust.tools;
        ensure!(
            trusted_tools.len() == TOOL_ROLES.len(),
            "unapproved tool roles"
        );
        let inventory = parsed(&self.inventory)?;
        ensure!(
            hash_bytes(jcs(&inventory).as_bytes()) == expected.inventory,
            "launch inventory digest mismatch"
        );
        let tools = inventory
            .get("tools")
            .and_then(Value::as_object)
            .context("missing launch tool inventory")?;
        // CDI is deployment-specific and is separately bound by the signed
        // assignment, device identity and exclusive lease.
        ensure!(
            tools.len() == TOOL_ROLES.len() + 1
                && tools
                    .get("cdi.json")
                    .and_then(Value::as_str)
                    .and_then(pin)
                    .is_some(),
            "unexpected launch tool inventory"
        );
        for role in TOOL_ROLES {
            let expected_tool = trusted_tools.get(role).and_then(|value| pin(value));
            let actual_tool = tools.get(role).and_then(Value::as_str).and_then(pin);
            ensure!(
                expected_tool.is_some() && expected_tool == actual_tool,
                "release tool inventory mismatch"
            );
        }
        let fields = |identity: Value| {
            json!([
                self.version,
                hex::encode(self.statement_sha256),
                hex::encode(self.provision_trust_sha256),
                identity,
                hex::encode(expected.inventory),
                hex::encode(expected.reference),
                hex::encode(expected.launch),
                hex::encode(expected.boot),
                self.revision.to_string(),
            ])
        };
        let TrustBinding::FreshAsp { profile_sha256 } = expected.trust;
        Ok(hash_json(
            "actrium/compute-release-baseline/3",
            fields(json!(["fresh-asp", hex::encode(profile_sha256)])),
        ))
    }
}

pub(super) struct Guard {
    authority: Arc<dyn ReleaseBaselineAuthority>,
    scope: Scope,
    commitment: [u8; 32],
    version: String,
    statement_sha256: [u8; 32],
    provision_trust_sha256: [u8; 32],
    revision: u64,
}

/// Bounded projection of the verified approval. Raw inventory and hardware
/// evidence never enter the persistent grant ledger.
pub(super) struct Audit {
    pub version: String,
    pub statement_sha256: [u8; 32],
    pub provision_trust_sha256: [u8; 32],
    pub revision: u64,
    // Deadline for the status response used during publication, not a
    // persistent expiry for the approved baseline or the signed receipt.
    pub expires_ms: u64,
    pub commitment: [u8; 32],
    pub hardware_findings: [u8; 32],
    pub assessment_digest: [u8; 32],
}

impl Guard {
    pub(super) async fn open(
        authority: Arc<dyn ReleaseBaselineAuthority>,
        scope: Scope,
    ) -> Result<Self> {
        let baseline = timeout(AUTHORITY_TIMEOUT, authority.current(scope.reference))
            .await
            .context("release baseline authority timed out")??
            .context("release baseline unavailable or revoked")?;
        let commitment = baseline.validate(&scope, now_ms())?;
        Ok(Self {
            authority,
            scope,
            commitment,
            version: baseline.version,
            statement_sha256: baseline.statement_sha256,
            provision_trust_sha256: baseline.provision_trust_sha256,
            revision: baseline.revision,
        })
    }

    pub(super) async fn check(&self) -> Result<u64> {
        let baseline = timeout(
            AUTHORITY_TIMEOUT,
            self.authority.current(self.scope.reference),
        )
        .await
        .context("release baseline authority timed out")??
        .context("release baseline unavailable or revoked")?;
        ensure!(
            baseline.validate(&self.scope, now_ms())? == self.commitment,
            "release baseline changed"
        );
        Ok(baseline.expires_ms)
    }

    /// Confirm a ready runtime receipt without changing the launch ledger.
    pub(super) async fn discovery_deadline(
        &self,
        records: &sqlx::SqlitePool,
        service: uuid::Uuid,
        receipt: &[u8; 16],
    ) -> Result<u64> {
        let approval_deadline = self.check().await?;
        // The stored audit proves which baseline was checked at issuance.
        // Its original status deadline has since been replaced by this live
        // query and therefore must not cap the newly signed projection.
        let (launch_deadline, grant_expires, lease_expires): (i64, i64, i64) = sqlx::query_as(
            "SELECT l.deadline, c.expires, g.expires_ms
             FROM compute_v1_launch l
             JOIN compute_v1_scope s ON s.instance=l.instance AND s.scope='runtime-admission'
             JOIN compute_v1_challenge c ON c.result=s.result AND c.instance=l.instance AND c.scope=s.scope
             JOIN compute_v1_release_baseline_audit a ON a.result=c.result
             JOIN accelerator_leases g ON g.generation=l.generation AND g.instance_id=l.instance
             WHERE l.service=? AND l.retired=0 AND s.revoked=0 AND l.ready=c.id
                 AND c.consumed=1 AND c.result=? AND a.commitment=? AND g.state='active'
                 AND NOT EXISTS(SELECT 1 FROM compute_v1_launch newer
                     WHERE newer.service=l.service AND newer.generation>l.generation)",
        )
        .bind(service.to_string())
        .bind(receipt.as_slice())
        .bind(self.commitment.as_slice())
        .fetch_one(records)
        .await?;
        let effective = |raw: i64| -> Result<u64> {
            let value = u64::try_from(raw)?;
            Ok(if value == NO_EXPIRY_MS {
                u64::MAX
            } else {
                value
            })
        };
        let deadline = effective(launch_deadline)?
            .min(effective(grant_expires)?)
            .min(effective(lease_expires)?)
            .min(approval_deadline);
        ensure!(now_ms() < deadline, "runtime admission expired");
        Ok(deadline)
    }

    /// On a stale or unavailable approval, invalidate the current launch so
    /// subsequent runtime-assurance queries cannot project its old grant.
    pub(super) async fn enforce(
        &self,
        ledger: &Ledger,
        active: Option<&ComputeContext>,
    ) -> Result<u64> {
        match self.check().await {
            Ok(deadline) => Ok(deadline),
            Err(_) => {
                if let Some(active) = active {
                    ledger
                        .invalidate(active, now_ms())
                        .await
                        .context("release baseline invalidation failed")?;
                }
                bail!("release baseline is unavailable or no longer approved")
            }
        }
    }

    pub(super) fn commitment(&self) -> &[u8; 32] {
        &self.commitment
    }

    pub(super) fn audit(
        &self,
        hardware_findings: [u8; 32],
        assessment_digest: [u8; 32],
        checked_until_ms: u64,
    ) -> Audit {
        Audit {
            version: self.version.clone(),
            statement_sha256: self.statement_sha256,
            provision_trust_sha256: self.provision_trust_sha256,
            revision: self.revision,
            expires_ms: checked_until_ms,
            commitment: self.commitment,
            hardware_findings,
            assessment_digest,
        }
    }

    pub(super) fn bind_findings(&self, findings: [u8; 32]) -> [u8; 32] {
        hash_json(
            "actrium/compute-release-findings/1",
            json!([hex::encode(findings), hex::encode(self.commitment)]),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::RwLock;

    fn documents(asp_profile_sha256: [u8; 32]) -> (Vec<u8>, Vec<u8>) {
        let mut tools = BTreeMap::new();
        for (index, role) in TOOL_ROLES.into_iter().enumerate() {
            tools.insert(role.to_owned(), format!("{:064x}", index + 1));
        }
        let manifest = json!({
            "format": TRUST_FORMAT,
            "asp_profile_sha256": hex::encode(asp_profile_sha256),
            "tools": tools,
        });
        let mut manifest = jcs(&manifest).into_bytes();
        manifest.push(b'\n');
        let mut inventory = tools;
        inventory.insert("cdi.json".into(), format!("{:064x}", 99));
        let inventory = jcs(&json!({"tools":inventory,"kernel":"synthetic"})).into_bytes();
        (manifest, inventory)
    }

    fn fixture() -> (Scope, ApprovedReleaseBaseline) {
        let profile_sha256 = [8; 32];
        let (manifest, inventory) = documents(profile_sha256);
        let scope = Scope {
            trust: TrustBinding::FreshAsp { profile_sha256 },
            inventory: hash_bytes(&inventory),
            reference: [2; 32],
            launch: [3; 32],
            boot: [4; 32],
        };
        let baseline = ApprovedReleaseBaseline {
            version: "0.1.0-alpha.1".into(),
            statement_sha256: [5; 32],
            provision_trust_sha256: hash_bytes(&manifest),
            provision_trust: manifest,
            inventory,
            reference_digest: scope.reference,
            launch_digest: scope.launch,
            boot_digest: scope.boot,
            revision: 1,
            expires_ms: now_ms() + 15_000,
        };
        (scope, baseline)
    }

    #[test]
    fn only_exact_release_profile_tools_inventory_and_boot_are_accepted() {
        let (scope, baseline) = fixture();
        let now = now_ms();
        let original = baseline.validate(&scope, now).unwrap();
        for field in 0..5 {
            let mut wrong = scope.clone();
            match field {
                0 => {
                    wrong.trust = TrustBinding::FreshAsp {
                        profile_sha256: [9; 32],
                    }
                }
                1 => wrong.inventory[0] ^= 1,
                2 => wrong.reference[0] ^= 1,
                3 => wrong.launch[0] ^= 1,
                _ => wrong.boot[0] ^= 1,
            }
            assert!(baseline.validate(&wrong, now).is_err());
        }
        let mut wrong = baseline.clone();
        wrong.statement_sha256 = [0; 32];
        assert!(wrong.validate(&scope, now).is_err());
        wrong = baseline.clone();
        wrong.provision_trust_sha256[0] ^= 1;
        assert!(wrong.validate(&scope, now).is_err());
        wrong = baseline.clone();
        wrong.revision = 0;
        assert!(wrong.validate(&scope, now).is_err());
        wrong = baseline.clone();
        wrong.expires_ms = now;
        assert!(wrong.validate(&scope, now).is_err());
        wrong = baseline.clone();
        wrong.version.push_str("+unsigned-build");
        assert!(wrong.validate(&scope, now).is_err());
        wrong = baseline.clone();
        wrong.revision += 1;
        assert_ne!(wrong.validate(&scope, now).unwrap(), original);
    }

    #[test]
    fn trust_manifest_and_inventory_must_match_each_role() {
        let (scope, baseline) = fixture();
        let mut altered = baseline.clone();
        let mut trust: Value = serde_json::from_slice(&altered.provision_trust).unwrap();
        trust["tools"]["syd-oci"] = json!("aa".repeat(32));
        altered.provision_trust = format!("{}\n", jcs(&trust)).into_bytes();
        altered.provision_trust_sha256 = hash_bytes(&altered.provision_trust);
        assert!(altered.validate(&scope, now_ms()).is_err());

        trust["tools"]["unapproved"] = json!("ab".repeat(32));
        altered.provision_trust = format!("{}\n", jcs(&trust)).into_bytes();
        altered.provision_trust_sha256 = hash_bytes(&altered.provision_trust);
        assert!(altered.validate(&scope, now_ms()).is_err());

        let mut duplicate = baseline.clone();
        duplicate.provision_trust =
            br#"{"format":"nahwa.provision-trust/1","format":"nahwa.provision-trust/1"}
"#
            .to_vec();
        duplicate.provision_trust_sha256 = hash_bytes(&duplicate.provision_trust);
        assert!(duplicate.validate(&scope, now_ms()).is_err());

        let mut altered = baseline.clone();
        let mut inventory: Value = serde_json::from_slice(&altered.inventory).unwrap();
        inventory["tools"]["bwrap"] = json!("bb".repeat(32));
        altered.inventory = jcs(&inventory).into_bytes();
        let mut resigned_scope = scope.clone();
        resigned_scope.inventory = hash_bytes(&altered.inventory);
        assert!(altered.validate(&resigned_scope, now_ms()).is_err());
    }

    struct MemoryAuthority(RwLock<Option<ApprovedReleaseBaseline>>);

    #[async_trait::async_trait]
    impl ReleaseBaselineAuthority for MemoryAuthority {
        async fn current(&self, _: [u8; 32]) -> Result<Option<ApprovedReleaseBaseline>> {
            Ok(self.0.read().unwrap().clone())
        }
    }

    #[tokio::test]
    async fn missing_revoked_or_replaced_approval_fails_closed() {
        let (scope, mut baseline) = fixture();
        baseline.expires_ms = now_ms() + 5_000;
        let authority = Arc::new(MemoryAuthority(RwLock::new(None)));
        assert!(Guard::open(authority.clone(), scope.clone()).await.is_err());
        *authority.0.write().unwrap() = Some(baseline.clone());
        let guard = Guard::open(authority.clone(), scope).await.unwrap();
        assert_eq!(guard.check().await.unwrap(), baseline.expires_ms);
        assert_ne!(guard.bind_findings([1; 32]), [1; 32]);
        // A refreshed online result advances the deadline without changing
        // the signed baseline identity or invalidating its existing receipts.
        let mut refreshed = baseline.clone();
        refreshed.expires_ms = now_ms() + 10_000;
        *authority.0.write().unwrap() = Some(refreshed.clone());
        assert_eq!(guard.check().await.unwrap(), refreshed.expires_ms);
        assert_eq!(
            refreshed.validate(&guard.scope, now_ms()).unwrap(),
            guard.commitment
        );
        refreshed.expires_ms = now_ms() + MAX_STATUS_TTL_MS + 1_000;
        *authority.0.write().unwrap() = Some(refreshed);
        assert!(guard.check().await.is_err());
        let mut replacement = baseline.clone();
        replacement.revision += 1;
        *authority.0.write().unwrap() = Some(replacement);
        assert!(guard.check().await.is_err());
        *authority.0.write().unwrap() = None;
        assert!(guard.check().await.is_err());
    }

    #[tokio::test]
    async fn revocation_invalidates_ready_ledger_entry() -> Result<()> {
        use actr_protocol::verifier::{
            ActrStateRef,
            compute::{
                context::{Context, Purpose},
                proofs::ResultClaims,
            },
            principal_id,
        };
        use sqlx::sqlite::SqlitePoolOptions;
        use uuid::Uuid;

        let (scope, baseline) = fixture();
        let authority = Arc::new(MemoryAuthority(RwLock::new(Some(baseline.clone()))));
        let guard = Guard::open(authority.clone(), scope).await?;
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        let ledger = Ledger::open(pool.clone()).await?;
        let now = now_ms();
        let realm = "sample@sample.example";
        let ctx = Context {
            challenge_id: [1; 16],
            nonce: [2; 32],
            realm: realm.into(),
            subject: ActrStateRef {
                actr_id: format!("2af01.{realm}"),
                principal_id: principal_id(realm, "member"),
                revision: 1,
                actr_state_digest: vec![3; 32].into(),
            },
            actr_key_digest: [4; 32],
            instance_id: Uuid::new_v4(),
            service_id: Uuid::new_v4(),
            deployment_revision: 1,
            lease_generation: 1,
            profile_sequence: 1,
            policy_digest: [5; 32],
            deployment_digest: [6; 32],
            reference_digest: [7; 32],
            launch_digest: [8; 32],
            audience: "launcher.test".into(),
            purpose: Purpose::RuntimeAdmission,
            model_digest: [9; 32],
            archive_digest: [10; 32],
            recipient_key_digest: [11; 32],
            channel_digest: [12; 32],
            expires_at_ms: now + 30_000,
        };
        let caller = [99; 32];
        sqlx::query(
            "CREATE TABLE accelerator_leases
             (generation INTEGER, instance_id TEXT, expires_ms INTEGER, state TEXT)",
        )
        .execute(&pool)
        .await?;
        sqlx::query("INSERT INTO accelerator_leases VALUES (1,?,?,'active')")
            .bind(ctx.instance_id.to_string())
            .bind(i64::try_from(now + 55_000)?)
            .execute(&pool)
            .await?;
        ledger.register(&ctx, now + 55_000, now).await?;
        ledger.issue(&ctx, caller, now + 1).await?;
        let pending = ledger.consume(&ctx, caller, now + 2).await?;
        let claims = ResultClaims {
            id: ctx.challenge_id,
            revocation_generation: 1,
            issued_at_ms: now + 2,
            not_after_ms: now + 20_000,
            evidence_digest: [13; 32],
            assessment_digest: [14; 32],
        };
        // A once-current baseline status cannot authorize publication after
        // its online deadline, even when the runtime receipt lives longer.
        let stale_audit = guard.audit([21; 32], claims.assessment_digest, now + 1);
        assert!(
            ledger
                .commit(pending, &ctx, &claims, now + 2, Some(&stale_audit), b"{}")
                .await
                .is_err()
        );
        let row_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM compute_v1_release_baseline_audit")
                .fetch_one(&pool)
                .await?;
        assert_eq!(row_count, 0);
        assert!(ledger.current(&ctx, now + 3).await.is_err());

        let changed = Context {
            challenge_id: [17; 16],
            nonce: [18; 32],
            ..ctx.clone()
        };
        ledger.issue(&changed, caller, now + 4).await?;
        let pending = ledger.consume(&changed, caller, now + 5).await?;
        let changed_claims = ResultClaims {
            id: changed.challenge_id,
            issued_at_ms: now + 5,
            ..claims
        };
        let wrong_audit = guard.audit([21; 32], [22; 32], baseline.expires_ms);
        assert!(
            ledger
                .commit(
                    pending,
                    &changed,
                    &changed_claims,
                    now + 5,
                    Some(&wrong_audit),
                    b"{}",
                )
                .await
                .is_err()
        );

        let current = Context {
            challenge_id: [15; 16],
            nonce: [16; 32],
            ..ctx.clone()
        };
        ledger.issue(&current, caller, now + 6).await?;
        let pending = ledger.consume(&current, caller, now + 7).await?;
        let claims = ResultClaims {
            id: current.challenge_id,
            issued_at_ms: now + 7,
            ..claims
        };
        // The independent authority will be queried again by Discovery.
        // This audit records only the snapshot used to issue the receipt.
        let audit = guard.audit([21; 32], claims.assessment_digest, now + 200);
        ledger
            .commit(pending, &current, &claims, now + 7, Some(&audit), b"{}")
            .await?;
        let stored: (Vec<u8>, Vec<u8>) = sqlx::query_as(
            "SELECT commitment,hardware_findings FROM compute_v1_release_baseline_audit WHERE result=?",
        ).bind(current.challenge_id.as_slice()).fetch_one(&pool).await?;
        assert_eq!(stored.0, audit.commitment);
        assert_eq!(stored.1, audit.hardware_findings);
        assert_eq!(
            guard.bind_findings(audit.hardware_findings),
            hash_json(
                "actrium/compute-release-findings/1",
                json!([hex::encode(&stored.1), hex::encode(&stored.0)]),
            )
        );
        ledger
            .mark_ready(&current, current.challenge_id, now + 8)
            .await?;
        assert!(ledger.current(&current, now + 9).await.is_ok());
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(now_ms() > audit.expires_ms);
        assert_eq!(
            guard
                .discovery_deadline(&pool, current.service_id, &current.challenge_id)
                .await?,
            baseline.expires_ms.min(claims.not_after_ms)
        );
        let mut replacement = baseline;
        replacement.revision += 1;
        *authority.0.write().unwrap() = Some(replacement);
        assert!(
            guard
                .discovery_deadline(&pool, current.service_id, &current.challenge_id)
                .await
                .is_err()
        );
        *authority.0.write().unwrap() = None;
        assert!(
            guard
                .discovery_deadline(&pool, current.service_id, &current.challenge_id)
                .await
                .is_err()
        );
        assert!(ledger.current(&current, now + 9).await.is_ok());
        assert!(guard.enforce(&ledger, Some(&current)).await.is_err());
        assert!(ledger.current(&current, now_ms()).await.is_err());
        let retired: i64 =
            sqlx::query_scalar("SELECT retired FROM compute_v1_launch WHERE instance=?")
                .bind(ctx.instance_id.to_string())
                .fetch_one(&pool)
                .await?;
        assert_eq!(retired, 1);
        Ok(())
    }

    #[tokio::test]
    async fn discovery_deadline_uses_approval_deadline_for_startup_once_admission() -> Result<()> {
        use actr_protocol::verifier::{
            ActrStateRef,
            compute::{
                context::{Context, Purpose},
                proofs::ResultClaims,
            },
            principal_id,
        };
        use sqlx::sqlite::SqlitePoolOptions;
        use uuid::Uuid;

        let (scope, baseline) = fixture();
        let authority = Arc::new(MemoryAuthority(RwLock::new(Some(baseline.clone()))));
        let guard = Guard::open(authority, scope).await?;
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        let ledger = Ledger::open(pool.clone()).await?;
        let now = now_ms();
        let realm = "sample@sample.example";
        let ctx = Context {
            challenge_id: [31; 16],
            nonce: [32; 32],
            realm: realm.into(),
            subject: ActrStateRef {
                actr_id: format!("2af01.{realm}"),
                principal_id: principal_id(realm, "member"),
                revision: 1,
                actr_state_digest: vec![3; 32].into(),
            },
            actr_key_digest: [4; 32],
            instance_id: Uuid::new_v4(),
            service_id: Uuid::new_v4(),
            deployment_revision: 1,
            lease_generation: 1,
            profile_sequence: 1,
            policy_digest: [5; 32],
            deployment_digest: [6; 32],
            reference_digest: [7; 32],
            launch_digest: [8; 32],
            audience: "launcher.test".into(),
            purpose: Purpose::RuntimeAdmission,
            model_digest: [9; 32],
            archive_digest: [10; 32],
            recipient_key_digest: [11; 32],
            channel_digest: [12; 32],
            expires_at_ms: now + 30_000,
        };
        sqlx::query(
            "CREATE TABLE accelerator_leases
             (generation INTEGER, instance_id TEXT, expires_ms INTEGER, state TEXT)",
        )
        .execute(&pool)
        .await?;
        sqlx::query("INSERT INTO accelerator_leases VALUES (1,?,0,'active')")
            .bind(ctx.instance_id.to_string())
            .execute(&pool)
            .await?;
        ledger.register(&ctx, NO_EXPIRY_MS, now).await?;
        ledger.issue(&ctx, [99; 32], now + 1).await?;
        let pending = ledger.consume(&ctx, [99; 32], now + 2).await?;
        let claims = ResultClaims {
            id: ctx.challenge_id,
            revocation_generation: 1,
            issued_at_ms: now + 2,
            not_after_ms: NO_EXPIRY_MS,
            evidence_digest: [13; 32],
            assessment_digest: [14; 32],
        };
        let audit = guard.audit([21; 32], claims.assessment_digest, baseline.expires_ms);
        ledger
            .commit(pending, &ctx, &claims, now + 2, Some(&audit), b"{}")
            .await?;
        ledger.mark_ready(&ctx, ctx.challenge_id, now + 3).await?;
        assert_eq!(
            guard
                .discovery_deadline(&pool, ctx.service_id, &ctx.challenge_id)
                .await?,
            baseline.expires_ms
        );
        Ok(())
    }
}
