//! Relay v2 renews two different leases. The relay authenticates the routing
//! credential on the existing socket. Peers then run a fresh Actr/Noise
//! exchange inside the still authenticated, ordered v1 application stream.
use super::*;
use futures_util::future::BoxFuture;

type IdentityPair = (Arc<LocalIdentity>, Arc<ActrChannelIdentity>);

// Give WebRTC first use of the shared cache. Scale down for short leases.
fn rotate_at(expires: u64) -> u64 {
    expires.saturating_sub(
        (expires.saturating_sub(now_secs()) / 3).clamp(1, RELAY_SOCKET_ROTATION_MARGIN_SECS),
    )
}

pub(super) struct Admission {
    session: u64,
    expires: u64,
    due: u64,
    pending: Option<IdentityPair>,
    enrollment: Option<BoxFuture<'static, NetworkResult<IdentityPair>>>,
}

impl Admission {
    pub(super) fn new(session: u64, expires: u64) -> Self {
        Self {
            session,
            expires,
            due: rotate_at(expires),
            pending: None,
            enrollment: None,
        }
    }

    pub(super) fn poll(&mut self, client: &Arc<RelayClient>, endpoint: &str) -> NetworkResult<()> {
        if now_secs() >= self.expires {
            return Err(closed());
        }
        if self.enrollment.is_none() && self.pending.is_none() && now_secs() >= self.due {
            let client = client.clone();
            let endpoint = endpoint.to_owned();
            let after = self.expires;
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
        if !same_local_session(old.claims(), actr.claims()) || now_secs() >= self.expires {
            return Err(closed());
        }
        if local.expires_at.min(actr.expires_at()) <= self.expires {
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
        if self.session != session || now_secs() >= self.expires {
            return Err(closed());
        }
        let (local, actr) = self.pending.take().ok_or_else(closed)?;
        *self = Self::new(session, local.expires_at.min(actr.expires_at()));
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

#[derive(Default)]
pub(super) struct Rotation {
    pub(super) enabled: bool,
    due: Option<u64>,
    remote_ready: bool,
    candidate: Option<SecureSession>,
    // The initiator's last proof has no native acknowledgement. Keep sends
    // behind that proof until the responder commits. Reads continue on the
    // old cipher, including traffic already in flight in the other direction.
    barrier: Option<Writer>,
}

impl Rotation {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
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
            entry
                .transport
                .submit(Message::Binary(
                    encode_data(id, &record).map_err(|_| closed())?,
                ))
                .await?;
        }
        Ok(())
    }

    async fn exchange(
        entry: &Channel,
        id: u64,
        record: Vec<u8>,
        writer: &mut Writer,
    ) -> NetworkResult<()> {
        let mut frame = vec![EXCHANGE];
        frame.extend(record);
        Self::send(entry, id, &frame, writer).await
    }

    async fn start(&mut self, id: u64, entry: &Channel, writer: &mut Writer) -> NetworkResult<()> {
        if self.remote_ready
            && let Some(candidate) = &mut self.candidate
            && let Some(first) = candidate.start().map_err(secure_error)?
        {
            Self::exchange(entry, id, first, writer).await?;
        }
        Ok(())
    }

    pub(super) async fn tick(&mut self, id: u64, entry: &Channel) -> NetworkResult<()> {
        if !self.enabled || self.candidate.is_some() {
            return Ok(());
        }
        let current = entry.live.secure.verified_peer().ok_or_else(closed)?;
        let expiry = current.peer_credential_expires_at_epoch_secs;
        let due = *self.due.get_or_insert_with(|| rotate_at(expiry));
        let identity = entry.transport.actr_identity.borrow().clone();
        if now_secs() < due || identity.expires_at() <= expiry {
            return Ok(());
        }

        let peer = entry.peer.to_string_repr();
        let physical = id.to_string();
        let next = if entry.actr_front {
            ActrChannelSession::new_front(&identity, &peer, &physical, now_secs())
        } else {
            ActrChannelSession::new_service(&identity, &peer, &physical, now_secs())
        }
        .map_err(secure_error)?;
        self.candidate = Some(next.into_inner());
        let mut writer = entry.conn.sink().lock_owned().await;
        Self::send(entry, id, &[READY], &mut writer).await?;
        self.start(id, entry, &mut writer).await
    }

    async fn commit(
        &mut self,
        id: u64,
        entry: &Channel,
        _writer: &mut Writer,
    ) -> NetworkResult<()> {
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
        let mut security = entry.security.lock().await;
        if !entry.live.secure.publish_in_channel_rotation(context) {
            return Err(closed());
        }
        *security = candidate;
        *self = Self {
            enabled: true,
            ..Self::default()
        };
        Ok(())
    }

    pub(super) async fn receive(
        &mut self,
        client: &RelayClient,
        id: u64,
        entry: &Channel,
        frame: &[u8],
    ) -> NetworkResult<()> {
        if !self.enabled {
            return Err(closed());
        }
        if let Some(mut writer) = self.barrier.take() {
            if frame != [COMMIT] {
                return Err(closed());
            }
            return self.commit(id, entry, &mut writer).await;
        }
        if frame == [READY] && !self.remote_ready {
            self.remote_ready = true;
            if self.candidate.is_some() {
                let mut writer = entry.conn.sink().lock_owned().await;
                self.start(id, entry, &mut writer).await?;
            }
            return Ok(());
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
        let mut writer = entry.conn.sink().lock_owned().await;
        for reply in received.outbound {
            Self::exchange(entry, id, reply, &mut writer).await?;
        }
        if received.became_ready {
            if entry.actr_front {
                self.barrier = Some(writer);
            } else {
                Self::send(entry, id, &[COMMIT], &mut writer).await?;
                self.commit(id, entry, &mut writer).await?;
            }
        }
        Ok(())
    }
}

pub(super) fn logical_id(id: u64, transcript: &[u8]) -> String {
    format!("{id}:{}", hex::encode(transcript))
}
