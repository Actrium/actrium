//! Runtime admission and verifier-report enforcement for a supervised Guest.
use actr_protocol::{
    Acl, ActrError, ActrResult, Direction, RpcEnvelope,
    acl_rule::{Permission, SourceRealm},
    verifier::{now_ms, rpc::Claims},
};
use std::{collections::BTreeSet, sync::Mutex};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Restrict incoming RPCs to one canonical type within the service Realm.
pub fn exact_acl(acl: Option<&Acl>, realm: &str, peer_type: &str) -> bool {
    let Some([rule]) = acl.map(|acl| acl.rules.as_slice()) else {
        return false;
    };
    rule.permission == Permission::Allow as i32
        && rule.from_type.validate().is_ok()
        && !peer_type.contains('*')
        && rule.from_type.to_string_repr() == peer_type
        && actr_protocol::uri::parse_realm_name(realm).is_ok()
        && matches!(&rule.source_realm,Some(SourceRealm::Realm(name)) if name==realm)
}

type Id = [u8; 16];
// Never accept the same admission again during this service process.
const MAX_HISTORY: usize = 65536;
const MAX_ADMISSION_TTL_MS: u64 = 600_000;

struct Admission {
    instance: Uuid,
    launch_digest: [u8; 32],
    id: Id,
    lease_generation: u64,
    until: u64,
}

#[derive(Default)]
struct State {
    admission: Option<Admission>,
    issued: BTreeSet<Id>,
    report_deadline: Option<u64>,
    closed: bool,
}

/// A service-local gate updated only by the trusted Runtime controller.
pub struct SessionGate {
    state: Mutex<State>,
    revoked: CancellationToken,
}

impl Default for SessionGate {
    fn default() -> Self {
        Self {
            state: Mutex::new(State::default()),
            revoked: CancellationToken::new(),
        }
    }
}

pub(super) struct Permit {
    claims: Claims,
}

impl Permit {
    /// Returns whether `fresh` preserves this invocation's stable execution
    /// scope (allowing ephemeral `RuntimeAdmission` rotation on the same
    /// instance, launch, and lease).
    pub(super) fn matches_stable_scope(&self, fresh: &Claims) -> bool {
        let old = &self.claims;
        fresh.instance == old.instance
            && fresh.launch_digest == old.launch_digest
            && fresh.lease_generation == old.lease_generation
            && fresh.deployment_digest == old.deployment_digest
            && fresh.guest_digest == old.guest_digest
            && fresh.profile_digest == old.profile_digest
            && fresh.authority_digest == old.authority_digest
            && fresh.measured == old.measured
            && fresh.debug == old.debug
    }
}

pub(super) fn denied() -> ActrError {
    ActrError::PermissionDenied("no live authorization for this RPC".into())
}

fn valid_admission_id(bytes: &[u8]) -> bool {
    bytes.len() == 16 && bytes.iter().any(|b| *b != 0)
}

impl State {
    fn current_open(&self, now: u64) -> ActrResult<(&Admission, u64)> {
        let current = self.admission.as_ref().ok_or_else(denied)?;
        let report = self.report_deadline.ok_or_else(denied)?;
        if self.closed || current.until <= now || report <= now {
            return Err(denied());
        }
        Ok((current, report))
    }

    fn admit_deadline(&self, claims: &Claims, now: u64) -> ActrResult<u64> {
        let (current, report) = self.current_open(now)?;
        if claims.admission.as_slice() != current.id.as_slice()
            || claims.not_after_ms <= now
            || claims.not_after_ms > current.until
            || claims.issued_at_ms == 0
            || claims.issued_at_ms >= claims.not_after_ms
            || claims.not_after_ms - claims.issued_at_ms > actr_protocol::verifier::rpc::MAX_TTL_MS
            || !claims.measured
            || claims.instance != current.instance.to_string()
            || claims.launch_digest.as_slice() != current.launch_digest.as_slice()
            || claims.lease_generation != current.lease_generation
        {
            return Err(denied());
        }
        Ok(current.until.min(report).min(claims.not_after_ms))
    }

