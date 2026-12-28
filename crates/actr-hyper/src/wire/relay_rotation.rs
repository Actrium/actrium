//! Relay v2 renews two different leases. The relay authenticates the routing
//! credential on the existing socket. Peers then run a fresh Actr/Noise
//! exchange inside the still authenticated, ordered v1 application stream.
use super::*;
use futures_util::future::BoxFuture;
use std::collections::VecDeque;

type IdentityPair = (Arc<LocalIdentity>, Arc<ActrChannelIdentity>);
const ROTATION_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

// Give WebRTC first use of the shared cache. Scale down for short leases.
fn rotate_at(expires: u64) -> u64 {
    expires.saturating_sub(
        (expires.saturating_sub(now_secs()) / 3).clamp(1, RELAY_SOCKET_ROTATION_MARGIN_SECS),
    )
}

pub(super) struct Admission {
    session: u64,
    routing_expires: u64,
    actr_expires: u64,
    due: u64,
    pending: Option<IdentityPair>,
    enrollment: Option<BoxFuture<'static, NetworkResult<IdentityPair>>>,
}

impl Admission {
    pub(super) fn new(session: u64, routing_expires: u64, actr_expires: u64) -> Self {
        let expires = routing_expires.min(actr_expires);
        Self {
            session,
            routing_expires,
            actr_expires,
            due: rotate_at(expires),
            pending: None,
            enrollment: None,
        }
    }

    fn expires(&self) -> u64 {
        self.routing_expires.min(self.actr_expires)
    }

    pub(super) fn poll(&mut self, client: &Arc<RelayClient>, endpoint: &str) -> NetworkResult<()> {
        if now_secs() >= self.expires() {
            return Err(closed());
        }
        if self.enrollment.is_none() && self.pending.is_none() && now_secs() >= self.due {
            let client = client.clone();
            let endpoint = endpoint.to_owned();
            let after = (self.routing_expires, self.actr_expires);
            self.enrollment = Some(Box::pin(async move {
                client
                    .certified_identity_after(&endpoint, Some(after))
                    .await
            }));
        }
        Ok(())
    }

    // Retain the enrollment future across select! iterations: busy sockets must
    // neither cancel an outstanding POST nor stop reading during Issuer I/O.
    pub(super) async fn enrolled(&mut self) -> NetworkResult<IdentityPair> {
        match &mut self.enrollment {
            Some(request) => request.await,
            None => std::future::pending().await,
        }
    }

    pub(super) async fn submit(
        &mut self,
        result: NetworkResult<IdentityPair>,
        transport: &Transport,
    ) -> NetworkResult<()> {
        self.enrollment = None;
        let Ok(pair) = result else {
            // Retry while the previous authorization is live, never beyond it.
            self.due = now_secs() + 2;
            return Ok(());
        };
        let (local, actr) = &pair;
        let old = transport.actr_identity.borrow().clone();
        if !same_local_session(old.claims(), actr.claims()) || now_secs() >= self.expires() {
            return Err(closed());
        }
        if local.expires_at <= self.routing_expires || actr.expires_at() <= self.actr_expires {
            self.due = now_secs() + 2;
            return Ok(());
        }
        let token =
            STANDARD.encode(serde_json::to_vec(&local.relay_credential()).map_err(|_| closed())?);
        transport.control(ClientControl::Renew { token }).await?;
        self.pending = Some(pair);
        Ok(())
    }

    pub(super) fn acknowledge(&mut self, session: u64, transport: &Transport) -> NetworkResult<()> {
        if self.session != session || now_secs() >= self.expires() {
            return Err(closed());
        }
        let (local, actr) = self.pending.take().ok_or_else(closed)?;
        *self = Self::new(session, local.expires_at, actr.expires_at());
        transport.actr_identity.send_replace(actr);
        Ok(())
    }
}

