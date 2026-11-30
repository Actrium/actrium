//! Context operations supported across the OCI IPC boundary.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use actr_protocol::oci::{self as wire, Body, HostOperation, HostRequest};
use actr_protocol::{ActorResult, ActrError, ActrId, ActrType, DataChunk, PayloadType, RpcRequest};
use async_trait::async_trait;
use bytes::Bytes;
use futures_util::future::BoxFuture;
use prost::Message;
use tokio::sync::oneshot;

use crate::{Context, Dest, MaybeSendBoxFuture, MaybeSendSync, MediaSample};

use super::{Port, Reply, disconnected};

#[derive(Clone)]
pub(super) struct GuestContext {
    pub(super) port: Arc<Port>,
    pub(super) active: Arc<AtomicBool>,
    pub(super) token: Vec<u8>,
    pub(super) invocation: u64,
    pub(super) self_id: ActrId,
    pub(super) caller: Option<ActrId>,
    pub(super) request_id: String,
    pub(super) expects_response: bool,
}

struct PendingReply<'a> {
    port: &'a Port,
    sequence: u64,
    keep_until_result: bool,
}

impl Drop for PendingReply<'_> {
    fn drop(&mut self) {
        // A sent unregister still changes the callback state if its caller
        // drops the future. The IPC reader applies the acknowledged change.
        if !self.keep_until_result {
            self.port.pending.lock().unwrap().remove(&self.sequence);
        }
    }
}

impl GuestContext {
    async fn request(&self, operation: HostOperation, request: HostRequest) -> ActorResult<Bytes> {
        self.request_inner(operation, request, false, || {}).await
    }

    async fn request_inner(
        &self,
        operation: HostOperation,
        mut request: HostRequest,
        settling: bool,
        on_sent: impl FnOnce() + Send,
    ) -> ActorResult<Bytes> {
        if !settling && !self.active.load(Ordering::Acquire) {
            return Err(invocation_ended());
        }
        // Invocation cleanup runs serially and must remain possible while all
        // ordinary request slots are occupied. The host processes stream
        // unregistrations independently of its concurrent operation limit.
        let _slot = if settling {
            None
        } else {
            Some(self.port.slots.try_acquire().map_err(|_| {
                ActrError::Unavailable("OCI Guest host-request limit reached".into())
            })?)
        };
        // Canceled requests can leave frames in the write queue after their
        // slots are released. Wait for queue capacity before assigning a
        // sequence so cleanup remains ordered with all other requests.
        let reserved = if settling {
            Some(self.port.send.reserve().await.map_err(|_| disconnected())?)
        } else {
            None
        };
        request.token.clone_from(&self.token);
        request.operation = operation as i32;
        let (sequence, receipt, receive, keep_until_result) = {
            // Assign IDs in the same order in which frames enter the wire queue.
            let mut next = self.port.sequence.lock().unwrap();
            if !settling && !self.active.load(Ordering::Acquire) {
                return Err(invocation_ended());
            }
            let sequence = *next;
            *next = next.checked_add(1).ok_or_else(disconnected)?;
            let (sender, receive) = oneshot::channel();
            let is_unregister = operation == HostOperation::UnregisterStream;
            let unregister =
                is_unregister.then(|| (request.stream_id.clone(), request.subscription));
            self.port
                .pending
                .lock()
                .unwrap()
                .insert(sequence, Reply { sender, unregister });
            let receipt = self
                .port
                .enqueue(sequence, Body::HostRequest(request), reserved);
            if receipt.is_ok() {
                on_sent();
            }
            let keep_until_result = is_unregister && receipt.is_ok();
            (sequence, receipt, receive, keep_until_result)
        };
        let _pending = PendingReply {
            port: &self.port,
            sequence,
            keep_until_result,
        };
        receipt?
            .await
            .map_err(|_| disconnected())?
            .map_err(super::io_error)?;
        receive.await.map_err(|_| disconnected())?.map(Bytes::from)
    }

