use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, MutexGuard};

use actr_protocol::{ActrType, Direction, MetadataEntry, RpcEnvelope};

use super::manifest::SERVICE_STREAM_SEND_CAPABILITY;
use super::metadata;
use crate::actrium::FrontSessionMetadata;
use crate::lifecycle::{
    IncomingCaller, IncomingDispatchRequest, IncomingGuard, IncomingGuardError,
    IncomingGuardErrorCode, IncomingMetadata, IncomingStreamChunk,
};
use crate::transport::VerifiedPeerContext;

/// Service policy for ordinary traffic from the issuer-authenticated Front type.
///
/// Callers are authorized by the verified Actr channel they arrived on, never by
/// the peer type Signaling claims: `PeerTypes` is filled from `source_type`
/// before any local authentication, so it cannot decide admission. Ordinary
/// traffic carries no session secret, so responses are authenticated by pinning
/// them to the channel generation that carried the admitted request instead of
/// by an HMAC proof.
pub(crate) struct OrdinaryServiceGuard {
    front_type: ActrType,
    routes: BTreeSet<String>,
    streams_allowed: bool,
    /// Channel generation of each admitted inbound request, keyed by request id.
    ///
    /// A synchronous mutex lets the response path consult and `finish` reclaim
    /// entries without awaiting, including when the reply future is dropped.
    admitted: Mutex<HashMap<String, String>>,
}

impl OrdinaryServiceGuard {
    pub(crate) fn new(metadata: FrontSessionMetadata) -> Self {
        let streams_allowed = metadata
            .program_capabilities
            .contains(SERVICE_STREAM_SEND_CAPABILITY);
        let routes: BTreeSet<_> = metadata.routes.into_keys().collect();
        Self {
            front_type: metadata.front_actr_type,
            routes,
            streams_allowed,
            admitted: Mutex::new(HashMap::new()),
        }
    }

    fn admitted(&self) -> MutexGuard<'_, HashMap<String, String>> {
        self.admitted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Resolve the caller from its verified channel rather than from the
    /// transport-recorded type claim.
    ///
    /// A recorded caller id must agree with the channel peer; when no caller was
    /// recorded the channel is the stronger evidence and supplies the identity.
    fn verified_front<'a>(
        &self,
        caller: Option<IncomingCaller<'a>>,
        peer_context: Option<&'a VerifiedPeerContext>,
    ) -> Result<&'a VerifiedPeerContext, IncomingGuardError> {
        let context = peer_context
            .ok_or_else(|| denied("ordinary Service traffic requires a verified Actr channel"))?;
        if caller.is_some_and(|(actr_id, _)| actr_id != &context.peer_actr_id) {
            return Err(denied(
                "caller identity does not match the verified channel context",
            ));
        }
        if context.peer_actr_type != self.front_type {
            return Err(denied(
                "Service policy does not grant this caller the requested route",
            ));
        }
        Ok(context)
    }
}

fn denied(message: impl Into<String>) -> IncomingGuardError {
    IncomingGuardError::new(IncomingGuardErrorCode::PermissionDenied, message)
}

#[async_trait::async_trait]
impl IncomingGuard for OrdinaryServiceGuard {
    async fn check(&self, request: IncomingDispatchRequest<'_>) -> Result<(), IncomingGuardError> {
        if request.envelope.direction == Some(Direction::Response as i32) {
            return Ok(());
        }
        let context = self.verified_front(request.caller, request.peer_context.as_deref())?;
        if !self.routes.contains(&request.envelope.route_key) {
            return Err(denied(
                "Service policy does not grant this caller the requested route",
            ));
        }
        // Only requests that expect a reply need response state; a tell never
        // produces one, and `finish` reclaims the entry once the reply is sent.
        if request.envelope.direction != Some(Direction::Tell as i32) {
            self.admitted().insert(
                request.envelope.request_id.clone(),
                context.channel_id.clone(),
            );
        }
        Ok(())
    }

    async fn authenticate_response(
        &self,
        response: &mut RpcEnvelope,
    ) -> Result<(), IncomingGuardError> {
        // Bind the reply to the channel generation that carried the request.
        // `DestTransport` refuses to send a channel-bound envelope on any other
        // wire, so a reply cannot be promoted onto a direct or replacement
        // connection the request was never authenticated on.
        let channel_id = self.admitted().get(&response.request_id).cloned();
        let Some(channel_id) = channel_id else {
            // Not a reply to an admitted ordinary request: nothing to bind.
            return Ok(());
        };
        response
            .metadata
            .retain(|entry| entry.key != metadata::CHANNEL_ID);
        response.metadata.push(MetadataEntry {
            key: metadata::CHANNEL_ID.to_string(),
            value: channel_id,
        });
        Ok(())
    }

    async fn finish(
        &self,
        request_id: &str,
        _metadata: IncomingMetadata<'_>,
    ) -> Result<(), IncomingGuardError> {
        self.admitted().remove(request_id);
        Ok(())
    }

    async fn check_stream(
        &self,
        request: IncomingStreamChunk<'_>,
    ) -> Result<(), IncomingGuardError> {
        if !self.streams_allowed {
            return Err(denied(
                "Service policy does not grant this caller data streams",
            ));
        }
        self.verified_front(
            Some((request.sender, None)),
            request.peer_context.as_deref(),
        )?;
        Ok(())
    }

    fn binds_streams_to_caller(&self) -> bool {
        true
    }
}

#[cfg(test)]
#[path = "ordinary_tests.rs"]
mod tests;
