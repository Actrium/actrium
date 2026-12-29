//! Secure-channel state, cell, and data-lane gate.
//!
//! Application I/O is gated on the verified identity of the physical session.
//! Lanes acquired under a previous security epoch are invalidated on rotation.
//!
//! See RFC-0563 (`rfcs/0563-secure-actr-channels.md`). The physical session owns
//! the [`SecureCell`], and the [`SecureDataLane`] decorator gates actual
//! `send`/`recv`. The only sendable-but-unverified state is the honestly-labeled
//! [`SecureChannelState::LegacyBypass`], which Actrium session traffic rejects.
//!
//! The secure state is owned by the *physical* `WireHandle` impl
//! (`WebRtcConnection` / `WebSocketConnection` / `ClientWebSocketHandle`), not a
//! transient decorator above `WireHandle`. This means re-wrapping the same
//! underlying connection cannot lose or duplicate authenticated state, and a
//! single `SecureDataLane` wrap at lane-creation gates both the inbound
//! reader's `recv()` and the outbound `send()` through one epoch.
//!
//! TODO(phase3): WebRTC media RTP (tracks managed via `add_media_track` /
//! `remove_media_track`) currently sends outside this gate — there is no direct
//! RTP send API path today, but once one exists it must be gated on the same
//! session `SecureCell`.

use super::error::{NetworkError, NetworkResult};
#[cfg(test)]
use super::lane::DeliveryProgress;
use super::lane::{DataLane, SendAttemptResult};
use actr_protocol::{ActrId, ActrType};
use async_trait::async_trait;
use bytes::Bytes;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

/// Trusted output of a completed mutual-authentication exchange.
///
/// This is runtime evidence, not a credential or a bearer token. Hyper stores
/// and forwards these values without interpreting Actrium member roles. The
/// handshake implementation must construct the complete value before asking
/// [`SecureCell::publish_verified`] to expose application I/O. In particular,
/// a new channel generation must publish a new value rather than inheriting
/// the preceding generation's identity or policy/state binding.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VerifiedPeerContext {
    pub local_actr_id: ActrId,
    pub peer_actr_id: ActrId,
    pub peer_actr_type: ActrType,
    pub peer_member: String,
    pub peer_client_key: String,
    /// Opaque role claim from the verified credential. Hyper has no role enum.
    pub peer_role: String,
    pub local_actr_public_key: Vec<u8>,
    pub peer_actr_public_key: Vec<u8>,
    pub local_noise_public_key: Vec<u8>,
    pub peer_noise_public_key: Vec<u8>,
    pub handshake_hash: Vec<u8>,
    pub transport_binding: Vec<u8>,
    pub transport_kind: String,
    pub channel_id: String,
    /// Strictly monotonic logical Actr channel generation for this peer.
    ///
    /// Advances across both make-before-break in-channel certificate rotations
    /// (where WebRTC `pc_generation` stays constant) and full PeerConnection
    /// rebuilds (`channel_generation >= pc_generation`). Because an earlier PC
    /// generation that rotated multiple times can carry a `channel_generation`
    /// numerically greater than the next `pc_generation`, `channel_generation
    /// >= pc_generation` is only a fast lower-bound sanity check; strict
    /// PC-generation and transport-session isolation is enforced by each PC
    /// generation owning a distinct [`SecureCell`] (with an isolated rotation
    /// lineage) and its DTLS `transport_binding`.
    pub channel_generation: u64,
    pub transcript_digest: Vec<u8>,
    pub local_runtime_instance_id: String,
    pub peer_runtime_instance_id: String,
    pub peer_credential_expires_at_epoch_secs: u64,
    /// Current policy and state bindings captured by the same verification.
    pub current_policy_binding: Vec<u8>,
    pub current_state_binding: Vec<u8>,
}

impl VerifiedPeerContext {
    /// Whether `self` preserves every identity, key, runtime-instance,
    /// transport-binding, and policy/state invariant of `previous` and advances
    /// only the per-exchange certificate / transcript evidence.
    pub(crate) fn can_rotate_in_channel_from(&self, previous: &Self) -> bool {
        self.local_actr_id == previous.local_actr_id
            && self.peer_actr_id == previous.peer_actr_id
            && self.peer_actr_type == previous.peer_actr_type
            && self.peer_member == previous.peer_member
            && self.peer_client_key == previous.peer_client_key
            && self.peer_role == previous.peer_role
            && self.local_actr_public_key == previous.local_actr_public_key
            && self.peer_actr_public_key == previous.peer_actr_public_key
            && self.local_runtime_instance_id == previous.local_runtime_instance_id
            && self.peer_runtime_instance_id == previous.peer_runtime_instance_id
            && self.transport_kind == previous.transport_kind
            && self.transport_binding == previous.transport_binding
            && self.current_policy_binding == previous.current_policy_binding
            && self.current_state_binding == previous.current_state_binding
            && self.channel_generation > previous.channel_generation
            && self.channel_id != previous.channel_id
            && self.peer_credential_expires_at_epoch_secs
                >= previous.peer_credential_expires_at_epoch_secs
    }

    /// True when `self` is either identical to `pinned` or was published by the
    /// same live [`SecureCell`] through an uninterrupted sequence of verified
    /// in-channel certificate rotations after `pinned`.
    pub(crate) fn is_same_or_in_channel_rotation_of(&self, pinned: &Self) -> bool {
        if std::ptr::eq(self, pinned) || self == pinned {
            return true;
        }
        self.can_rotate_in_channel_from(pinned) && rotation_lineage_succeeds(pinned, self)
    }

