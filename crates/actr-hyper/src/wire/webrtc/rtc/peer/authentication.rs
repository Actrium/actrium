use std::sync::Arc;

use actr_protocol::ActrId;
use actr_relay_security::{ActrChannelSession, RTC_AUTH_FRAME_PREFIX, signing_key_id};
use bytes::BytesMut;

use super::{adapter::LaneDataChannel, effects::SessionOps};
use crate::transport::{NetworkError, NetworkResult, SecureCell, SecureChannelState};
use crate::wire::relay::{RelayClient, now_secs, secure_error, verified_peer_context};

#[derive(Clone)]
pub(crate) enum ActrChannelCredentials {
    Enrollment(Arc<RelayClient>),
    #[cfg(any(test, feature = "test-utils"))]
    Fixture(Arc<actr_relay_security::ActrChannelIdentity>),
}

impl ActrChannelCredentials {
    #[cfg(any(test, feature = "test-utils"))]
    pub(crate) fn fixture(id: &ActrId) -> Self {
        use actr_relay_security::{
            ActrChannelCertificate, ActrChannelClaims, ActrChannelIdentity, ActrIdentityKey,
            IdentityKey, IssuerKey,
        };
        let issuer = ed25519_dalek::SigningKey::from_bytes(&[42; 32]);
        let now = crate::wire::relay::now_secs();
        let expires_at = now + 3600;
        let noise = IdentityKey::generate().expect("fixture Noise key");
        let actr = ActrIdentityKey::generate().expect("fixture Actr key");
        let claims = ActrChannelClaims {
            realm: id.realm.clone(),
            actr_id: id.to_string_repr(),
            actr_type: "test/Peer@1.0.0".into(),
            member: "fixture".into(),
            client_key: "fixture".into(),
            role: "editor".into(),
            actr_public_key: actr.public,
            noise_public_key: noise.public,
            actr_credential_digest: [1; 32],
            policy_digest: [2; 32],
            actr_state_digest: [3; 32],
            issuer: id.realm.clone(),
            provider: "fixture".into(),
            audience: actr_relay_security::ACTR_CHANNEL_AUDIENCE.into(),
            expires_at,
            runtime_instance_id: uuid::Uuid::new_v4().to_string(),
        };
        let certificate =
            ActrChannelCertificate::issue(&claims, 1, &issuer).expect("fixture Actr certificate");
        let issuer = IssuerKey {
            key_id: 1,
            public_key: issuer.verifying_key().to_bytes(),
            expires_at,
        };
        let identity = ActrChannelIdentity::certify(
            noise,
            actr,
            certificate,
            issuer,
            &id.realm,
            &claims.actr_id,
            now,
        )
        .expect("fixture channel identity");
        Self::Fixture(Arc::new(identity))
    }

    async fn identity(&self) -> NetworkResult<Arc<actr_relay_security::ActrChannelIdentity>> {
        match self {
            Self::Enrollment(provider) => provider.actr_channel_identity().await,
            #[cfg(any(test, feature = "test-utils"))]
            Self::Fixture(identity) => Ok(identity.clone()),
        }
    }

    async fn issuer(&self, id: u32) -> NetworkResult<actr_relay_security::IssuerKey> {
        match self {
            Self::Enrollment(provider) => provider.issuer(id).await,
            #[cfg(any(test, feature = "test-utils"))]
            Self::Fixture(identity) if identity.issuer().key_id == id => {
                Ok(identity.issuer().clone())
            }
            #[cfg(any(test, feature = "test-utils"))]
            Self::Fixture(_) => Err(NetworkError::ConnectionError(
                "unrecognized fixture Issuer".into(),
            )),
        }
    }
}

/// Control payload carried inside [`RTC_AUTH_FRAME_PREFIX`] when the responder
/// reaches its proactive rotation window before receiving the initiator's
/// opening handshake record. Disjoint from `ACTRE2E1` Noise records.
pub(super) const RTC_REAUTH_REQUEST_RECORD: &[u8] = b"REAUTHV1";

