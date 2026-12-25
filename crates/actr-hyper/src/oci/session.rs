//! Runtime admission and verifier-report enforcement for a supervised Guest.
use actr_protocol::{
    Acl, ActrError, ActrResult, Direction, RpcEnvelope,
    acl_rule::{Permission, SourceRealm},
    verifier::{now_ms, rpc::Claims},
};
use std::{collections::BTreeSet, sync::Mutex};
use tokio::sync::watch;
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
    previous_admission: Option<Admission>,
    issued: BTreeSet<Id>,
    report_deadline: Option<u64>,
    closed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GlobalGateStatus {
    /// Gate is open. When `Some(deadline_ms)`, that is the earliest installed
    /// admission or report deadline to monitor for global expiration.
    Open(Option<u64>),
    /// Gate is closed or an installed admission/report deadline has expired.
    Revoked,
}

/// A service-local gate updated only by the trusted Runtime controller.
pub struct SessionGate {
    state: Mutex<State>,
    changed: watch::Sender<()>,
}

impl Default for SessionGate {
    fn default() -> Self {
        let (changed, _) = watch::channel(());
        Self {
            state: Mutex::new(State::default()),
            changed,
        }
    }
}

pub(super) struct Permit {
    claims: Claims,
    pub(super) changed: watch::Receiver<()>,
}

pub(super) fn denied() -> ActrError {
    ActrError::PermissionDenied("no live authorization for this RPC".into())
}