    async fn unregister_id(
        &self,
        stream_id: &str,
        subscription: u64,
        settling: bool,
    ) -> ActorResult<()> {
        self.request_inner(
            HostOperation::UnregisterStream,
            HostRequest {
                stream_id: stream_id.into(),
                subscription,
                ..Default::default()
            },
            settling,
            || {},
        )
        .await
        .map(drop)
    }

    pub(super) async fn settle(&self) -> ActorResult<()> {
        let abandoned = {
            // Stop cloned contexts from enqueuing requests or committing a registration
            // after we snapshot the registrations to remove using this invocation token.
            let _ordering = self.port.sequence.lock().unwrap();
            self.active.store(false, Ordering::Release);
            self.port.streams.abandon_pending(self.invocation)
        };
        for (stream_id, subscription) in abandoned {
            self.unregister_id(&stream_id, subscription, true).await?;
        }
        Ok(())
    }
}

fn invocation_ended() -> ActrError {
    ActrError::PermissionDenied("OCI invocation has ended".into())
}

#[async_trait]
impl Context for GuestContext {
    fn self_id(&self) -> &ActrId {
        &self.self_id
    }

    fn caller_id(&self) -> Option<&ActrId> {
        self.caller.as_ref()
    }

    fn request_id(&self) -> &str {
        &self.request_id
    }

    fn expects_response(&self) -> bool {
        self.expects_response
    }

    async fn call_dependency(
        &self,
        alias: &str,
        route: &str,
        payload: Bytes,
    ) -> ActorResult<Bytes> {
        self.request(
            HostOperation::Call,
            HostRequest {
                alias: alias.into(),
                route: route.into(),
                payload: payload.to_vec(),
                ..Default::default()
            },
        )
        .await
    }

    async fn https_request(&self, alias: &str, body: Bytes) -> ActorResult<Bytes> {
        self.request(
            HostOperation::Https,
            HostRequest {
                alias: alias.into(),
                payload: body.to_vec(),
                ..Default::default()
            },
        )
        .await
    }

    async fn call<R: RpcRequest>(
        &self,
        target: &Dest,
        request: R,
        timeout_ms: i64,
    ) -> ActorResult<R::Response> {
        let bytes = self
            .call_raw_with_payload_type(
                peer(target)?,
                R::route_key(),
                R::payload_type(),
                request.encode_to_vec().into(),
                timeout_ms,
            )
            .await?;
        R::Response::decode(bytes).map_err(decode_error)
    }

    async fn tell<R: RpcRequest>(&self, target: &Dest, message: R) -> ActorResult<()> {
        if R::payload_type() != PayloadType::RpcReliable {
            return Err(unsupported());
        }
        self.request(
            HostOperation::Tell,
            HostRequest {
                target: Some(peer(target)?.clone()),
                route: R::route_key().into(),
                payload: message.encode_to_vec(),
                ..Default::default()
            },
        )
        .await
        .map(drop)
    }

    async fn call_raw(
        &self,
        target: &ActrId,
        route_key: &str,
        payload: Bytes,
        timeout_ms: i64,
    ) -> ActorResult<Bytes> {
        self.request(
            HostOperation::Call,
            HostRequest {
                target: Some(target.clone()),
                route: route_key.into(),
                payload: payload.to_vec(),
                timeout_ms,
                ..Default::default()
            },
        )
        .await
    }

    async fn discover_route_candidate(&self, actor_type: &ActrType) -> ActorResult<ActrId> {
        let bytes = self
            .request(
                HostOperation::Discover,
                HostRequest {
                    actor_type: Some(actor_type.clone()),
                    ..Default::default()
                },
            )
            .await?;
        ActrId::decode(bytes).map_err(decode_error)
    }

