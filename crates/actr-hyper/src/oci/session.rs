//! Startup-once runtime admission and revocation gate for a supervised Guest.
use actr_protocol::{
    Acl, ActrError, ActrResult, Direction, RpcEnvelope,
    acl_rule::{Permission, SourceRealm},
};
use std::sync::Mutex;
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

struct Admission {
    instance: Uuid,
    launch_digest: [u8; 32],
    id: Id,
    lease_generation: u64,
}

impl Admission {
    fn is_valid(&self) -> bool {
        !self.instance.is_nil()
            && self.launch_digest != [0; 32]
            && self.id != [0; 16]
            && self.lease_generation != 0
    }
}

#[derive(Default)]
struct State {
    admission: Option<Admission>,
    closed: bool,
}

impl State {
    fn is_admitted(&self) -> bool {
        !self.closed && self.admission.as_ref().is_some_and(Admission::is_valid)
    }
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

pub(super) fn denied() -> ActrError {
    ActrError::PermissionDenied("no live authorization for this RPC".into())
}

impl SessionGate {
    /// Install a verified startup-once RuntimeAdmission. Once installed, it
    /// cannot be replaced in the same service process.
    pub fn admit(
        &self,
        instance: Uuid,
        launch_digest: [u8; 32],
        id: Id,
        lease_generation: u64,
    ) -> ActrResult<()> {
        let mut state = self.state.lock().map_err(|_| denied())?;
        let admission = Admission {
            instance,
            launch_digest,
            id,
            lease_generation,
        };
        if state.closed || state.admission.is_some() || !admission.is_valid() {
            return Err(denied());
        }
        state.admission = Some(admission);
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

    /// Whether the gate has an active startup admission and has not been closed.
    pub(super) fn is_admitted(&self) -> bool {
        self.state.lock().is_ok_and(|state| state.is_admitted())
    }

    /// Admit new work after validating envelope invariants and startup admission.
    pub(super) fn begin(&self, env: &RpcEnvelope) -> ActrResult<()> {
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
        if !state.is_admitted() {
            return Err(denied());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Uuid, RpcEnvelope) {
        let instance = Uuid::from_u128(1);
        let env = RpcEnvelope {
            request_id: "request".into(),
            route_key: "example.Service.Run".into(),
            direction: Some(Direction::Request as i32),
            timeout_ms: 1000,
            payload: Some(Vec::new().into()),
            ..Default::default()
        };
        (instance, env)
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
    fn admit_validates_inputs_and_enforces_startup_once() {
        let gate = SessionGate::default();
        let (instance, env) = fixture();

        assert!(!gate.is_closed());
        assert!(!gate.is_admitted());
        assert!(!gate.revoked().is_cancelled());
        assert!(gate.begin(&env).is_err());

        assert!(gate.admit(Uuid::nil(), [3; 32], [2; 16], 4).is_err());
        assert!(gate.admit(instance, [0; 32], [2; 16], 4).is_err());
        assert!(gate.admit(instance, [3; 32], [0; 16], 4).is_err());
        assert!(gate.admit(instance, [3; 32], [2; 16], 0).is_err());
        assert!(!gate.is_admitted());

        gate.admit(instance, [3; 32], [2; 16], 4).unwrap();
        assert!(gate.is_admitted());
        assert!(!gate.is_closed());
        assert!(!gate.revoked().is_cancelled());
        gate.begin(&env).unwrap();

        // Startup-once admission cannot be overwritten with the same or new values.
        assert!(gate.admit(instance, [3; 32], [2; 16], 4).is_err());
        assert!(gate.admit(instance, [3; 32], [5; 16], 4).is_err());
        assert!(gate.is_admitted());
    }

    #[test]
    fn begin_validates_envelope_direction_timeout_and_required_fields() {
        let gate = SessionGate::default();
        let (instance, env) = fixture();
        gate.admit(instance, [3; 32], [2; 16], 4).unwrap();

        gate.begin(&env).unwrap();

        let tell = RpcEnvelope {
            direction: Some(Direction::Tell as i32),
            timeout_ms: 0,
            ..env.clone()
        };
        gate.begin(&tell).unwrap();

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
            assert!(gate.begin(&changed).is_err());
        }

        let missing_payload = RpcEnvelope {
            payload: None,
            ..env.clone()
        };
        assert!(gate.begin(&missing_payload).is_err());

        let with_error = RpcEnvelope {
            error: Some(actr_protocol::ErrorResponse {
                code: 1,
                message: "err".into(),
            }),
            ..env.clone()
        };
        assert!(gate.begin(&with_error).is_err());

        let empty_request_id = RpcEnvelope {
            request_id: String::new(),
            ..env.clone()
        };
        assert!(gate.begin(&empty_request_id).is_err());

        let empty_route_key = RpcEnvelope {
            route_key: String::new(),
            ..env
        };
        assert!(gate.begin(&empty_route_key).is_err());
    }

    #[test]
    fn close_permanently_revokes_admission_and_cancels_token() {
        let gate = SessionGate::default();
        let (instance, env) = fixture();
        let revoked = gate.revoked();

        gate.admit(instance, [3; 32], [2; 16], 4).unwrap();
        assert!(gate.is_admitted());
        assert!(!revoked.is_cancelled());
        gate.begin(&env).unwrap();

        gate.close().unwrap();
        // Repeated close is idempotent.
        gate.close().unwrap();
        assert!(gate.is_closed());
        assert!(!gate.is_admitted());
        assert!(revoked.is_cancelled());
        assert!(gate.begin(&env).is_err());
        assert!(gate.admit(instance, [3; 32], [6; 16], 4).is_err());
    }
}
