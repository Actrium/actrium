use std::collections::BTreeSet;

use actr_protocol::{ActrType, Direction, RpcEnvelope};

use super::manifest::SERVICE_STREAM_SEND_CAPABILITY;
use crate::actrium::FrontSessionMetadata;
use crate::lifecycle::{
    IncomingCaller, IncomingDispatchRequest, IncomingGuard, IncomingGuardError,
    IncomingGuardErrorCode, IncomingStreamChunk,
};
use crate::transport::VerifiedPeerContext;

/// Service policy for ordinary traffic from the issuer-authenticated Front type.
///
/// Callers are authorized by the verified Actr channel they arrived on, never by
/// the peer type Signaling claims: `PeerTypes` is filled from `source_type`
/// before any local authentication, so it cannot decide admission.
///
/// Ordinary traffic carries no session secret, so replies are authenticated by
/// leaving on the verified channel generation that carried their request. The
/// guard only declares that requirement through
/// [`IncomingGuard::binds_replies_to_ingress`]; the reply path applies it to the
/// request's own ingress context, which keeps the guard free of per-request
/// state and keeps concurrent requests with equal request ids independent.
pub(crate) struct OrdinaryServiceGuard {
    front_type: ActrType,
    routes: BTreeSet<String>,
    streams_allowed: bool,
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
        }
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
        self.verified_front(request.caller, request.peer_context.as_deref())?;
        if !self.routes.contains(&request.envelope.route_key) {
            return Err(denied(
                "Service policy does not grant this caller the requested route",
            ));
        }
        Ok(())
    }

    async fn authenticate_response(
        &self,
        _response: &mut RpcEnvelope,
    ) -> Result<(), IncomingGuardError> {
        // Ordinary exchanges have no session secret to sign a proof with, and
        // the peer-facing reply path does not consult response metadata.
        // Response authenticity therefore comes from
        // `binds_replies_to_ingress`: the reply leaves on the verified channel
        // generation that carried the request.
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

    fn binds_replies_to_ingress(&self) -> bool {
        true
    }
}

#[cfg(test)]
#[path = "ordinary_tests.rs"]
mod tests;