    async fn resolve_dependency(&self, alias: &str) -> ActorResult<ActrType> {
        let bytes = self
            .request(
                HostOperation::Resolve,
                HostRequest {
                    alias: alias.into(),
                    ..Default::default()
                },
            )
            .await?;
        ActrType::decode(bytes).map_err(decode_error)
    }

    async fn register_stream<F>(&self, stream_id: String, callback: F) -> ActorResult<()>
    where
        F: Fn(DataChunk, ActrId) -> MaybeSendBoxFuture<'static, ActorResult<()>>
            + MaybeSendSync
            + 'static,
    {
        if let Some(subscription) = self.port.streams.abandoned_id(&stream_id, self.invocation) {
            self.unregister_id(&stream_id, subscription, false).await?;
        }
        let pending = {
            let _ordering = self.port.sequence.lock().unwrap();
            if !self.active.load(Ordering::Acquire) {
                return Err(invocation_ended());
            }
            self.port
                .streams
                .reserve(&stream_id, self.invocation, Arc::new(callback))?
        };
        let result = self
            .request_inner(
                HostOperation::RegisterStream,
                HostRequest {
                    stream_id: stream_id.clone(),
                    subscription: pending.id(),
                    ..Default::default()
                },
                false,
                || pending.mark_sent(),
            )
            .await;
        let _ordering = self.port.sequence.lock().unwrap();
        if result.is_ok() && !self.active.load(Ordering::Acquire) {
            return Err(invocation_ended());
        }
        pending.finish(result.is_ok());
        result.map(drop)
    }

    async fn unregister_stream(&self, stream_id: &str) -> ActorResult<()> {
        let Some(subscription) = self
            .port
            .streams
            .unregister_id(stream_id, self.invocation)?
        else {
            return Ok(());
        };
        self.unregister_id(stream_id, subscription, false).await
    }

    async fn send_data_chunk(
        &self,
        target: &Dest,
        chunk: DataChunk,
        payload_type: PayloadType,
    ) -> ActorResult<()> {
        if !matches!(
            payload_type,
            PayloadType::StreamReliable | PayloadType::StreamLatencyFirst
        ) || !wire::valid_stream_id(&chunk.stream_id)
            || chunk.encoded_len() > wire::MAX_STREAM_CHUNK_BYTES
        {
            return Err(ActrError::InvalidArgument(
                "invalid OCI DataStream chunk".into(),
            ));
        }
        self.request(
            HostOperation::SendStream,
            HostRequest {
                target: Some(peer(target)?.clone()),
                payload: chunk.encode_to_vec(),
                payload_type: payload_type as i32,
                ..Default::default()
            },
        )
        .await
        .map(drop)
    }

    async fn register_media_track<F>(&self, _: String, _: F) -> ActorResult<()>
    where
        F: Fn(MediaSample, ActrId) -> BoxFuture<'static, ActorResult<()>> + Send + Sync + 'static,
    {
        Err(unsupported())
    }

    async fn unregister_media_track(&self, _: &str) -> ActorResult<()> {
        Err(unsupported())
    }

    async fn send_media_sample(&self, _: &Dest, _: &str, _: MediaSample) -> ActorResult<()> {
        Err(unsupported())
    }

    async fn add_media_track(&self, _: &Dest, _: &str, _: &str, _: &str) -> ActorResult<()> {
        Err(unsupported())
    }

    async fn remove_media_track(&self, _: &Dest, _: &str) -> ActorResult<()> {
        Err(unsupported())
    }
}

fn peer(target: &Dest) -> ActorResult<&ActrId> {
    match target {
        Dest::Peer(peer) => Ok(peer),
        _ => Err(ActrError::PermissionDenied(
            "OCI requests require an authorized remote actor".into(),
        )),
    }
}

fn decode_error(error: prost::DecodeError) -> ActrError {
    ActrError::DecodeFailure(error.to_string())
}

fn unsupported() -> ActrError {
    ActrError::NotImplemented("operation is outside the OCI Guest API".into())
}