    fn host_call_deadline(&self, claims: &Claims, now: u64) -> ActrResult<u64> {
        let (current, report) = self.current_open(now)?;
        if !valid_admission_id(&claims.admission)
            || claims.not_after_ms <= now
            || claims.issued_at_ms == 0
            || claims.issued_at_ms >= claims.not_after_ms
            || claims.not_after_ms - claims.issued_at_ms > actr_protocol::verifier::rpc::MAX_TTL_MS
            || !claims.measured
            || claims.instance != current.instance.to_string()
            || claims.launch_digest.as_slice() != current.launch_digest.as_slice()
            || claims.lease_generation != current.lease_generation
        {
            return Err(denied());
        }
        Ok(current.until.min(report).min(claims.not_after_ms))
    }
}

impl SessionGate {
    /// Install a verified RuntimeAdmission or advance its authenticated chain.
    /// An expired admission cannot be revived in the same service process.
    pub fn admit(
        &self,
        instance: Uuid,
        launch_digest: [u8; 32],
        id: Id,
        previous: Option<Id>,
        expires_ms: u64,
        lease_generation: u64,
    ) -> ActrResult<()> {
        let mut state = self.state.lock().map_err(|_| denied())?;
        let now = now_ms();
        if state.closed
            || instance.is_nil()
            || launch_digest == [0; 32]
            || id == [0; 16]
            || lease_generation == 0
            || expires_ms <= now
            || expires_ms.saturating_sub(now) > MAX_ADMISSION_TTL_MS
            || state.report_deadline.is_some_and(|until| until <= now)
            || state.issued.contains(&id)
            || state.issued.len() >= MAX_HISTORY
        {
            return Err(denied());
        }
        match &state.admission {
            None if previous.is_none() => {}
            Some(old)
                if previous == Some(old.id)
                    && old.until > now
                    && expires_ms > old.until
                    && old.instance == instance
                    && old.launch_digest == launch_digest
                    && old.lease_generation == lease_generation => {}
            _ => return Err(denied()),
        }
        state.admission = Some(Admission {
            instance,
            launch_digest,
            id,
            lease_generation,
            until: expires_ms,
        });
        state.issued.insert(id);
        Ok(())
    }

    /// Install the deadline of a verified, current verifier report.
    /// The trusted controller must verify its signature, scope and freshness.
    /// Once the previous report has expired, this gate cannot be revived.
    pub fn set_report_deadline(&self, deadline_ms: u64) -> ActrResult<()> {
        let mut state = self.state.lock().map_err(|_| denied())?;
        let now = now_ms();
        if state.closed
            || deadline_ms <= now
            || state
                .report_deadline
                .is_some_and(|old| old <= now || deadline_ms < old)
        {
            return Err(denied());
        }
        if state.report_deadline != Some(deadline_ms) {
            state.report_deadline = Some(deadline_ms);
        }
        Ok(())
    }

    /// Permanently revoke this gate, including any in-flight exchanges.
    pub fn close(&self) -> ActrResult<()> {
        let mut state = self.state.lock().map_err(|_| denied())?;
        if !state.closed {
            state.closed = true;
            state.admission = None;
            self.revoked.cancel();
        }
        Ok(())
    }

    pub(super) fn is_closed(&self) -> bool {
        match self.state.lock() {
            Ok(state) => state.closed,
            Err(_) => true,
        }
    }

    pub(super) fn revoked(&self) -> CancellationToken {
        self.revoked.clone()
    }

