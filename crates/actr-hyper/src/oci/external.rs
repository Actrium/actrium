//! Narrow OCI transport for an independently supervised Guest.
//!
//! The trusted host authenticates the socket peer, grants and caller. There
//! is no HostRequest service on this transport. A failed or cancelled exchange
//! consumes the socket, so a late reply cannot serve a different invocation.
use super::session::{SessionGate, denied};
use actr_protocol::{
    ActrError, ActrId, ActrResult, Direction, RpcEnvelope,
    oci::{self, Body, Frame, Invocation, InvocationKind},
    verifier::{now_ms, rpc::Claims},
};
use std::{sync::Arc, time::Duration};
use tokio::{net::UnixStream, time::timeout};
use uuid::Uuid;

pub struct ExternalGuest {
    service: ActrId,
    gate: Arc<SessionGate>,
    connection: Option<UnixStream>,
    token: Vec<u8>,
    sequence: u64,
}

fn invalid() -> ActrError {
    ActrError::DecodeFailure("invalid external OCI exchange".into())
}

impl ExternalGuest {
    /// Use the registered identity and the capabilities of the verified manifest.
    pub async fn start(
        stream: UnixStream,
        id: ActrId,
        capabilities: Vec<String>,
        gate: Arc<SessionGate>,
    ) -> ActrResult<Self> {
        let mut guest = Self {
            gate,
            service: id.clone(),
            connection: Some(stream),
            token: Uuid::new_v4().as_bytes().to_vec(),
            sequence: 0,
        };
        let hello = oci::Hello {
            major: oci::MAJOR,
            minor: oci::MINOR,
            actr: Some(id.clone()),
            capabilities: capabilities.clone(),
        };
        let response = guest.exchange(Body::Hello(hello)).await?;
        if !matches!(response,Body::HelloAck(ack) if ack.major==oci::MAJOR && ack.minor==oci::MINOR && ack.capabilities==capabilities)
        {
            return Err(invalid());
        }
        for kind in [InvocationKind::Start, InvocationKind::Ready] {
            if !guest.invoke(kind, None, id.clone(), None).await?.is_empty() {
                return Err(invalid());
            }
        }
        Ok(guest)
    }
    /// Forward a peer call only after Hyper has authenticated the caller
    /// and applied the Service ACL. Derive the caller from the request context.
    pub async fn dispatch_authenticated(
        &mut self,
        envelope: RpcEnvelope,
        ctx: &impl actr_framework::Context,
    ) -> ActrResult<Vec<u8>> {
        self.dispatch_with_verifier(envelope, ctx, crate::verifier::measured_inbound)
            .await
    }