pub(super) struct RtcAuthentication {
    provider: ActrChannelCredentials,
    ops: Arc<dyn SessionOps>,
    peer: ActrId,
    generation: u64,
    next_generation: std::sync::atomic::AtomicU64,
    inbound_generation: Option<Arc<super::session::InboundGenerationGate>>,
    exchange: Option<(ActrId, ActrChannelSession)>,
}

impl RtcAuthentication {
    pub(super) fn new(
        provider: ActrChannelCredentials,
        ops: Arc<dyn SessionOps>,
        peer: ActrId,
        generation: u64,
    ) -> Self {
        Self {
            provider,
            ops,
            peer,
            generation,
            next_generation: std::sync::atomic::AtomicU64::new(generation.saturating_sub(1)),
            inbound_generation: None,
            exchange: None,
        }
    }

    pub(super) fn with_generation_gate(
        mut self,
        gate: Arc<super::session::InboundGenerationGate>,
    ) -> Self {
        self.inbound_generation = Some(gate);
        self
    }

    pub(super) fn is_in_progress(&self) -> bool {
        self.exchange.is_some()
    }

    pub(super) fn abort_reauth(&mut self) {
        self.exchange = None;
    }

    fn alloc_channel_generation(&self) -> u64 {
        if let Some(gate) = &self.inbound_generation {
            gate.alloc_channel_generation(self.generation)
        } else {
            self.next_generation
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
                .saturating_add(1)
                .max(self.generation)
        }
    }

    async fn build_exchange(&self) -> NetworkResult<(ActrId, ActrChannelSession)> {
        let (local_fingerprint, peer_fingerprint) = self
            .ops
            .dtls_fingerprints()
            .await
            .map_err(|error| NetworkError::ConnectionError(error.to_string()))?;
        let identity = self.provider.identity().await?;
        let local = ActrId::from_string_repr(&identity.claims().actr_id)
            .map_err(|error| NetworkError::ConnectionError(error.to_string()))?;
        if local.realm != self.peer.realm {
            return Err(NetworkError::ConnectionError(
                "WebRTC Actr realm mismatch".into(),
            ));
        }
        let exchange = ActrChannelSession::new_rtc(
            &identity,
            &self.peer.to_string_repr(),
            &local_fingerprint,
            &peer_fingerprint,
            now_secs(),
        )
        .map_err(secure_error)?;
        Ok((local, exchange))
    }

    pub(super) async fn start(
        &mut self,
        channel: &Arc<dyn LaneDataChannel>,
        secure: &SecureCell,
    ) -> NetworkResult<()> {
        if secure.is_io_sendable() {
            return Ok(());
        }
        if !secure.set_state_validated(SecureChannelState::New, SecureChannelState::Handshaking) {
            return Err(NetworkError::SecureChannelNotReady(
                "WebRTC Actr exchange already started".into(),
            ));
        }
        let (local, mut exchange) = self.build_exchange().await?;
        if let Some(first) = exchange.start().map_err(secure_error)? {
            Self::send(channel, &first).await?;
        }
        self.exchange = Some((local, exchange));
        Ok(())
    }

    /// Begin a make-before-break in-channel certificate rotation on an already
    /// verified `RpcReliable` lane without revoking sendability while the
    /// existing certificate remains valid.
    pub(super) async fn start_reauth(
        &mut self,
        channel: &Arc<dyn LaneDataChannel>,
        secure: &SecureCell,
        send_responder_nudge: bool,
    ) -> NetworkResult<()> {
        if self.exchange.is_some() {
            return Ok(());
        }
        if !secure.is_io_sendable() {
            return Err(NetworkError::SecureChannelNotReady(
                "WebRTC Actr channel is not verified for in-channel rotation".into(),
            ));
        }
        let (local, mut exchange) = self.build_exchange().await?;
        if let Some(first) = exchange.start().map_err(secure_error)? {
            Self::send(channel, &first).await?;
        } else if send_responder_nudge {
            Self::send(channel, RTC_REAUTH_REQUEST_RECORD).await?;
        }
        self.exchange = Some((local, exchange));
        Ok(())
    }