    /// If `claimed_channel_id` names an unexpired ancestor context from which
    /// `self` rotated in-place on the same uninterrupted [`SecureCell`], return
    /// that exact verified ancestor context so admission can validate a
    /// pre-rotation signed session request without weakening registry checks.
    pub(crate) fn resolve_unexpired_in_channel_ancestor(
        &self,
        claimed_channel_id: &str,
        now_epoch_secs: u64,
    ) -> Option<Arc<Self>> {
        if claimed_channel_id.is_empty() || claimed_channel_id == self.channel_id {
            return None;
        }
        let current_digest = context_rotation_digest(self);
        let ancestor = rotation_registry()
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .find_ancestor(&current_digest, claimed_channel_id)?;
        (ancestor.peer_credential_expires_at_epoch_secs > now_epoch_secs
            && self.can_rotate_in_channel_from(&ancestor))
        .then_some(ancestor)
    }
}

const MAX_ROTATION_LINEAGE_HISTORY: usize = 64;
static NEXT_ROTATION_LINEAGE_ID: AtomicU64 = AtomicU64::new(1);

type ContextRotationDigest = [u8; 32];

/// Compute a collision-resistant digest over every field of `context` without
/// heap allocation or JSON serialization.
fn context_rotation_digest(context: &VerifiedPeerContext) -> ContextRotationDigest {
    use sha2::{Digest, Sha256};

    fn feed_bytes(hasher: &mut Sha256, bytes: &[u8]) {
        hasher.update((bytes.len() as u64).to_be_bytes());
        hasher.update(bytes);
    }

    fn feed_actr_id(hasher: &mut Sha256, id: &ActrId) {
        feed_bytes(hasher, id.realm.as_bytes());
        hasher.update(id.serial_number.to_be_bytes());
    }

    fn feed_actr_type(hasher: &mut Sha256, ty: &ActrType) {
        feed_bytes(hasher, ty.publisher.as_bytes());
        feed_bytes(hasher, ty.name.as_bytes());
        feed_bytes(hasher, ty.version.as_bytes());
    }

    let mut hasher = Sha256::new();
    hasher.update(b"actrium/verified-peer-context-lineage/v1\0");
    feed_actr_id(&mut hasher, &context.local_actr_id);
    feed_actr_id(&mut hasher, &context.peer_actr_id);
    feed_actr_type(&mut hasher, &context.peer_actr_type);
    feed_bytes(&mut hasher, context.peer_member.as_bytes());
    feed_bytes(&mut hasher, context.peer_client_key.as_bytes());
    feed_bytes(&mut hasher, context.peer_role.as_bytes());
    feed_bytes(&mut hasher, &context.local_actr_public_key);
    feed_bytes(&mut hasher, &context.peer_actr_public_key);
    feed_bytes(&mut hasher, &context.local_noise_public_key);
    feed_bytes(&mut hasher, &context.peer_noise_public_key);
    feed_bytes(&mut hasher, &context.handshake_hash);
    feed_bytes(&mut hasher, &context.transport_binding);
    feed_bytes(&mut hasher, context.transport_kind.as_bytes());
    feed_bytes(&mut hasher, context.channel_id.as_bytes());
    hasher.update(context.channel_generation.to_be_bytes());
    feed_bytes(&mut hasher, &context.transcript_digest);
    feed_bytes(&mut hasher, context.local_runtime_instance_id.as_bytes());
    feed_bytes(&mut hasher, context.peer_runtime_instance_id.as_bytes());
    hasher.update(context.peer_credential_expires_at_epoch_secs.to_be_bytes());
    feed_bytes(&mut hasher, &context.current_policy_binding);
    feed_bytes(&mut hasher, &context.current_state_binding);
    hasher.finalize().into()
}

type LineageEntry = (ContextRotationDigest, u64, Arc<VerifiedPeerContext>);

#[derive(Default)]
struct RotationLineageRegistry {
    by_lineage: std::collections::HashMap<u64, std::collections::VecDeque<LineageEntry>>,
    by_context: std::collections::HashMap<ContextRotationDigest, (u64, u64)>,
}

impl RotationLineageRegistry {
    fn record(
        &mut self,
        lineage_id: u64,
        prev: (ContextRotationDigest, Arc<VerifiedPeerContext>),
        next: (ContextRotationDigest, Arc<VerifiedPeerContext>),
    ) {
        let (prev_digest, prev_ctx) = prev;
        let (next_digest, next_ctx) = next;
        let history = self.by_lineage.entry(lineage_id).or_default();
        let next_seq = match history.back() {
            Some((last_digest, last_seq, _)) if *last_digest == prev_digest => {
                last_seq.saturating_add(1)
            }
            _ => {
                for (digest, _, _) in history.drain(..) {
                    if self
                        .by_context
                        .get(&digest)
                        .is_some_and(|(owner, _)| *owner == lineage_id)
                    {
                        self.by_context.remove(&digest);
                    }
                }
                history.push_back((prev_digest, 0, prev_ctx));
                self.by_context.insert(prev_digest, (lineage_id, 0));
                1
            }
        };
        history.push_back((next_digest, next_seq, next_ctx));
        self.by_context.insert(next_digest, (lineage_id, next_seq));
        while history.len() > MAX_ROTATION_LINEAGE_HISTORY {
            if let Some((evicted, _, _)) = history.pop_front()
                && self
                    .by_context
                    .get(&evicted)
                    .is_some_and(|(owner, _)| *owner == lineage_id)
            {
                self.by_context.remove(&evicted);
            }
        }
    }

    fn clear_lineage(&mut self, lineage_id: u64) {
        if let Some(history) = self.by_lineage.remove(&lineage_id) {
            for (digest, _, _) in history {
                if self
                    .by_context
                    .get(&digest)
                    .is_some_and(|(owner, _)| *owner == lineage_id)
                {
                    self.by_context.remove(&digest);
                }
            }
        }
    }

    fn succeeds(&self, earlier: &ContextRotationDigest, current: &ContextRotationDigest) -> bool {
        let (Some((earlier_id, earlier_seq)), Some((current_id, current_seq))) =
            (self.by_context.get(earlier), self.by_context.get(current))
        else {
            return false;
        };
        earlier_id == current_id && current_seq > earlier_seq
    }