    // The verifier is private to this module. The public path always uses the
    // authenticated dispatch context; unit tests can inject controlled facts.
    async fn dispatch_with_verifier<F>(
        &mut self,
        envelope: RpcEnvelope,
        ctx: &impl actr_framework::Context,
        verify: F,
    ) -> ActrResult<Vec<u8>>
    where
        F: Fn(&ActrId, &ActrId, &RpcEnvelope) -> ActrResult<(Claims, [u8; 32])>,
    {
        let caller = ctx.caller_id().ok_or_else(denied)?;
        if ctx.self_id() != &self.service
            || ctx.request_id() != envelope.request_id
            || caller.realm != self.service.realm
            || caller == &self.service
            || ActrId::from_string_repr(&caller.to_string_repr())
                .as_ref()
                .ok()
                != Some(caller)
        {
            return Err(denied());
        }
        let service = self.service.clone();
        let (claims, binding) = verify(caller, &service, &envelope)?;
        let gate = Arc::clone(&self.gate);
        let mut permit = gate.begin(&envelope, &claims)?;
        let time_limit = if envelope.direction == Some(Direction::Tell as i32) {
            Duration::from_secs(30)
        } else {
            Duration::from_millis(u64::try_from(envelope.timeout_ms).map_err(|_| denied())?)
        };
        let fallback = actr_framework::ReplyDeadline::now()
            .checked_add(time_limit)
            .ok_or_else(denied)?;
        let business_deadline = ctx
            .reply_deadline()
            .map_or(fallback, |deadline| std::cmp::min(deadline, fallback));
        let request = envelope.clone();
        let request_id = request.request_id.clone();
        let result = {
            let exchange = self.invoke(
                InvocationKind::Dispatch,
                Some(envelope),
                caller.clone(),
                Some((binding, claims.not_after_ms)),
            );
            tokio::pin!(exchange);
            loop {
                // Check the authenticated channel again, not just its identity
                // at dispatch entry. Polling also covers a transport closing
                // while the Guest is still computing a response.
                let deadline =
                    match verify(caller, &service, &request).and_then(|(fresh, scope)| {
                        if scope == binding {
                            gate.check(&mut permit, &fresh)
                        } else {
                            Err(denied())
                        }
                    }) {
                        Ok(deadline) => deadline,
                        Err(_) => break None,
                    };
                let wait = Duration::from_millis(deadline.saturating_sub(now_ms()).min(100)).min(
                    business_deadline
                        .saturating_duration_since(actr_framework::ReplyDeadline::now()),
                );
                if wait.is_zero() {
                    break None;
                }
                tokio::select! {
                    biased;
                    changed = permit.changed.changed() => {
                        if changed.is_err() {
                            break None;
                        }
                    }
                    _ = crate::timer::sleep(crate::timer::ids::PEER_RPC_AUTHORIZATION_RECHECK, wait) => {}
                    reply = &mut exchange => {
                        if verify(caller, &service, &request)
                            .and_then(|(fresh, scope)| if scope == binding { gate.check(&mut permit, &fresh) } else { Err(denied()) })
                            .is_err()
                            || business_deadline <= actr_framework::ReplyDeadline::now()
                        {
                            break None;
                        }
                        break Some(reply);
                    }
                }
            }
        };
        match result {
            Some(reply) => reply,
            None => {
                // A dropped exchange may already have reached the Guest.
                // Close the transport and never let a late reply be reused.
                self.connection = None;
                Err(ActrError::DeliveryUncertain {
                    operation_id: request_id,
                    cause: "external OCI authorization was withdrawn during delivery".into(),
                })
            }
        }
    }
    async fn invoke(
        &mut self,
        kind: InvocationKind,
        envelope: Option<RpcEnvelope>,
        caller: ActrId,
        measured: Option<([u8; 32], u64)>,
    ) -> ActrResult<Vec<u8>> {
        let request_id = envelope
            .as_ref()
            .map_or_else(|| self.sequence.to_string(), |e| e.request_id.clone());
        let expects_response = envelope
            .as_ref()
            .is_none_or(|e| e.direction != Some(Direction::Tell as i32));
        let frame = Body::Invoke(Invocation {
            kind: kind as i32,
            caller: Some(caller),
            envelope,
            token: Uuid::new_v4().as_bytes().to_vec(),
            request_id: request_id.clone(),
            expects_response,
            observation: None,
            measured_channel: measured.map(|(id, _)| id.to_vec()).unwrap_or_default(),
            measured_until_ms: measured.map_or(0, |(_, until)| until),
        });
        match self.exchange(frame).await {
            Ok(Body::InvokeResult(reply)) if reply.outcome.is_some() => reply.into_actr_result(),
            _ => {
                self.connection = None;
                if kind == InvocationKind::Dispatch {
                    Err(ActrError::DeliveryUncertain {
                        operation_id: request_id,
                        cause: "external OCI Guest did not confirm delivery".into(),
                    })
                } else {
                    Err(invalid())
                }
            }
        }
    }
    async fn exchange(&mut self, body: Body) -> ActrResult<Body> {
        let mut stream = self
            .connection
            .take()
            .ok_or_else(|| ActrError::Unavailable("external OCI Guest is closed".into()))?;
        let request = Frame {
            session: self.token.clone(),
            sequence: self.sequence,
            body: Some(body),
        };
        let reply = timeout(Duration::from_secs(30), async {
            oci::write_frame(&mut stream, &request).await?;
            oci::read_frame(&mut stream).await
        })
        .await
        .map_err(|_| ActrError::TimedOut)?
        .map_err(|_| invalid())?;
        if reply.session != request.session || reply.sequence != request.sequence {
            return Err(invalid());
        }
        let result = reply.body.ok_or_else(invalid)?;
        self.sequence = self.sequence.checked_add(1).ok_or_else(invalid)?;
        self.connection = Some(stream);
        Ok(result)
    }
}

#[cfg(test)]
#[path = "external_tests.rs"]
mod tests;