fn same_local_session(
    a: &actr_relay_security::ActrChannelClaims,
    b: &actr_relay_security::ActrChannelClaims,
) -> bool {
    a.realm == b.realm
        && a.actr_id == b.actr_id
        && a.actr_type == b.actr_type
        && a.actr_public_key == b.actr_public_key
        && a.runtime_instance_id == b.runtime_instance_id
        && a.client_key == b.client_key
        && a.role == b.role
        && a.member == b.member
        && a.provider == b.provider
        && a.issuer == b.issuer
        && a.audience == b.audience
        && a.policy_digest == b.policy_digest
        && a.actr_state_digest == b.actr_state_digest
}

// Values outside the four application payload tags. These are carried ONLY
// inside the established Noise session, including its fragmentation, replay,
// and absolute expiry checks. They never appear in an application queue.
const READY: u8 = 0xf0;
const EXCHANGE: u8 = 0xf1;
const COMMIT: u8 = 0xf2;
type Writer = tokio::sync::OwnedMutexGuard<Option<crate::transport::lane::WsWrite>>;

struct PreparedCommit {
    candidate: SecureSession,
    context: VerifiedPeerContext,
}

#[derive(Default)]
pub(super) struct Rotation {
    pub(super) enabled: bool,
    due: Option<u64>,
    remote_ready: bool,
    started_at: Option<tokio::time::Instant>,
    candidate: Option<SecureSession>,
    outbound: VecDeque<Vec<u8>>,
    hold_barrier: bool,
    pending_commit: Option<Box<PreparedCommit>>,
    flushing: bool,
    failed: bool,
    // The initiator's last proof has no native acknowledgement. Keep sends
    // behind that proof until the responder commits. Reads continue on the
    // old cipher, including traffic already in flight in the other direction.
    barrier: Option<Writer>,
}

impl Rotation {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    #[cfg(test)]
    pub(super) fn set_due_for_test(&mut self, due: u64) {
        self.due = Some(due);
    }

    #[cfg(test)]
    pub(super) fn set_started_at_for_test(&mut self, started_at: tokio::time::Instant) {
        self.started_at = Some(started_at);
    }

    #[cfg(test)]
    pub(super) fn set_barrier_for_test(&mut self, writer: Writer) {
        self.barrier = Some(writer);
    }

    #[cfg(test)]
    pub(super) fn has_candidate_for_test(&self) -> bool {
        self.candidate.is_some()
    }

    async fn send(
        entry: &Channel,
        id: u64,
        data: &[u8],
        _writer: &mut Writer,
    ) -> NetworkResult<()> {
        let records = entry
            .security
            .lock()
            .await
            .send(data, now_secs())
            .map_err(secure_error)?;
        for record in records {
            tokio::select! {
                _ = entry.cancel.cancelled() => return Err(closed()),
                res = entry.transport.submit(Message::Binary(
                    encode_data(id, &record).map_err(|_| closed())?,
                )) => res?,
            }
        }
        Ok(())
    }

    fn queue_exchange(&mut self, record: Vec<u8>) {
        let mut frame = Vec::with_capacity(1 + record.len());
        frame.push(EXCHANGE);
        frame.extend(record);
        self.outbound.push_back(frame);
    }

    fn queue_start(&mut self) -> NetworkResult<()> {
        if self.remote_ready
            && let Some(candidate) = &mut self.candidate
            && let Some(first) = candidate.start().map_err(secure_error)?
        {
            self.queue_exchange(first);
        }
        Ok(())
    }

    fn ensure_flushing(&mut self, id: u64, entry: &Arc<Channel>, initial_writer: Option<Writer>) {
        if self.flushing
            || (self.outbound.is_empty() && !self.hold_barrier && self.pending_commit.is_none())
        {
            return;
        }
        self.flushing = true;
        let entry = entry.clone();
        crate::observability::spawn_otel_scoped(async move {
            flush_rotation(id, entry, initial_writer).await;
        });
    }