    /// Whether the gate is currently open for admitting new work (not closed,
    /// with live current admission and verifier report).
    pub(super) fn can_admit(&self, now: u64) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.current_open(now).is_ok())
    }

    /// Admit new work. The caller must first authenticate `claims` against the
    /// actual channel.
    pub(super) fn begin(&self, env: &RpcEnvelope, claims: &Claims) -> ActrResult<Permit> {
        let direction_valid = (env.direction == Some(Direction::Request as i32)
            && env.timeout_ms > 0)
            || (env.direction == Some(Direction::Tell as i32) && env.timeout_ms == 0);
        if env.payload.is_none()
            || !direction_valid
            || env.error.is_some()
            || env.request_id.is_empty()
            || env.route_key.is_empty()
        {
            return Err(denied());
        }
        let state = self.state.lock().map_err(|_| denied())?;
        state.admit_deadline(claims, now_ms())?;
        Ok(Permit {
            claims: claims.clone(),
        })
    }

    /// Recheck authority before making or returning a Host call (or before
    /// committing a queued invocation to the Guest). Preserves the invocation's
    /// stable execution scope while tolerating valid `RuntimeAdmission`
    /// rotation (`A -> B`) on the same instance, launch, and lease.
    pub(super) fn check_host_call(&self, permit: &mut Permit, claims: &Claims) -> ActrResult<u64> {
        let old = &permit.claims;
        if old != claims
            && (!permit.matches_stable_scope(claims)
                || claims.issued_at_ms < old.issued_at_ms
                || claims.not_after_ms < old.not_after_ms)
        {
            return Err(denied());
        }
        let deadline = self
            .state
            .lock()
            .map_err(|_| denied())?
            .host_call_deadline(claims, now_ms())?;
        permit.claims = claims.clone();
        Ok(deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(now: u64) -> (Uuid, Claims, RpcEnvelope) {
        let instance = Uuid::from_u128(1);
        let claims = Claims {
            instance: instance.to_string(),
            admission: vec![2; 16],
            launch_digest: vec![3; 32],
            lease_generation: 4,
            request_digest: vec![5; 32],
            deployment_digest: vec![6; 32],
            guest_digest: vec![7; 32],
            profile_digest: vec![8; 32],
            authority_digest: vec![9; 32],
            issued_at_ms: now - 1,
            not_after_ms: now + 4_000,
            measured: true,
            ..Default::default()
        };
        let env = RpcEnvelope {
            request_id: "request".into(),
            route_key: "example.Service.Run".into(),
            direction: Some(Direction::Request as i32),
            timeout_ms: 1000,
            payload: Some(Vec::new().into()),
            ..Default::default()
        };
        (instance, claims, env)
    }

    #[test]
    fn only_a_single_allow_rule_for_the_exact_caller_type_and_realm_is_valid() {
        let name = "example.test/client@1.0.0";
        let realm = "service@example.test";
        let mut acl = Acl {
            rules: vec![actr_protocol::AclRule {
                permission: Permission::Allow as i32,
                from_type: actr_protocol::ActrType::from_string_repr(name).unwrap(),
                source_realm: Some(SourceRealm::Realm(realm.into())),
            }],
        };
        assert!(exact_acl(Some(&acl), realm, name));
        assert!(!exact_acl(Some(&acl), realm, "example.test/client@2.0.0"));
        assert!(!exact_acl(Some(&acl), "other@example.test", name));
        assert!(!exact_acl(None, realm, name));
        acl.rules.push(acl.rules[0].clone());
        assert!(!exact_acl(Some(&acl), realm, name));
        acl.rules.pop();
        acl.rules[0].source_realm = Some(SourceRealm::AnyRealm(true));
        assert!(!exact_acl(Some(&acl), realm, name));
    }

    #[test]
    fn admission_and_report_are_required_for_exact_verified_claims() {
        let gate = SessionGate::default();
        let now = now_ms();
        let (instance, claims, env) = fixture(now);
        assert!(gate.begin(&env, &claims).is_err());
        assert!(
            gate.admit(instance, [3; 32], [2; 16], None, now, 4)
                .is_err()
        );
        gate.admit(instance, [3; 32], [2; 16], None, now + 30_000, 4)
            .unwrap();
        assert!(gate.begin(&env, &claims).is_err());
        gate.set_report_deadline(now + 25_000).unwrap();
        let mut permit = gate.begin(&env, &claims).unwrap();
        assert_eq!(
            gate.check_host_call(&mut permit, &claims).unwrap(),
            now + 4_000
        );

        let mut begin_only_rejected = Vec::new();
        let mut wrong_admission = claims.clone();
        wrong_admission.admission = vec![8; 16];
        begin_only_rejected.push(wrong_admission);
        let mut past_admission = claims.clone();
        past_admission.not_after_ms = now + 30_001;
        begin_only_rejected.push(past_admission);
        for changed in begin_only_rejected {
            assert!(gate.begin(&env, &changed).is_err());
        }

        let mut variants = Vec::new();
        let mut changed = claims.clone();
        changed.instance = Uuid::from_u128(2).to_string();
        variants.push(changed);
        let mut changed = claims.clone();
        changed.admission = vec![0; 16];
        variants.push(changed);
        let mut changed = claims.clone();
        changed.launch_digest = vec![8; 32];
        variants.push(changed);
        let mut changed = claims.clone();
        changed.lease_generation += 1;
        variants.push(changed);
        let mut changed = claims.clone();
        changed.measured = false;
        variants.push(changed);
        let mut changed = claims.clone();
        changed.not_after_ms = now;
        variants.push(changed);
        let mut changed = claims.clone();
        changed.not_after_ms = now + actr_protocol::verifier::rpc::MAX_TTL_MS + 1;
        variants.push(changed);
        for changed in variants {
            assert!(gate.begin(&env, &changed).is_err());
            assert!(gate.check_host_call(&mut permit, &changed).is_err());
        }

        for (direction, timeout_ms) in [
            (Some(Direction::Request as i32), 0),
            (Some(Direction::Tell as i32), 1),
            (Some(Direction::Response as i32), 0),
            (None, 1),
        ] {
            let changed = RpcEnvelope {
                direction,
                timeout_ms,
                ..env.clone()
            };
            assert!(gate.begin(&changed, &claims).is_err());
        }

        let state = gate.state.lock().unwrap();
        assert!(state.admit_deadline(&claims, now + 4_000).is_err());
        let mut later = claims.clone();
        later.issued_at_ms = now + 22_000;
        later.not_after_ms = now + 26_000;
        assert_eq!(
            state.admit_deadline(&later, now + 24_999).unwrap(),
            now + 25_000
        );
        assert!(state.admit_deadline(&later, now + 25_000).is_err());
    }

    #[test]
    fn proof_renewal_must_preserve_scope_and_cannot_roll_back() {
        let gate = SessionGate::default();
        let now = now_ms();
        let (instance, claims, env) = fixture(now);
        gate.admit(instance, [3; 32], [2; 16], None, now + 30_000, 4)
            .unwrap();
        gate.set_report_deadline(now + 25_000).unwrap();
        let mut permit = gate.begin(&env, &claims).unwrap();

        let mut renewed = claims.clone();
        renewed.issued_at_ms = now;
        renewed.not_after_ms = now + 4_500;
        renewed.request_digest = vec![7; 32];
        assert_eq!(
            gate.check_host_call(&mut permit, &renewed).unwrap(),
            now + 4_500
        );
        assert!(gate.check_host_call(&mut permit, &claims).is_err());

        // Host calls may advance across a long compute gap and rotated admission
        // IDs while preserving the exact instance, launch, lease, and digests.
        let mut rotated = renewed.clone();
        rotated.admission = vec![5; 16];
        rotated.issued_at_ms = now + 500;
        rotated.not_after_ms = now + 5_000;
        assert_eq!(
            gate.check_host_call(&mut permit, &rotated).unwrap(),
            now + 5_000
        );

        let mut changed = rotated.clone();
        changed.issued_at_ms += 1;
        changed.not_after_ms += 1;
        changed.debug = !changed.debug;
        assert!(gate.check_host_call(&mut permit, &changed).is_err());
        changed = rotated.clone();
        changed.issued_at_ms += 1;
        changed.not_after_ms += 1;
        changed.authority_digest = vec![10; 32];
        assert!(gate.check_host_call(&mut permit, &changed).is_err());
        changed = rotated.clone();
        changed.issued_at_ms = rotated.issued_at_ms - 1;
        assert!(gate.check_host_call(&mut permit, &changed).is_err());
        changed = rotated.clone();
        changed.not_after_ms = rotated.not_after_ms - 1;
        assert!(gate.check_host_call(&mut permit, &changed).is_err());
    }

    #[test]
    fn renewal_replay_expiry_and_close_are_fail_closed() {
        let gate = SessionGate::default();
        let now = now_ms();
        let (instance, claims, env) = fixture(now);
        let revoked = gate.revoked();
        gate.admit(instance, [3; 32], [2; 16], None, now + 30_000, 4)
            .unwrap();
        gate.set_report_deadline(now + 25_000).unwrap();
        let mut permit = gate.begin(&env, &claims).unwrap();
        assert!(
            gate.admit(instance, [3; 32], [5; 16], Some([9; 16]), now + 40_000, 4)
                .is_err()
        );
        assert!(
            gate.admit(instance, [3; 32], [5; 16], Some([2; 16]), now + 40_000, 5)
                .is_err()
        );
        gate.admit(instance, [3; 32], [5; 16], Some([2; 16]), now + 40_000, 4)
            .unwrap();
        assert!(!revoked.is_cancelled());
        // Already-admitted permit remains valid for host calls across renewal without admission history.
        assert_eq!(
            gate.check_host_call(&mut permit, &claims).unwrap(),
            now + 4_000
        );
        assert!(
            gate.admit(instance, [3; 32], [2; 16], Some([5; 16]), now + 50_000, 4)
                .is_err()
        );
        assert!(gate.set_report_deadline(now + 24_000).is_err());
        gate.set_report_deadline(now + 35_000).unwrap();
        assert!(!revoked.is_cancelled());
        gate.close().unwrap();
        gate.close().unwrap();
        assert!(revoked.is_cancelled());
        assert!(gate.check_host_call(&mut permit, &claims).is_err());
        assert!(
            gate.admit(instance, [3; 32], [6; 16], Some([5; 16]), now + 50_000, 4)
                .is_err()
        );
        assert!(gate.set_report_deadline(now + 45_000).is_err());
        assert!(gate.begin(&env, &claims).is_err());
    }

    #[test]
    fn chained_renewal_admits_only_current_without_history_while_allowing_inflight_host_calls() {
        let gate = SessionGate::default();
        let now = now_ms();
        let (instance, claims_v1, env) = fixture(now);
        gate.admit(instance, [3; 32], [2; 16], None, now + 30_000, 4)
            .unwrap();
        gate.set_report_deadline(now + 50_000).unwrap();
        let mut permit_v1 = gate.begin(&env, &claims_v1).unwrap();

        // Advance chain A1 -> A2 -> A3.
        gate.admit(instance, [3; 32], [5; 16], Some([2; 16]), now + 40_000, 4)
            .unwrap();
        gate.admit(instance, [3; 32], [6; 16], Some([5; 16]), now + 50_000, 4)
            .unwrap();
        assert!(!gate.is_closed());
        assert!(!gate.revoked().is_cancelled());

        // New work must match the exact current admission (no admission history).
        assert!(gate.begin(&env, &claims_v1).is_err());
        let claims_v2 = Claims {
            admission: vec![5; 16],
            ..claims_v1.clone()
        };
        assert!(gate.begin(&env, &claims_v2).is_err());
        let claims_v3 = Claims {
            admission: vec![6; 16],
            ..claims_v1.clone()
        };
        let mut permit_v3 = gate.begin(&env, &claims_v3).unwrap();

        // An invocation admitted under A1 can execute host calls with A1, A2, or A3
        // as long as the gate is open and stable scope is preserved.
        assert_eq!(
            gate.check_host_call(&mut permit_v1, &claims_v1).unwrap(),
            now + 4_000
        );
        assert_eq!(
            gate.check_host_call(&mut permit_v1, &claims_v3).unwrap(),
            now + 4_000
        );
        assert_eq!(
            gate.check_host_call(&mut permit_v3, &claims_v3).unwrap(),
            now + 4_000
        );

        // Explicit close immediately revokes both current and in-flight permits.
        gate.close().unwrap();
        assert!(gate.is_closed());
        assert!(gate.revoked().is_cancelled());
        assert!(gate.check_host_call(&mut permit_v1, &claims_v3).is_err());
        assert!(gate.check_host_call(&mut permit_v3, &claims_v3).is_err());
    }

    #[test]
    fn can_admit_and_revoked_distinguish_expiry_from_explicit_close() {
        let gate = SessionGate::default();
        let now = now_ms();
        let (instance, _, _) = fixture(now);
        assert!(!gate.can_admit(now));
        assert!(!gate.is_closed());

        gate.admit(instance, [3; 32], [2; 16], None, now + 30_000, 4)
            .unwrap();
        assert!(!gate.can_admit(now));

        gate.set_report_deadline(now + 20_000).unwrap();
        assert!(gate.can_admit(now));
        assert!(!gate.can_admit(now + 20_000));
        assert!(!gate.is_closed());
        assert!(!gate.revoked().is_cancelled());

        gate.set_report_deadline(now + 35_000).unwrap();
        assert!(gate.can_admit(now));
        assert!(gate.can_admit(now + 29_999));
        assert!(!gate.can_admit(now + 30_000));
        assert!(!gate.is_closed());
        assert!(!gate.revoked().is_cancelled());

        gate.close().unwrap();
        assert!(!gate.can_admit(now));
        assert!(gate.is_closed());
        assert!(gate.revoked().is_cancelled());
    }

    #[test]
    fn expired_report_cannot_be_revived() {
        let gate = SessionGate::default();
        let now = now_ms();
        gate.state.lock().unwrap().report_deadline = Some(now);
        assert!(gate.set_report_deadline(now + 30_000).is_err());
    }
}