    fn find_ancestor(
        &self,
        current: &ContextRotationDigest,
        claimed_channel_id: &str,
    ) -> Option<Arc<VerifiedPeerContext>> {
        let &(lineage_id, current_seq) = self.by_context.get(current)?;
        let history = self.by_lineage.get(&lineage_id)?;
        history
            .iter()
            .rev()
            .find(|(_, seq, ctx)| *seq < current_seq && ctx.channel_id == claimed_channel_id)
            .map(|(_, _, ctx)| ctx.clone())
    }
}

fn rotation_registry() -> &'static RwLock<RotationLineageRegistry> {
    static REGISTRY: std::sync::OnceLock<RwLock<RotationLineageRegistry>> =
        std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(RotationLineageRegistry::default()))
}

fn rotation_lineage_succeeds(earlier: &VerifiedPeerContext, current: &VerifiedPeerContext) -> bool {
    let earlier_digest = context_rotation_digest(earlier);
    let current_digest = context_rotation_digest(current);
    rotation_registry()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .succeeds(&earlier_digest, &current_digest)
}

#[derive(Debug)]
struct CellLineageTracker {
    lineage_id: AtomicU64,
    /// Per-cell mirror of `(digest, seq)` so [`SecureCell::accepts_pinned_channel`]
    /// on fragment send/receive hot paths never contends on the process-wide
    /// lineage registry.
    local: RwLock<std::collections::VecDeque<(ContextRotationDigest, u64)>>,
}

impl CellLineageTracker {
    fn new() -> Self {
        Self {
            lineage_id: AtomicU64::new(NEXT_ROTATION_LINEAGE_ID.fetch_add(1, Ordering::Relaxed)),
            local: RwLock::new(std::collections::VecDeque::new()),
        }
    }

    fn record_rotation(&self, prev: &Arc<VerifiedPeerContext>, next: &Arc<VerifiedPeerContext>) {
        let id = self.lineage_id.load(Ordering::Acquire);
        let prev_digest = context_rotation_digest(prev);
        let next_digest = context_rotation_digest(next);
        {
            let mut local = self.local.write().unwrap_or_else(|p| p.into_inner());
            let next_seq = match local.back().copied() {
                Some((last_digest, last_seq)) if last_digest == prev_digest => {
                    last_seq.saturating_add(1)
                }
                _ => {
                    local.clear();
                    local.push_back((prev_digest, 0));
                    1
                }
            };
            local.push_back((next_digest, next_seq));
            while local.len() > MAX_ROTATION_LINEAGE_HISTORY {
                local.pop_front();
            }
        }
        rotation_registry()
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .record(id, (prev_digest, prev.clone()), (next_digest, next.clone()));
    }

    fn succeeds_local(&self, earlier: &VerifiedPeerContext, current: &VerifiedPeerContext) -> bool {
        let local = self.local.read().unwrap_or_else(|p| p.into_inner());
        if local.is_empty() {
            return false;
        }
        let earlier_digest = context_rotation_digest(earlier);
        let current_digest = context_rotation_digest(current);
        let mut earlier_seq = None;
        let mut current_seq = None;
        for &(digest, seq) in local.iter() {
            if digest == earlier_digest {
                earlier_seq = Some(seq);
            }
            if digest == current_digest {
                current_seq = Some(seq);
            }
        }
        matches!((earlier_seq, current_seq), (Some(e), Some(c)) if c > e)
    }

    fn reset(&self) {
        self.local
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        let fresh = NEXT_ROTATION_LINEAGE_ID.fetch_add(1, Ordering::Relaxed);
        let old = self.lineage_id.swap(fresh, Ordering::AcqRel);
        rotation_registry()
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear_lineage(old);
    }
}

impl Drop for CellLineageTracker {
    fn drop(&mut self) {
        let id = *self.lineage_id.get_mut();
        rotation_registry()
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear_lineage(id);
    }
}

/// A locally verified grant applies to the exact handshake or its verified
/// in-channel certificate rotation on the same physical transport session.
#[derive(Clone, Debug)]
pub(crate) struct RpcPin {
    pub(crate) channel: Arc<VerifiedPeerContext>,
    pub(crate) not_after_ms: u64,
}
impl RpcPin {
    pub(crate) fn check(&self, current: Option<Arc<VerifiedPeerContext>>) -> NetworkResult<()> {
        let now = actr_protocol::verifier::now_ms();
        let matching_live = current
            .as_deref()
            .filter(|live| live.is_same_or_in_channel_rotation_of(&self.channel));
        let credential_not_after_ms = matching_live
            .map_or(self.channel.peer_credential_expires_at_epoch_secs, |live| {
                live.peer_credential_expires_at_epoch_secs
            })
            .saturating_mul(1000);
        if std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .is_err()
            || now == 0
            || now >= self.not_after_ms
            || now >= credential_not_after_ms
        {
            return Err(NetworkError::CredentialExpired(
                "RPC channel authorization expired".into(),
            ));
        }
        if matching_live.is_none() {
            return Err(NetworkError::PermissionError(
                "RPC physical channel changed".into(),
            ));
        }
        Ok(())
    }
}

/// Secure-channel state for a physical `WireHandle` session. See RFC-0563 §1.
///
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecureChannelState {
    /// Pre-handshake. Not sendable.
    New,
    /// Handshake in flight. Not sendable.
    Handshaking,
    /// Mutual auth + key confirmation complete. Sendable.
    Verified,
    /// Key rotation in progress. Not sendable.
    Rekeying,
    /// Transport closed. Terminal, not sendable.
    Closed,
    /// Auth/transport failed. Terminal, not sendable.
    Failed,
}

impl SecureChannelState {
    const fn as_u8(self) -> u8 {
        match self {
            Self::New => 0,
            Self::Handshaking => 1,
            Self::Verified => 2,
            Self::Rekeying => 3,
            Self::Closed => 4,
            Self::Failed => 5,
        }
    }