    fn prepare_commit(&mut self, id: u64, entry: &Channel) -> NetworkResult<PreparedCommit> {
        let candidate = self.candidate.take().ok_or_else(closed)?;
        let verified = candidate.verified_actr().cloned().ok_or_else(closed)?;
        let previous = entry.live.secure.verified_peer().ok_or_else(closed)?;
        if verified.expires_at <= previous.peer_credential_expires_at_epoch_secs {
            return Err(closed());
        }
        let mut context = verified_peer_context(
            entry.local.clone(),
            entry.peer.clone(),
            &id.to_string(),
            previous
                .channel_generation
                .checked_add(1)
                .ok_or_else(closed)?,
            verified,
        )?;
        context.channel_id = logical_id(id, &context.transcript_digest);
        if !context.can_rotate_in_channel_from(&previous) {
            return Err(closed());
        }
        Ok(PreparedCommit { candidate, context })
    }

    pub(super) async fn tick(&mut self, id: u64, entry: &Arc<Channel>) -> NetworkResult<()> {
        if self.failed {
            return Err(closed());
        }
        if self
            .started_at
            .is_some_and(|at| at.elapsed() > ROTATION_HANDSHAKE_TIMEOUT)
        {
            return Err(closed());
        }
        if !self.enabled
            || self.candidate.is_some()
            || self.pending_commit.is_some()
            || self.barrier.is_some()
            || self.flushing
        {
            return Ok(());
        }
        let current = entry.live.secure.verified_peer().ok_or_else(closed)?;
        let expiry = current.peer_credential_expires_at_epoch_secs;
        let due = *self.due.get_or_insert_with(|| rotate_at(expiry));
        let identity = entry.transport.actr_identity.borrow().clone();
        if now_secs() < due || identity.expires_at() <= expiry {
            return Ok(());
        }

        // Never block the shared socket read loop waiting on an active
        // application write; retry on the next 1s tick if the sink is busy.
        let Ok(writer) = entry.conn.sink().try_lock_owned() else {
            return Ok(());
        };
        let peer = entry.peer.to_string_repr();
        let physical = id.to_string();
        let next = if entry.actr_front {
            ActrChannelSession::new_front(&identity, &peer, &physical, now_secs())
        } else {
            ActrChannelSession::new_service(&identity, &peer, &physical, now_secs())
        }
        .map_err(secure_error)?;
        self.started_at = Some(tokio::time::Instant::now());
        self.candidate = Some(next.into_inner());
        self.outbound.push_back(vec![READY]);
        self.queue_start()?;
        self.ensure_flushing(id, entry, Some(writer));
        Ok(())
    }

    pub(super) async fn receive(
        &mut self,
        client: &RelayClient,
        id: u64,
        entry: &Arc<Channel>,
        frame: &[u8],
    ) -> NetworkResult<()> {
        if !self.enabled || self.failed {
            return Err(closed());
        }
        if let Some(writer) = self.barrier.take() {
            if frame != [COMMIT] {
                return Err(closed());
            }
            let prepared = self.prepare_commit(id, entry)?;
            let mut security = entry.security.lock().await;
            if !entry
                .live
                .secure
                .publish_in_channel_rotation(prepared.context)
            {
                return Err(closed());
            }
            *security = prepared.candidate;
            drop(security);
            *self = Self {
                enabled: true,
                ..Self::default()
            };
            drop(writer);
            return Ok(());
        }
        if frame == [READY] && !self.remote_ready {
            self.remote_ready = true;
            if self.candidate.is_some() {
                self.queue_start()?;
                self.ensure_flushing(id, entry, None);
            }
            return Ok(());
        }
        if self.hold_barrier || self.pending_commit.is_some() {
            return Err(closed());
        }
        let record = frame
            .strip_prefix(&[EXCHANGE])
            .filter(|_| self.remote_ready)
            .ok_or_else(closed)?;
        let candidate = self.candidate.as_mut().ok_or_else(closed)?;
        let issuer = match signing_key_id(record).map_err(secure_error)? {
            Some(key) => Some(client.issuer(key).await?),
            None => None,
        };
        let received = candidate
            .receive(record, issuer.as_ref(), now_secs())
            .map_err(secure_error)?;
        if received.application.is_some() {
            return Err(closed());
        }
        for reply in received.outbound {
            self.queue_exchange(reply);
        }
        if received.became_ready {
            if entry.actr_front {
                self.hold_barrier = true;
            } else {
                // Validate commit invariants before queuing [COMMIT] so a
                // rejected peer never receives a spurious COMMIT frame.
                let prepared = self.prepare_commit(id, entry)?;
                self.pending_commit = Some(Box::new(prepared));
            }
        }
        self.ensure_flushing(id, entry, None);
        Ok(())
    }
}

