//! Reply delivery for `ReplyMode::Explicit` methods (RFC-0323).
//!
//! When an inbound RPC is `ReplyMode::Explicit`, the pump constructs a
//! [`ReplyDeliver`] from the inbound envelope + transport handles and stashes
//! it on the [`crate::context::RuntimeContext`]. The generated EXPLICIT
//! dispatch arm reads it via [`actr_framework::Context::reply_deliver`] and
//! builds a `Reply<T>` handle from it.
//!
//! When the handler calls `reply.send(result)` (or drops the handle), the
//! [`Deliver::deliver`] method fires. It spawns a task that sends the RESPONSE
//! envelope and completes the dedup entry — the same reply half the inline
//! RETURN path runs synchronously, just deferred to whenever the handler
//! produces its reply. The durable mailbox ACK is NOT done here: per RFC-0323
//! §4 the pump ACKs at dispatch-completion (handler return), before the reply.

use std::sync::Arc;
use std::sync::Weak;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use actr_framework::{Deliver, ReplyOutcome};
use actr_protocol::{ActrError, ActrId};
use bytes::Bytes;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::lifecycle::dedup::{DedupKey, DedupState};
use crate::lifecycle::incoming_guard::IncomingGuard;
use crate::lifecycle::outstanding_replies::{OutstandingReplies, ReplyAttemptId};
use crate::request_scope::RequestScope;
use crate::transport::{HostTransport, VerifiedPeerContext};

const DELIVER_PENDING: u8 = 0;
const DELIVERED: u8 = 1;

type RetireCallback = Box<dyn FnOnce() + Send>;

/// Path-specific reply routing state, captured by the receive loop and passed
/// to [`Inner::admit_incoming`](crate::lifecycle::Inner::admit_incoming) so the
/// `ReplyDeliver` can reach the right transport + ACK the right message.
pub(crate) enum ReplySink {
    /// Mailbox (State Path): reply via transport gates + ACK the durable message.
    Mailbox {
        caller: Result<ActrId, String>,
        msg_id: uuid::Uuid,
        span: tracing::Span,
        authorization: Option<Arc<crate::lifecycle::node::MeasuredReplyAuthorization>>,
    },
    /// In-proc (Shell → Guest): reply via `HostTransport`, no ACK.
    Inproc {
        response_tx: Arc<HostTransport>,
        span: tracing::Span,
    },
}

/// Cloned reply state shared between the RETURN and EXPLICIT paths. Built in
/// `admit_incoming` from `Inner` + the inbound envelope.
#[derive(Clone)]
struct ReplyShared {
    ws_gate: Option<Arc<crate::wire::websocket::WebSocketGate>>,
    rtc_route: crate::lifecycle::node::RtcResponseRoute,
    dedup_state: Arc<Mutex<DedupState>>,
    outstanding_replies: Weak<OutstandingReplies>,
    attempt_id: ReplyAttemptId,
    dedup_key: DedupKey,
    traceparent: Option<String>,
    tracestate: Option<String>,
    incoming_guard: Option<Arc<dyn IncomingGuard>>,
    metadata: Vec<actr_protocol::MetadataEntry>,
    reply_channel: Option<Arc<VerifiedPeerContext>>,
    authorization: Option<Arc<crate::lifecycle::node::MeasuredReplyAuthorization>>,
    emit_response: bool,
    scope: Option<Arc<RequestScope>>,
    /// Runtime captured at admission so a movable Reply can be completed
    /// from a non-Tokio callback thread without losing its outcome.
    runtime_handle: Option<tokio::runtime::Handle>,
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// The `Deliver` impl for EXPLICIT dispatch. Cloned into a spawned task on
/// `deliver` so the sync `Deliver` call (fired inside the `Completer` mutex)
/// never blocks.
#[derive(Clone)]
pub(crate) struct ReplyDeliver {
    shared: ReplyShared,
    sink: ReplySinkClone,
    /// First-write-wins gate for `deliver` (RFC-0323 §5). The pending state is
    /// atomically claimed by either a normal delivery or the TTL timeout; the
    /// losing caller degrades to a logged no-op. This coordinates the three
    /// normal callers — the pump's EXPLICIT-Err path, a spawned `Reply::send`,
    /// and the `Reply::Drop` fallback — with the TTL sweep.
    state: Arc<AtomicU8>,
    delivered: Arc<AtomicBool>,
    retire: Arc<std::sync::Mutex<Option<RetireCallback>>>,
    /// Cancelled after delivery completes or when all `ReplyDeliver` handles
    /// drop without delivering. Wrapping in `Arc<CancelOnDrop>` avoids
    /// prematurely stopping renewal while a clone (e.g. `deliver_async` or
    /// `Reply<T>`) is still alive.
    permit_watch_cancel: Arc<CancelOnDrop>,
}

// `ReplySink` is not `Clone` (it carries a `tracing::Span` which is Clone, but
// the enum also has `Result<ActrId, String>` and `Arc<HostTransport>` which are
// Clone). We split the clonable fields out so `ReplyDeliver` can derive
// `Clone` without requiring `ReplySink` to be `Clone` in the trait sense.
#[derive(Clone)]
struct ReplySinkClone {
    caller: Option<Result<ActrId, String>>,
    msg_id: Option<uuid::Uuid>,
    response_tx: Option<Arc<HostTransport>>,
    span: tracing::Span,
}

impl ReplyDeliver {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        ws_gate: Option<Arc<crate::wire::websocket::WebSocketGate>>,
        rtc_route: crate::lifecycle::node::RtcResponseRoute,
        dedup_state: Arc<Mutex<DedupState>>,
        outstanding_replies: Arc<OutstandingReplies>,
        attempt_id: ReplyAttemptId,
        dedup_key: DedupKey,
        traceparent: Option<String>,
        tracestate: Option<String>,
        incoming_guard: Option<Arc<dyn IncomingGuard>>,
        metadata: Vec<actr_protocol::MetadataEntry>,
        reply_channel: Option<Arc<VerifiedPeerContext>>,
        sink: ReplySink,
        emit_response: bool,
        scope: Option<Arc<RequestScope>>,
    ) -> (Self, Arc<AtomicBool>) {
        let state = Arc::new(AtomicU8::new(DELIVER_PENDING));
        let delivered = Arc::new(AtomicBool::new(false));
        let runtime_handle = tokio::runtime::Handle::try_current().ok();
        let (sink_clone, authorization) = match sink {
            ReplySink::Mailbox {
                caller,
                msg_id,
                span,
                authorization,
            } => (
                ReplySinkClone {
                    caller: Some(caller),
                    msg_id: Some(msg_id),
                    response_tx: None,
                    span,
                },
                authorization,
            ),
            ReplySink::Inproc { response_tx, span } => (
                ReplySinkClone {
                    caller: None,
                    msg_id: None,
                    response_tx: Some(response_tx),
                    span,
                },
                None,
            ),
        };
        (
            Self {
                shared: ReplyShared {
                    ws_gate,
                    rtc_route,
                    dedup_state,
                    outstanding_replies: Arc::downgrade(&outstanding_replies),
                    attempt_id,
                    dedup_key,
                    traceparent,
                    tracestate,
                    incoming_guard,
                    metadata,
                    reply_channel,
                    authorization,
                    emit_response,
                    scope,
                    runtime_handle,
                },
                sink: sink_clone,
                state,
                delivered: delivered.clone(),
                retire: Arc::new(std::sync::Mutex::new(None)),
                permit_watch_cancel: Arc::new(CancelOnDrop(CancellationToken::new())),
            },
            delivered,
        )
    }