    /// Handle an incoming [`RTC_REAUTH_REQUEST_RECORD`] nudge from the
    /// responder. Returns `Ok(true)` if a new initiator exchange was started.
    pub(super) async fn handle_reauth_request(
        &mut self,
        channel: &Arc<dyn LaneDataChannel>,
        secure: &SecureCell,
    ) -> NetworkResult<bool> {
        let Some(current) = secure.verified_peer() else {
            return Err(NetworkError::ConnectionError(
                "unexpected WebRTC re-authentication nudge before initial verification".into(),
            ));
        };
        if self.exchange.is_some() {
            return Ok(false);
        }
        if current.local_actr_id.to_string_repr().as_str() < self.peer.to_string_repr().as_str() {
            self.start_reauth(channel, secure, false).await?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Process one handshake / proof record. Returns `Ok(true)` when a newly
    /// verified channel context was published.
    pub(super) async fn receive(
        &mut self,
        record: &[u8],
        channel: &Arc<dyn LaneDataChannel>,
        secure: &SecureCell,
    ) -> NetworkResult<bool> {
        if self.exchange.is_none() {
            let Some(current) = secure.verified_peer() else {
                return Err(NetworkError::ConnectionError(
                    "unexpected WebRTC Actr authentication record".into(),
                ));
            };
            actr_relay_security::validate_initial_handshake_record(record).map_err(secure_error)?;
            if current.local_actr_id.to_string_repr().as_str()
                <= self.peer.to_string_repr().as_str()
            {
                return Err(NetworkError::ConnectionError(
                    "unexpected unsolicited initial handshake record on WebRTC initiator".into(),
                ));
            }
            self.start_reauth(channel, secure, false).await?;
        }
        let result = async {
            let (local, exchange) = self.exchange.as_mut().ok_or_else(|| {
                NetworkError::ConnectionError("unexpected WebRTC Actr authentication record".into())
            })?;
            let issuer = match signing_key_id(record).map_err(secure_error)? {
                Some(id) => Some(self.provider.issuer(id).await?),
                None => None,
            };
            let received = exchange
                .receive(record, issuer.as_ref(), now_secs())
                .map_err(secure_error)?;
            for reply in received.outbound {
                Self::send(channel, &reply).await?;
            }
            if received.became_ready {
                let verified = exchange.verified().cloned().ok_or_else(|| {
                    NetworkError::ConnectionError("missing verified WebRTC Actr context".into())
                })?;
                let local = local.clone();
                let binding = verified.channel_id.clone();
                let channel_generation = self.alloc_channel_generation();
                let mut context = verified_peer_context(
                    local,
                    self.peer.clone(),
                    &binding,
                    channel_generation,
                    verified,
                )?;
                // Each completed exchange has fresh Noise transcript material.
                context.channel_id = format!(
                    "rtc:{}",
                    uuid::Uuid::from_bytes(
                        context.transcript_digest[..16]
                            .try_into()
                            .expect("SHA-256 transcript")
                    )
                );
                let published = if secure.state() == SecureChannelState::Verified {
                    secure.publish_in_channel_rotation(context)
                } else {
                    secure.publish_verified(SecureChannelState::Handshaking, context)
                };
                if !published {
                    return Err(NetworkError::SecureChannelNotReady(
                        "WebRTC Actr generation was retired or changed session invariants".into(),
                    ));
                }
                self.exchange = None;
                return Ok(true);
            }
            Ok(false)
        }
        .await;
        if result.is_err() {
            self.exchange = None;
        }
        result
    }

    async fn send(channel: &Arc<dyn LaneDataChannel>, record: &[u8]) -> NetworkResult<()> {
        let mut frame = BytesMut::with_capacity(RTC_AUTH_FRAME_PREFIX.len() + record.len());
        frame.extend_from_slice(RTC_AUTH_FRAME_PREFIX);
        frame.extend_from_slice(record);
        channel
            .send(frame)
            .await
            .map(|_| ())
            .map_err(|error| NetworkError::SendError(error.to_string()))
    }
}