async fn flush_rotation(id: u64, entry: Arc<Channel>, initial_writer: Option<Writer>) {
    let mut writer = match initial_writer {
        Some(writer) => writer,
        None => {
            tokio::select! {
                _ = entry.cancel.cancelled() => {
                    let mut rotation = entry.rotation.lock().await;
                    rotation.flushing = false;
                    return;
                }
                writer = entry.conn.sink().lock_owned() => writer,
            }
        }
    };
    let result: NetworkResult<()> = async {
        loop {
            enum Step {
                Send(Vec<u8>),
                Commit(Box<PreparedCommit>),
                Done,
            }
            let step = {
                let mut rotation = entry.rotation.lock().await;
                if entry.cancel.is_cancelled() || rotation.failed {
                    rotation.flushing = false;
                    return Ok(());
                }
                if let Some(frame) = rotation.outbound.pop_front() {
                    Step::Send(frame)
                } else if let Some(prepared) = rotation.pending_commit.take() {
                    Step::Commit(prepared)
                } else if rotation.hold_barrier {
                    rotation.hold_barrier = false;
                    rotation.barrier = Some(writer);
                    rotation.flushing = false;
                    return Ok(());
                } else {
                    rotation.flushing = false;
                    Step::Done
                }
            };
            match step {
                Step::Send(frame) => {
                    Rotation::send(&entry, id, &frame, &mut writer).await?;
                }
                Step::Commit(prepared) => {
                    // Encrypt [COMMIT] under the old cipher and install the
                    // new cipher BEFORE putting [COMMIT] on the wire, while
                    // still holding `writer` (the channel sink lock). That
                    // guarantees:
                    // 1. No outbound data encrypted under the new cipher can
                    //    overtake [COMMIT].
                    // 2. If the peer replies under the new cipher immediately
                    //    upon receiving [COMMIT], our receive path already has
                    //    the new cipher installed.
                    // 3. If `publish_in_channel_rotation` rejects the peer,
                    //    [COMMIT] is never transmitted.
                    let commit_records = {
                        let mut security = entry.security.lock().await;
                        let records = security.send(&[COMMIT], now_secs()).map_err(secure_error)?;
                        if !entry
                            .live
                            .secure
                            .publish_in_channel_rotation(prepared.context)
                        {
                            return Err(closed());
                        }
                        *security = prepared.candidate;
                        records
                    };
                    {
                        let mut rotation = entry.rotation.lock().await;
                        *rotation = Rotation {
                            enabled: true,
                            flushing: true,
                            ..Rotation::default()
                        };
                    }
                    for record in commit_records {
                        tokio::select! {
                            _ = entry.cancel.cancelled() => return Err(closed()),
                            res = entry.transport.submit(Message::Binary(
                                encode_data(id, &record).map_err(|_| closed())?,
                            )) => res?,
                        }
                    }
                }
                Step::Done => return Ok(()),
            }
        }
    }
    .await;
    if result.is_err() {
        let mut rotation = entry.rotation.lock().await;
        rotation.failed = true;
        rotation.flushing = false;
        rotation.barrier = None;
        rotation.hold_barrier = false;
        rotation.pending_commit = None;
        rotation.outbound.clear();
        drop(rotation);
        entry.cancel.cancel();
        entry.transport.try_close(id);
    }
}

pub(super) fn logical_id(id: u64, transcript: &[u8]) -> String {
    format!("{id}:{}", hex::encode(transcript))
}