    /// Keep a deferred `EXPLICIT` handler's inbound permit renewing until
    /// delivery finishes, the permit retires/expires, or all `ReplyDeliver`
    /// handles drop.
    pub(crate) fn watch_deferred_permit(&self, permit: crate::verifier::InboundPermit) {
        if self.permit_watch_cancel.0.is_cancelled() || self.delivered.load(Ordering::Acquire) {
            return;
        }
        let cancel = self.permit_watch_cancel.0.clone();
        let task = crate::observability::inherit_current_otel_scope(async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {}
                _ = permit.watch() => { permit.retire(); }
            }
        });
        if let Some(handle) = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.shared.runtime_handle.clone())
        {
            handle.spawn(task);
        } else {
            tokio::spawn(task);
        }
    }

    /// Start a timeout reply through the same ownership gate as a normal reply.
    pub(crate) fn deliver_expired(&self) {
        self.try_deliver(
            ReplyOutcome {
                request_id: self.shared.dedup_key.request_id.clone(),
                result: Err(ActrError::TimedOut),
                emit_response: self.shared.emit_response,
            },
            true,
        );
    }

    /// Whether no delivery task owns this reply. A TTL sweep uses this to
    /// reclaim a reply whose synchronous delivery was rolled back because no
    /// Tokio runtime was available.
    pub(crate) fn is_pending(&self) -> bool {
        self.state.load(Ordering::Acquire) == DELIVER_PENDING
    }

    fn try_deliver(&self, outcome: ReplyOutcome, timed_out: bool) {
        let claim = || {
            self.state
                .compare_exchange(
                    DELIVER_PENDING,
                    DELIVERED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
        };
        let claimed = match (timed_out, self.shared.scope.as_deref()) {
            (true, Some(scope)) => scope.claim_reply_expiry(claim),
            _ => claim(),
        };
        if !claimed {
            tracing::debug!(
                request_id = %self.shared.dedup_key.request_id,
                "explicit reply: late deliver degraded to no-op (RFC §5 first-write-wins)"
            );
            return;
        }
        self.delivered.store(true, Ordering::Release);
        // Stop pending transfers synchronously. Neither spawning the writer
        // nor waiting for dedup may extend the window for a new POST.
        let timeout_error = timed_out.then(|| {
            self.shared
                .scope
                .as_deref()
                .map_or(ActrError::TimedOut, RequestScope::reply_timeout)
        });

        // Spawn off the current task so the sync `Deliver` call (fired inside
        // the `Completer` mutex or the pump continuation) never blocks. Prefer
        // the current runtime, but fall back to the runtime captured at
        // admission so a movable Reply can be completed off-runtime.
        let handle = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.shared.runtime_handle.clone());
        match handle {
            Some(handle) => {
                let cleanup = self.retire.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(cleanup) = cleanup {
                    cleanup();
                }
                let me = self.clone();
                handle.spawn(crate::observability::inherit_current_otel_scope(
                    async move {
                        me.deliver_async(outcome, timeout_error).await;
                    },
                ));
            }
            None => {
                self.state
                    .compare_exchange(
                        DELIVERED,
                        DELIVER_PENDING,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .ok();
                self.delivered.store(false, Ordering::Release);
                tracing::warn!(
                    request_id = %self.shared.dedup_key.request_id,
                    "Deliver::deliver has no Tokio runtime; reply remains pending \
                     for the next TTL sweep"
                );
            }
        }
    }

    async fn deliver_async(self, outcome: ReplyOutcome, timeout_error: Option<ActrError>) {
        let ReplyOutcome {
            request_id: _,
            mut result,
            emit_response,
        } = outcome;

        {
            let mut dedup = self.shared.dedup_state.lock().await;
            if let Some(error) = timeout_error {
                dedup.finish_explicit_timeout(&self.shared.dedup_key, error.clone());
                result = Err(error);
            } else {
                // Dedup completion: for a TELL (emit_response=false) + Ok, cache
                // empty bytes (the response payload was never sent); otherwise
                // cache the real result so a retry observes the recorded outcome.
                // Always use the request ID captured when this deliver was
                // admitted, not a mutable/retried request's ID.
                result = RequestScope::check_reply(self.shared.scope.as_deref(), result);
                let cached = match (&result, emit_response) {
                    (Ok(_), false) => Ok(Bytes::new()),
                    _ => result.clone(),
                };
                dedup.complete(&self.shared.dedup_key, cached);
            }
        }

        // Release the outstanding-reply slot after committing the result.
        if let Some(outstanding_replies) = self.shared.outstanding_replies.upgrade() {
            outstanding_replies
                .complete_attempt(self.shared.attempt_id)
                .await;
        }

        // Send the RESPONSE envelope (if emit_response). The mailbox ACK is
        // NOT done here: per RFC-0323 §4 the EXPLICIT pump ACKs at
        // dispatch-completion (handler return), which already ran before this
        // spawned task fires. Use the committed result so delivery and dedup
        // agree even if the deadline passes while releasing the slot.
        if let Some(_msg_id) = &self.sink.msg_id {
            // Mailbox path
            let caller = self
                .sink
                .caller
                .clone()
                .unwrap_or(Err("<unknown>".to_string()));
            crate::lifecycle::node::mailbox_send_reply(
                self.shared.ws_gate.clone(),
                self.shared.rtc_route.clone(),
                caller,
                self.shared.dedup_key.request_id.clone(),
                self.shared.dedup_key.route_key.clone(),
                self.shared.traceparent.clone(),
                self.shared.tracestate.clone(),
                self.shared.incoming_guard.clone(),
                self.shared.metadata.clone(),
                self.shared.reply_channel.clone(),
                self.shared.authorization.clone(),
                emit_response,
                result,
                self.sink.span.clone(),
            )
            .await;
        } else if let Some(response_tx) = &self.sink.response_tx {
            // In-proc path
            crate::lifecycle::node::inproc_send_reply(
                response_tx.clone(),
                self.shared.dedup_key.route_key.clone(),
                self.shared.dedup_key.request_id.clone(),
                self.shared.traceparent.clone(),
                self.shared.tracestate.clone(),
                self.shared.incoming_guard.clone(),
                self.shared.metadata.clone(),
                emit_response,
                result,
                self.sink.span.clone(),
            )
            .await;
        }
        // Cancel permit renewal only after reply transmission (including
        // `MeasuredReplyAuthorization::pin_for_reply`) has finished.
        self.permit_watch_cancel.0.cancel();
    }
}

impl Deliver for ReplyDeliver {
    fn on_retire(&self, cleanup: Box<dyn FnOnce() + Send>) {
        let mut slot = self.retire.lock().unwrap_or_else(|e| e.into_inner());
        if self.state.load(Ordering::Acquire) == DELIVER_PENDING {
            *slot = Some(cleanup);
        } else {
            drop(slot);
            cleanup();
        }
    }

    fn deliver(&self, outcome: ReplyOutcome) {
        // RFC-0323 §5 first-write-wins: the first caller to reach `deliver`
        // (the pump's EXPLICIT-Err path, a spawned `Reply::send`, or the
        // `Reply::Drop` fallback) wins; every later caller degrades to a
        // logged no-op. This prevents the double-RESPONSE / dedup cache-flip
        // race where a late `reply.send(Ok)` would overwrite the pump's
        // `Done(Err)` and emit a second wire reply.
        self.try_deliver(outcome, false);
    }

    fn deliver_timeout(&self, outcome: ReplyOutcome) {
        self.try_deliver(outcome, true);
    }
}