    const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::New,
            1 => Self::Handshaking,
            2 => Self::Verified,
            3 => Self::Rekeying,
            4 => Self::Closed,
            _ => Self::Failed,
        }
    }

    /// The authoritative sendability predicate (RFC-0563, aligned with #504):
    /// `Sendable = transport ready + mutual authentication + key confirmation`.
    ///
    pub const fn is_sendable(self) -> bool {
        matches!(self, Self::Verified)
    }

    /// Whether this state is terminal (no further transitions possible).
    /// The `WirePool` state-listener task uses this to exit once the wire it
    /// tracks is retired, so the task does not park forever holding an `Arc`
    /// to a closed/failed wire (RFC-0563 review point 2 lifecycle coupling).
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Closed | Self::Failed)
    }

    /// Whether a transition `from → to` is legal. See RFC-0563 §1 state machine.
    ///
    /// Terminal states (`Closed`, `Failed`) admit no outgoing transitions.
    const fn is_legal_transition(from: Self, to: Self) -> bool {
        use SecureChannelState as S;
        matches!(
            (from, to),
            (S::New, S::Handshaking)
                | (S::New, S::Closed)
                | (S::New, S::Failed)
                | (S::Handshaking, S::Verified)
                | (S::Handshaking, S::Closed)
                | (S::Handshaking, S::Failed)
                | (S::Verified, S::Rekeying)
                | (S::Verified, S::Closed)
                | (S::Verified, S::Failed)
                | (S::Rekeying, S::Verified)
                | (S::Rekeying, S::Closed)
                | (S::Rekeying, S::Failed)
        )
    }
}

/// Lock-free secure-channel state cell owned by a physical `WireHandle`.
///
/// Mirrors the generation+`Notify` pattern of `DataChannelStateSignal`
/// (`lane.rs`): the `secure_epoch` counter closes the `Notify` registration
/// window so a transition landing immediately before a listener arms its
/// notification is still observable through [`Self::wait_after`]. Every
/// validated transition bumps the epoch (Release) and wakes waiters, so:
/// - `WirePool` can observe `Handshaking → Verified` (and rekey/terminal)
///   transitions exactly once and re-broadcast the ready set (point 2);
/// - already-acquired `SecureDataLane`s see the rotated epoch and refuse
///   further `send`/`recv` (point 3).
///
/// All loads use `Acquire`, all epoch bumps use `AcqRel` (point 6): future code
/// installs transcript/session keys before publishing `Verified`, and the
/// Release/Acquire pair guarantees that publication is visible only after the
/// keys are.
#[derive(Clone, Debug)]
pub(crate) struct SecureCell {
    transitions: Arc<RwLock<()>>,
    state: Arc<AtomicU8>,
    secure_epoch: Arc<AtomicU64>,
    path_rotation: Arc<AtomicU64>,
    changed: Arc<tokio::sync::Notify>,
    verified_peer: Arc<RwLock<Option<Arc<VerifiedPeerContext>>>>,
    lineage: Arc<CellLineageTracker>,
}

impl SecureCell {
    pub(crate) fn new(initial: SecureChannelState) -> Self {
        assert_ne!(initial, SecureChannelState::Verified);
        Self {
            transitions: Arc::default(),
            state: Arc::new(AtomicU8::new(initial.as_u8())),
            secure_epoch: Arc::new(AtomicU64::new(0)),
            path_rotation: Arc::new(AtomicU64::new(0)),
            changed: Arc::new(tokio::sync::Notify::new()),
            verified_peer: Arc::new(RwLock::new(None)),
            lineage: Arc::new(CellLineageTracker::new()),
        }
    }

    #[cfg(test)]
    pub(crate) fn new_verified(context: VerifiedPeerContext) -> Self {
        let cell = Self::new(SecureChannelState::Handshaking);
        assert!(cell.publish_verified(SecureChannelState::Handshaking, context));
        cell
    }

    /// Current secure-channel state (Acquire — pairs with transition Release).
    pub(crate) fn state(&self) -> SecureChannelState {
        SecureChannelState::from_u8(self.state.load(Ordering::Acquire))
    }

    /// Current secure epoch. Bumps on every validated transition.
    pub(crate) fn epoch(&self) -> u64 {
        self.secure_epoch.load(Ordering::Acquire)
    }

    /// Immutable verified identity and binding for this channel generation.
    pub(crate) fn verified_peer(&self) -> Option<Arc<VerifiedPeerContext>> {
        let context = self
            .verified_peer
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        context
            .as_ref()
            .filter(|peer| {
                self.state() == SecureChannelState::Verified
                    && peer.peer_credential_expires_at_epoch_secs > now
            })
            .cloned()
    }

    /// Publish a complete context before the `Verified` state becomes visible.
    ///
    /// The context write lock serializes rekey publication. If the state CAS
    /// loses to a concurrent terminal transition, the previous context/state is
    /// retained and no readiness notification is emitted.
    pub(crate) fn publish_verified(
        &self,
        from: SecureChannelState,
        context: VerifiedPeerContext,
    ) -> bool {
        if !SecureChannelState::is_legal_transition(from, SecureChannelState::Verified) {
            return false;
        }

        let _transition = self.transitions.write().unwrap_or_else(|p| p.into_inner());
        let mut slot = self
            .verified_peer
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous = slot.replace(Arc::new(context));
        if self
            .state
            .compare_exchange(
                from.as_u8(),
                SecureChannelState::Verified.as_u8(),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            *slot = previous;
            return false;
        }
        drop(slot);
        self.lineage.reset();
        self.secure_epoch.fetch_add(1, Ordering::AcqRel);
        self.changed.notify_waiters();
        true
    }