impl State {
    fn deadline(&self, claims: &Claims, now: u64) -> ActrResult<u64> {
        let current = self.admission.as_ref().ok_or_else(denied)?;
        let report = self.report_deadline.ok_or_else(denied)?;
        if self.closed || current.until <= now || report <= now {
            return Err(denied());
        }
        let admission = if claims.admission.as_slice() == current.id.as_slice() {
            current
        } else if let Some(previous) = self.previous_admission.as_ref()
            && claims.admission.as_slice() == previous.id.as_slice()
        {
            previous
        } else {
            return Err(denied());
        };
        if admission.until <= now
            || claims.not_after_ms <= now
            || claims.not_after_ms > admission.until
            || claims.issued_at_ms == 0
            || claims.issued_at_ms >= claims.not_after_ms
            || claims.not_after_ms - claims.issued_at_ms > actr_protocol::verifier::rpc::MAX_TTL_MS
            || !claims.measured
            || claims.instance != admission.instance.to_string()
            || claims.launch_digest.as_slice() != admission.launch_digest.as_slice()
            || claims.lease_generation != admission.lease_generation
        {
            return Err(denied());
        }
        Ok(admission.until.min(report).min(claims.not_after_ms))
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
        let previous_admission = state.admission.replace(Admission {
            instance,
            launch_digest,
            id,
            lease_generation,
            until: expires_ms,
        });
        state.previous_admission = previous_admission;
        state.issued.insert(id);
        self.changed.send_replace(());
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
            self.changed.send_replace(());
        }
        Ok(())
    }

    /// Permanently revoke this gate, including any in-flight exchanges.
    pub fn close(&self) -> ActrResult<()> {
        let mut state = self.state.lock().map_err(|_| denied())?;
        if !state.closed {
            state.closed = true;
            state.admission = None;
            state.previous_admission = None;
            self.changed.send_replace(());
        }
        Ok(())
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    pub(super) fn global_status(&self, now: u64) -> GlobalGateStatus {
        let Ok(state) = self.state.lock() else {
            return GlobalGateStatus::Revoked;
        };
        if state.closed {
            return GlobalGateStatus::Revoked;
        }
        let mut earliest: Option<u64> = None;
        if let Some(admission) = &state.admission {
            if admission.until <= now {
                return GlobalGateStatus::Revoked;
            }
            earliest = Some(admission.until);
        }
        if let Some(report) = state.report_deadline {
            if report <= now {
                return GlobalGateStatus::Revoked;
            }
            earliest = Some(earliest.map_or(report, |e| e.min(report)));
        }
        GlobalGateStatus::Open(earliest)
    }

    /// The caller must first authenticate `claims` against the actual channel.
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
        state.deadline(claims, now_ms())?;
        // Subscribe while holding the state lock so a concurrent update cannot
        // land between the check and registration for change notifications.
        Ok(Permit {
            claims: claims.clone(),
            changed: self.changed.subscribe(),
        })
    }

    /// Recheck the authority on every wait and at return. A newly verified
    /// channel proof may extend its own lifetime, but not change its scope.
    pub(super) fn check(&self, permit: &mut Permit, claims: &Claims) -> ActrResult<u64> {
        let old = &permit.claims;
        if old != claims
            && (claims.instance != old.instance
                || claims.admission != old.admission
                || claims.launch_digest != old.launch_digest
                || claims.lease_generation != old.lease_generation
                || claims.deployment_digest != old.deployment_digest
                || claims.guest_digest != old.guest_digest
                || claims.profile_digest != old.profile_digest
                || claims.authority_digest != old.authority_digest
                || claims.measured != old.measured
                || claims.debug != old.debug
                || claims.issued_at_ms <= old.issued_at_ms
                || claims.issued_at_ms > old.not_after_ms
                || claims.not_after_ms < old.not_after_ms)
        {
            return Err(denied());
        }
        let deadline = self
            .state
            .lock()
            .map_err(|_| denied())?
            .deadline(claims, now_ms())?;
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
        assert_eq!(gate.check(&mut permit, &claims).unwrap(), now + 4_000);

        let mut variants = Vec::new();
        let mut changed = claims.clone();
        changed.instance = Uuid::from_u128(2).to_string();
        variants.push(changed);
        let mut changed = claims.clone();
        changed.admission = vec![8; 16];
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
        changed.not_after_ms = now + 30_001;
        variants.push(changed);
        let mut changed = claims.clone();
        changed.not_after_ms = now + actr_protocol::verifier::rpc::MAX_TTL_MS + 1;
        variants.push(changed);
        for changed in variants {
            assert!(gate.begin(&env, &changed).is_err());
            assert!(gate.check(&mut permit, &changed).is_err());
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
        assert!(state.deadline(&claims, now + 4_000).is_err());
        let mut later = claims.clone();
        later.issued_at_ms = now + 22_000;
        later.not_after_ms = now + 26_000;
        assert_eq!(state.deadline(&later, now + 24_999).unwrap(), now + 25_000);
        assert!(state.deadline(&later, now + 25_000).is_err());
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
        assert_eq!(gate.check(&mut permit, &renewed).unwrap(), now + 4_500);
        assert!(gate.check(&mut permit, &claims).is_err());

        let mut changed = renewed.clone();
        changed.issued_at_ms += 1;
        changed.not_after_ms += 1;
        changed.debug = !changed.debug;
        assert!(gate.check(&mut permit, &changed).is_err());
        changed = renewed.clone();
        changed.issued_at_ms += 1;
        changed.not_after_ms += 1;
        changed.authority_digest = vec![10; 32];
        assert!(gate.check(&mut permit, &changed).is_err());
        changed = renewed.clone();
        changed.issued_at_ms = renewed.not_after_ms + 1;
        changed.not_after_ms = renewed.not_after_ms + 2;
        assert!(gate.check(&mut permit, &changed).is_err());
    }

    #[test]
    fn renewal_replay_expiry_and_close_are_fail_closed() {
        let gate = SessionGate::default();
        let now = now_ms();
        let (instance, claims, env) = fixture(now);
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
        // Chained renewal keeps the previous admission valid for in-flight RPCs until its own expiry.
        assert_eq!(gate.check(&mut permit, &claims).unwrap(), now + 4_000);
        assert!(
            gate.admit(instance, [3; 32], [2; 16], Some([5; 16]), now + 50_000, 4)
                .is_err()
        );
        assert!(gate.set_report_deadline(now + 24_000).is_err());
        gate.set_report_deadline(now + 35_000).unwrap();
        gate.close().unwrap();
        gate.close().unwrap();
        assert!(gate.check(&mut permit, &claims).is_err());
        assert!(
            gate.admit(instance, [3; 32], [6; 16], Some([5; 16]), now + 50_000, 4)
                .is_err()
        );
        assert!(gate.set_report_deadline(now + 45_000).is_err());
        assert!(gate.begin(&env, &claims).is_err());
    }

    #[test]
    fn chained_renewal_overlap_expires_at_old_until_and_evicts_older_generations() {
        let gate = SessionGate::default();
        let now = now_ms();
        let (instance, claims_v1, env) = fixture(now);
        gate.admit(instance, [3; 32], [2; 16], None, now + 30_000, 4)
            .unwrap();
        gate.set_report_deadline(now + 50_000).unwrap();
        let mut permit_v1 = gate.begin(&env, &claims_v1).unwrap();

        // Advance chain A1 -> A2.
        gate.admit(instance, [3; 32], [5; 16], Some([2; 16]), now + 40_000, 4)
            .unwrap();
        // A new RPC that just acquired A1 claims before the renewal landed can still begin
        // during the overlap window (bounded by old.until).
        let mut overlap_v1 = gate.begin(&env, &claims_v1).unwrap();
        assert_eq!(
            gate.check(&mut overlap_v1, &claims_v1).unwrap(),
            now + 4_000
        );
        let claims_v2 = Claims {
            admission: vec![5; 16],
            ..claims_v1.clone()
        };
        let mut permit_v2 = gate.begin(&env, &claims_v2).unwrap();
        assert_eq!(gate.check(&mut permit_v1, &claims_v1).unwrap(), now + 4_000);
        assert_eq!(gate.check(&mut permit_v2, &claims_v2).unwrap(), now + 4_000);

        // Old admission expires cleanly at old.until while the new admission remains valid.
        {
            let state = gate.state.lock().unwrap();
            let late_v1 = Claims {
                issued_at_ms: now + 28_000,
                not_after_ms: now + 30_000,
                ..claims_v1.clone()
            };
            assert_eq!(
                state.deadline(&late_v1, now + 29_999).unwrap(),
                now + 30_000
            );
            assert!(state.deadline(&late_v1, now + 30_000).is_err());
            let late_v2 = Claims {
                issued_at_ms: now + 28_000,
                not_after_ms: now + 32_000,
                ..claims_v2.clone()
            };
            assert_eq!(
                state.deadline(&late_v2, now + 30_000).unwrap(),
                now + 32_000
            );
        }

        // Advancing chain A2 -> A3 evicts A1 from previous_admission while retaining A2.
        gate.admit(instance, [3; 32], [6; 16], Some([5; 16]), now + 50_000, 4)
            .unwrap();
        assert!(gate.check(&mut permit_v1, &claims_v1).is_err());
        assert_eq!(gate.check(&mut permit_v2, &claims_v2).unwrap(), now + 4_000);

        // Closing immediately revokes both current and previous admissions.
        gate.close().unwrap();
        assert!(gate.check(&mut permit_v2, &claims_v2).is_err());
        assert_eq!(gate.global_status(now), GlobalGateStatus::Revoked);
    }

    #[test]
    fn global_status_tracks_open_expiry_and_close() {
        let gate = SessionGate::default();
        let now = now_ms();
        let (instance, _, _) = fixture(now);
        assert_eq!(gate.global_status(now), GlobalGateStatus::Open(None));

        gate.admit(instance, [3; 32], [2; 16], None, now + 30_000, 4)
            .unwrap();
        assert_eq!(
            gate.global_status(now),
            GlobalGateStatus::Open(Some(now + 30_000))
        );

        gate.set_report_deadline(now + 20_000).unwrap();
        assert_eq!(
            gate.global_status(now),
            GlobalGateStatus::Open(Some(now + 20_000))
        );
        assert_eq!(gate.global_status(now + 20_000), GlobalGateStatus::Revoked);

        gate.set_report_deadline(now + 35_000).unwrap();
        assert_eq!(
            gate.global_status(now),
            GlobalGateStatus::Open(Some(now + 30_000))
        );
        assert_eq!(gate.global_status(now + 30_000), GlobalGateStatus::Revoked);

        gate.close().unwrap();
        assert_eq!(gate.global_status(now), GlobalGateStatus::Revoked);
    }

    #[test]
    fn expired_report_cannot_be_revived() {
        let gate = SessionGate::default();
        let now = now_ms();
        gate.state.lock().unwrap().report_deadline = Some(now);
        assert!(gate.set_report_deadline(now + 30_000).is_err());
    }
}