    /// Atomically replace the verified context during a make-before-break
    /// in-channel certificate rotation on an already-`Verified` transport
    /// session (e.g., WebRTC `RpcReliable` over an unchanged DTLS association).
    ///
    /// Succeeds only if the cell is currently `Verified` with an unexpired
    /// context and `context` preserves every peer, runtime-instance, Actr-key,
    /// transport-binding, and policy/state invariant. Does not bump
    /// `secure_epoch` because the underlying DTLS transport and endpoint
    /// security bindings are uninterrupted, keeping active lanes, media
    /// writers, and multi-fragment transfers intact while chaining rotation
    /// lineage for in-flight pinned RPCs.
    pub(crate) fn publish_in_channel_rotation(&self, context: VerifiedPeerContext) -> bool {
        let _transition = self.transitions.write().unwrap_or_else(|p| p.into_inner());
        if self.state() != SecureChannelState::Verified {
            return false;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut slot = self
            .verified_peer
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(previous) = slot.as_ref() else {
            return false;
        };
        if previous.peer_credential_expires_at_epoch_secs <= now
            || context.peer_credential_expires_at_epoch_secs <= now
            || !context.can_rotate_in_channel_from(previous)
        {
            return false;
        }
        let next = Arc::new(context);
        self.lineage.record_rotation(previous, &next);
        *slot = Some(next);
        drop(slot);
        // Wake listeners observing cell changes without bumping `secure_epoch`
        // (`wait_after` loops until `secure_epoch` changes, so active lanes
        // remain uninterrupted).
        self.changed.notify_waiters();
        true
    }

    /// Whether this cell is currently `Verified`, unexpired, and its current
    /// context is either `pinned` or an uninterrupted in-channel rotation of
    /// `pinned` on this cell.
    pub(crate) fn accepts_pinned_channel(&self, pinned: &VerifiedPeerContext) -> bool {
        self.verified_peer().is_some_and(|current| {
            std::ptr::eq(current.as_ref(), pinned)
                || current.as_ref() == pinned
                || (current.can_rotate_in_channel_from(pinned)
                    && self.lineage.succeeds_local(pinned, &current))
        })
    }

    pub(crate) fn is_io_sendable(&self) -> bool {
        self.verified_peer().is_some()
    }

    /// Validated compare-and-set: applies `to` only if the current state is
    /// `from` AND `(from, to)` is a legal transition. On success bumps the
    /// epoch (AcqRel) and wakes waiters; returns `true`. Returns `false`
    /// otherwise (no state change, no wake).
    pub(crate) fn set_state_validated(
        &self,
        from: SecureChannelState,
        to: SecureChannelState,
    ) -> bool {
        if !SecureChannelState::is_legal_transition(from, to) || to == SecureChannelState::Verified
        {
            return false;
        }
        let _transition = self.transitions.write().unwrap_or_else(|p| p.into_inner());
        let prev = self.state.compare_exchange(
            from.as_u8(),
            to.as_u8(),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        if prev.is_err() {
            return false;
        }
        self.lineage.reset();
        self.secure_epoch.fetch_add(1, Ordering::AcqRel);
        self.changed.notify_waiters();
        true
    }

    /// Soft ICE recovery may keep DTLS alive. Require a new verifier grant
    /// even when the authenticated certificate and PC generation stay fixed.
    ///
    /// Does not bump `secure_epoch` or wake `wait_after`: the DTLS/Noise
    /// session did not rekey, so active `SecureDataLane`s remain valid while
    /// stale `RpcPin`s are rejected via the updated `transport_binding`.
    pub(crate) fn rotate_path(&self, transport_epoch: u64, ice_generation: u64) {
        let _transition = self.transitions.write().unwrap_or_else(|p| p.into_inner());
        let mut slot = self
            .verified_peer
            .write()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(channel) = slot.as_mut()
            && self.state() == SecureChannelState::Verified
        {
            self.lineage.reset();
            let context = Arc::make_mut(channel);
            let next = self
                .path_rotation
                .fetch_add(1, Ordering::AcqRel)
                .saturating_add(1);
            context.transport_binding = actr_protocol::verifier::hash_bytes(
                &[
                    b"actrium/webrtc-ice-path/1".as_slice(),
                    &context.transport_binding,
                    &transport_epoch.to_be_bytes(),
                    &ice_generation.to_be_bytes(),
                    &next.to_be_bytes(),
                ]
                .concat(),
            )
            .to_vec();
        }
    }

    /// Serialize a single nonblocking socket poll against retirement and rekey.
    pub(crate) fn write_guard(&self) -> std::sync::RwLockReadGuard<'_, ()> {
        self.transitions.read().unwrap_or_else(|p| p.into_inner())
    }

    /// Drive the secure state to a terminal state regardless of the current
    /// value (used by `connect()` failure and `close()`). Returns the state
    /// that was observed before the transition (so callers can log it). Still
    /// validates legality: a terminal state is a no-op.
    pub(crate) fn drive_terminal(&self, to: SecureChannelState) -> SecureChannelState {
        debug_assert!(to.is_terminal());
        loop {
            let current = self.state();
            if current.is_terminal() || self.set_state_validated(current, to) {
                return current;
            }
        }
    }

    /// Wait for physical-session retirement without treating a rekey as death.
    pub(crate) async fn wait_terminal(&self) {
        loop {
            let epoch = self.epoch();
            if self.state().is_terminal() {
                return;
            }
            self.wait_after(epoch).await;
        }
    }

    /// Wait until the epoch advances past `observed_epoch`. Mirrors
    /// `DataChannelStateSignal::wait_after` to close the `Notify` registration
    /// window: a transition landing between the generation check and arming the
    /// notification is still observed.
    pub(crate) async fn wait_after(&self, observed_epoch: u64) {
        loop {
            if self.epoch() != observed_epoch {
                return;
            }
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.epoch() != observed_epoch {
                return;
            }
            changed.await;
        }
    }
}

/// `DataLane` decorator that gates `send`/`recv` on the owning session's
/// `SecureCell`. Created at lane-creation time by the physical `WireHandle`
/// impl, so the *cached* lane is the gated lane — the inbound reader's
/// `recv()` and the outbound `send()` both pass through one gate (point 3).
///
/// The `epoch_at_wrap` snapshot invalidates already-acquired lanes on a
/// `Rekeying` rotation even if the state later returns to sendable: a lane
/// acquired under epoch N refuses I/O once the epoch advances to N+1, forcing
/// the caller to re-acquire a fresh lane bound to the new epoch.
#[derive(Debug)]
pub(crate) struct SecureDataLane {
    inner: Arc<dyn DataLane>,
    cell: SecureCell,
    epoch_at_wrap: u64,
}

impl SecureDataLane {
    pub(crate) fn new(inner: Arc<dyn DataLane>, cell: SecureCell) -> Self {
        Self {
            epoch_at_wrap: cell.epoch(),
            inner,
            cell,
        }
    }

    /// Check the secure gate. Error mapping is load-bearing for `DestTransport`:
    /// - terminal state → `ConnectionClosed` (closed-like; evicting the wire IS
    ///   the right response);
    /// - epoch rotated or alive-but-not-sendable (`New`/`Handshaking`/
    ///   `Rekeying`) → `SecureChannelNotReady` (NOT closed-like; the caller
    ///   waits for secure readiness and re-acquires a lane — a rekey must not
    ///   tear down the transport).
    ///
    /// Terminal MUST be checked before the epoch comparison: a terminal
    /// transition also bumps the epoch, so an epoch-first check would surface a
    /// dead wire as `SecureChannelNotReady` and park the caller on a readiness
    /// that can never arrive.
    fn gate(&self) -> NetworkResult<()> {
        let state = self.cell.state();
        if state.is_terminal() {
            return Err(NetworkError::ConnectionClosed(format!(
                "secure channel terminal ({state:?})"
            )));
        }
        if self.cell.epoch() != self.epoch_at_wrap {
            return Err(NetworkError::SecureChannelNotReady(
                "secure epoch rotated; lane no longer valid".to_string(),
            ));
        }
        if !self.cell.is_io_sendable() {
            return Err(NetworkError::SecureChannelNotReady(format!(
                "secure channel not sendable ({state:?}, verified context: {})",
                self.cell.verified_peer().is_some()
            )));
        }
        Ok(())
    }
}

#[async_trait]
impl DataLane for SecureDataLane {
    async fn send_pinned_with_progress(
        &self,
        data: Bytes,
        channel: &VerifiedPeerContext,
        not_after_ms: u64,
    ) -> SendAttemptResult {
        if let Err(e) = self.gate().and_then(|()| {
            RpcPin {
                channel: Arc::new(channel.clone()),
                not_after_ms,
            }
            .check(self.cell.verified_peer())
        }) {
            return SendAttemptResult::failed_pre_send(e);
        }
        self.inner
            .send_pinned_with_progress(data, channel, not_after_ms)
            .await
    }

    async fn send(&self, data: Bytes) -> NetworkResult<()> {
        self.send_with_progress(data).await.into_result()
    }

    async fn send_with_progress(&self, data: Bytes) -> SendAttemptResult {
        // The gate check is provably pre-send (it inspects session state
        // before touching `inner`), so gate failures stay `NotAttempted`:
        // the bounded readiness-wait → lane re-acquisition self-heal trip is
        // safe because nothing entered a transport. A permanently rotated
        // epoch wastes at most that one bounded trip before the lane is
        // re-wrapped on the current epoch or its wire is evicted.
        if let Err(error) = self.gate() {
            return SendAttemptResult::failed_pre_send(error);
        }
        self.inner.send_with_progress(data).await
    }

    async fn recv(&self) -> NetworkResult<Bytes> {
        self.gate()?;
        // Race the pending receive against a secure rotation and re-check
        // before delivery: a receive that starts while `Verified` must not
        // deliver its frame after the session entered `Rekeying` (or any other
        // non-sendable state). Canceling `inner.recv()` may drop one in-flight
        // frame — that is the correct fail-closed behavior on rotation.
        let frame = tokio::select! {
            frame = self.inner.recv() => frame?,
            _ = self.cell.wait_after(self.epoch_at_wrap) => {
                // Epoch rotated while the receive was pending; gate() now
                // reports the precise cause (terminal vs not-ready).
                self.gate()?;
                unreachable!("gate must fail after epoch rotation");
            }
        };
        self.gate()?;
        Ok(frame)
    }

    async fn try_recv(&self) -> NetworkResult<Option<Bytes>> {
        self.gate()?;
        self.inner.try_recv().await
    }

    async fn send_envelope(&self, envelope: actr_protocol::RpcEnvelope) -> NetworkResult<()> {
        self.gate()?;
        self.inner.send_envelope(envelope).await
    }

    async fn recv_envelope(&self) -> NetworkResult<actr_protocol::RpcEnvelope> {
        self.gate()?;
        // Same rotation race + pre-delivery re-check as `recv` above.
        let envelope = tokio::select! {
            envelope = self.inner.recv_envelope() => envelope?,
            _ = self.cell.wait_after(self.epoch_at_wrap) => {
                self.gate()?;
                unreachable!("gate must fail after epoch rotation");
            }
        };
        self.gate()?;
        Ok(envelope)
    }

    fn lane_type(&self) -> &'static str {
        self.inner.lane_type()
    }

    fn is_healthy(&self) -> bool {
        self.cell.is_io_sendable()
            && self.cell.epoch() == self.epoch_at_wrap
            && self.inner.is_healthy()
    }
}

#[cfg(any(test, feature = "test-utils"))]
pub(crate) fn test_context(channel_generation: u64) -> VerifiedPeerContext {
    VerifiedPeerContext {
        local_actr_id: ActrId {
            realm: "local@example.com".into(),
            serial_number: 1,
        },
        peer_actr_id: ActrId {
            realm: "peer@example.com".into(),
            serial_number: 2,
        },
        peer_actr_type: ActrType {
            publisher: "acme".into(),
            name: "front".into(),
            version: "1.0.0".into(),
        },
        peer_member: "member-1".into(),
        peer_client_key: "client-1".into(),
        peer_role: "opaque-verified-role".into(),
        local_actr_public_key: vec![4; 32],
        peer_actr_public_key: vec![7; 32],
        local_noise_public_key: vec![5; 32],
        peer_noise_public_key: vec![6; 32],
        handshake_hash: vec![11; 32],
        transport_binding: vec![12; 32],
        transport_kind: "relay".into(),
        channel_id: "channel-1".into(),
        channel_generation,
        transcript_digest: vec![8; 32],
        local_runtime_instance_id: "runtime-local".into(),
        peer_runtime_instance_id: "runtime-peer".into(),
        peer_credential_expires_at_epoch_secs: 4_000_000_000,
        current_policy_binding: vec![9; 32],
        current_state_binding: vec![10; 32],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inner lane whose send fails after an ambiguous partial write.
    #[derive(Debug)]
    struct AmbiguousInnerLane;

    #[async_trait::async_trait]
    impl DataLane for AmbiguousInnerLane {
        async fn send(&self, _data: Bytes) -> NetworkResult<()> {
            unreachable!("AmbiguousInnerLane is driven through send_with_progress")
        }

        async fn send_with_progress(&self, _data: Bytes) -> SendAttemptResult {
            SendAttemptResult::failed(
                NetworkError::SendError("partial write".into()),
                DeliveryProgress::Unknown,
            )
        }

        fn lane_type(&self) -> &'static str {
            "ambiguous-inner"
        }
    }

    #[tokio::test]
    async fn secure_lane_preserves_inner_uncertain_progress() {
        let cell = SecureCell::new_verified(test_context(1));
        let lane = SecureDataLane::new(Arc::new(AmbiguousInnerLane), cell);

        let attempt = lane
            .send_with_progress(Bytes::from_static(b"payload"))
            .await;

        assert!(
            matches!(attempt.result, Err(NetworkError::SendError(_))),
            "the inner error must pass through the decorator: {attempt:?}"
        );
        assert_eq!(
            attempt.progress,
            DeliveryProgress::Unknown,
            "the decorator must not reclassify an inner ambiguous failure"
        );
    }

    #[tokio::test]
    async fn secure_gate_failure_is_proven_not_attempted() {
        // A not-sendable secure state rejects before the inner lane is ever
        // invoked: no bytes can have entered the transport.
        let cell = SecureCell::new(SecureChannelState::Rekeying);
        let lane = SecureDataLane::new(Arc::new(AmbiguousInnerLane), cell);

        let attempt = lane
            .send_with_progress(Bytes::from_static(b"payload"))
            .await;

        assert!(matches!(
            attempt.result,
            Err(NetworkError::SecureChannelNotReady(_))
        ));
        assert_eq!(attempt.progress, DeliveryProgress::NotAttempted);
    }

    #[tokio::test]
    async fn actrium_cell_allows_io_only_after_context_and_verified_publication() {
        let cell = SecureCell::new(SecureChannelState::Handshaking);
        let lane = SecureDataLane::new(Arc::new(AmbiguousInnerLane), cell.clone());

        let before = lane
            .send_with_progress(Bytes::from_static(b"payload"))
            .await;
        assert!(matches!(
            before.result,
            Err(NetworkError::SecureChannelNotReady(_))
        ));
        assert_eq!(before.progress, DeliveryProgress::NotAttempted);
        assert!(matches!(
            lane.recv().await,
            Err(NetworkError::SecureChannelNotReady(_))
        ));
        assert!(cell.verified_peer().is_none());

        assert!(
            !cell.set_state_validated(
                SecureChannelState::Handshaking,
                SecureChannelState::Verified,
            ),
            "strict cells cannot publish Verified without a context"
        );
        let context = test_context(7);
        assert!(cell.publish_verified(SecureChannelState::Handshaking, context.clone()));
        assert_eq!(cell.verified_peer().as_deref(), Some(&context));

        // Lanes wrap an epoch, so acquire a fresh lane after publication just
        // as the production readiness/reacquisition path does.
        let lane = SecureDataLane::new(Arc::new(AmbiguousInnerLane), cell);
        let after = lane
            .send_with_progress(Bytes::from_static(b"payload"))
            .await;
        assert!(
            matches!(after.result, Err(NetworkError::SendError(_))),
            "the verified lane must reach the inner transport: {after:?}"
        );
        assert_eq!(after.progress, DeliveryProgress::Unknown);
        assert!(
            matches!(lane.recv().await, Err(NetworkError::InvalidOperation(_))),
            "a verified receive must reach the inner lane rather than stop at the secure gate"
        );
    }

    #[test]
    fn soft_ice_recovery_invalidates_the_previous_rpc_grant() {
        let cell = SecureCell::new_verified(test_context(2));
        let old = cell.verified_peer().unwrap();
        let pin = RpcPin {
            channel: old.clone(),
            not_after_ms: actr_protocol::verifier::now_ms() + 5000,
        };
        pin.check(cell.verified_peer()).unwrap();
        cell.rotate_path(1, 2);
        let new = cell.verified_peer().unwrap();
        assert_eq!(old.channel_generation, new.channel_generation);
        assert_ne!(old.transport_binding, new.transport_binding);
        assert!(pin.check(Some(new)).is_err());
    }

    #[tokio::test]
    async fn rotate_path_updates_binding_without_bumping_epoch_or_waking_waiters() {
        let cell = SecureCell::new_verified(test_context(2));
        let epoch_before = cell.epoch();
        let old = cell.verified_peer().unwrap();

        let wait = cell.wait_after(epoch_before);
        tokio::pin!(wait);
        assert!(futures_util::poll!(wait.as_mut()).is_pending());

        cell.rotate_path(1, 2);
        assert_eq!(cell.epoch(), epoch_before);
        let after_first = cell.verified_peer().unwrap();
        assert_ne!(old.transport_binding, after_first.transport_binding);
        assert!(futures_util::poll!(wait.as_mut()).is_pending());

        cell.rotate_path(1, 3);
        assert_eq!(cell.epoch(), epoch_before);
        let after_second = cell.verified_peer().unwrap();
        assert_ne!(
            after_first.transport_binding,
            after_second.transport_binding
        );
        assert!(futures_util::poll!(wait.as_mut()).is_pending());
    }

    #[test]
    fn actrium_rekey_requires_a_new_generation_context() {
        let cell = SecureCell::new_verified(test_context(1));
        assert!(
            cell.set_state_validated(SecureChannelState::Verified, SecureChannelState::Rekeying,)
        );
        assert!(!cell.is_io_sendable());
        assert!(
            !cell.set_state_validated(SecureChannelState::Rekeying, SecureChannelState::Verified,),
            "rekey cannot silently reuse generation 1"
        );

        let generation_two = test_context(2);
        assert!(cell.publish_verified(SecureChannelState::Rekeying, generation_two.clone()));
        assert_eq!(cell.verified_peer().as_deref(), Some(&generation_two));
        assert!(cell.is_io_sendable());
    }

    #[test]
    fn failed_verified_publication_preserves_previous_context_and_state() {
        let cell = SecureCell::new_verified(test_context(3));
        let before = cell.verified_peer();
        assert!(!cell.publish_verified(SecureChannelState::Verified, test_context(4)));
        assert_eq!(cell.state(), SecureChannelState::Verified);
        assert_eq!(cell.verified_peer(), before);
        assert_eq!(cell.epoch(), 1);
    }

    #[test]
    fn in_channel_rotation_preserves_epoch_and_chains_pin_lineage_until_path_or_state_reset() {
        let mut initial = test_context(1);
        initial.channel_id = "rtc:lineage-gen-1".into();
        initial.peer_credential_expires_at_epoch_secs = 4_000_000_000;
        let cell = SecureCell::new_verified(initial.clone());
        let epoch_before = cell.epoch();
        let pin = RpcPin {
            channel: Arc::new(initial.clone()),
            not_after_ms: actr_protocol::verifier::now_ms() + 30_000,
        };

        let mut rotated = initial.clone();
        rotated.channel_generation = 2;
        rotated.channel_id = "rtc:lineage-gen-2".into();
        rotated.handshake_hash = vec![21; 32];
        rotated.transcript_digest = vec![22; 32];
        rotated.local_noise_public_key = vec![23; 32];
        rotated.peer_noise_public_key = vec![24; 32];
        rotated.peer_credential_expires_at_epoch_secs = 4_000_000_300;

        // Rejected replacements must leave the active pin intact.
        let changes: &[fn(&mut VerifiedPeerContext)] = &[
            |c| c.peer_actr_id.serial_number += 1,
            |c| c.peer_role.push_str("-changed"),
            |c| c.peer_actr_public_key[0] ^= 1,
            |c| c.local_actr_public_key[0] ^= 1,
            |c| c.peer_runtime_instance_id.push_str("-restarted"),
            |c| c.current_policy_binding[0] ^= 1,
            |c| c.current_state_binding[0] ^= 1,
            |c| c.transport_binding[0] ^= 1,
        ];
        for change in changes {
            let mut changed = rotated.clone();
            change(&mut changed);
            assert!(!cell.publish_in_channel_rotation(changed));
            assert_eq!(cell.verified_peer().as_deref(), Some(&initial));
        }

        assert!(cell.publish_in_channel_rotation(rotated.clone()));
        assert_eq!(cell.epoch(), epoch_before);
        assert!(cell.accepts_pinned_channel(&initial));
        assert!(rotated.is_same_or_in_channel_rotation_of(&initial));
        assert!(pin.check(cell.verified_peer()).is_ok());
        assert_eq!(
            rotated
                .resolve_unexpired_in_channel_ancestor(&initial.channel_id, 3_999_999_999)
                .as_deref(),
            Some(&initial)
        );
        assert!(
            rotated
                .resolve_unexpired_in_channel_ancestor(&initial.channel_id, 4_000_000_000)
                .is_none(),
            "expired ancestor certificate must not be resolved"
        );

        // An unrelated context from another channel/cell never matches.
        let mut unrelated = rotated.clone();
        unrelated.channel_id = "rtc:other".into();
        assert!(!unrelated.is_same_or_in_channel_rotation_of(&initial));
        assert!(
            unrelated
                .resolve_unexpired_in_channel_ancestor(&initial.channel_id, 3_999_999_999)
                .is_none()
        );

        // Soft ICE path rotation invalidates prior lineage immediately.
        cell.rotate_path(1, 2);
        assert!(!cell.accepts_pinned_channel(&initial));
        assert!(pin.check(cell.verified_peer()).is_err());
        assert!(
            cell.verified_peer()
                .unwrap()
                .resolve_unexpired_in_channel_ancestor(&initial.channel_id, 3_999_999_999)
                .is_none()
        );
    }

    #[tokio::test]
    async fn publish_in_channel_rotation_notifies_changed_without_waking_epoch_waiters() {
        let mut initial = test_context(1);
        initial.channel_id = "rtc:epoch-gen-1".into();
        initial.peer_credential_expires_at_epoch_secs = 4_000_000_000;
        let cell = SecureCell::new_verified(initial.clone());
        let epoch_before = cell.epoch();

        let changed = cell.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();

        let wait_epoch = cell.wait_after(epoch_before);
        tokio::pin!(wait_epoch);
        assert!(futures_util::poll!(wait_epoch.as_mut()).is_pending());

        let mut rotated = initial;
        rotated.channel_generation = 2;
        rotated.channel_id = "rtc:epoch-gen-2".into();
        rotated.peer_credential_expires_at_epoch_secs = 4_000_000_300;
        assert!(cell.publish_in_channel_rotation(rotated));

        // Direct `changed` subscribers wake immediately, while `wait_after`
        // keeps active epoch-bound lanes open.
        assert!(futures_util::poll!(changed.as_mut()).is_ready());
        assert_eq!(cell.epoch(), epoch_before);
        assert!(futures_util::poll!(wait_epoch.as_mut()).is_pending());
    }
}
