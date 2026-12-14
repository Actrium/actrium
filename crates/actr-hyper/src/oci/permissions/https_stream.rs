//! Host-owned SSE connections, scoped to a Service and its authenticated caller.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use actr_framework::HttpsStreamBatch;
use actr_pack::egress::HttpsPermission;
use actr_protocol::{ActrError, ActrId, ActrResult};
use bytes::Bytes;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use tokio::sync::{
    Semaphore,
    mpsc::{self, Receiver, Sender, error::TryRecvError},
    oneshot,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::egress::{EgressPermit, send_https};
use crate::timer;
use crate::workload::InvocationContext;

use crate::egress::deny as denied;

pub(crate) const STREAM_LIFETIME: Duration = Duration::from_secs(300);
const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(45);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const OUTCOME_RETENTION: Duration = Duration::from_secs(30);
const MAX_STREAMS: usize = 8;
// Bound unread responses and error records independently of running requests.
const MAX_HANDLES: usize = 32;
const CHUNK_BYTES: usize = 32 * 1024;
const MAX_STREAM_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct HttpsStreams {
    entries: Arc<Mutex<HashMap<String, Stream>>>,
    slots: Arc<Semaphore>,
    #[cfg(feature = "wasm-engine")]
    retired: Mutex<std::collections::VecDeque<RetiredStream>>,
    #[cfg(test)]
    fixture: Option<Arc<crate::egress::HttpsFixture>>,
    disconnect: CancellationToken,
}

#[cfg(feature = "wasm-engine")]
struct RetiredStream {
    handle: String,
    owner: ActrId,
    caller: ActrId,
    error: ActrError,
    expires_at: Instant,
}

#[cfg(feature = "wasm-engine")]
impl RetiredStream {
    fn owned_by(&self, invocation: &InvocationContext) -> bool {
        self.owner == invocation.self_id && invocation.caller_id.as_ref() == Some(&self.caller)
    }
}

struct Stream {
    caller: ActrId,
    owner: ActrId,
    access: Arc<StreamAccess>,
    reader: Option<StreamReader>,
    retained_until: Option<Instant>,
}

struct StreamReader {
    activation: Option<(Instant, oneshot::Sender<()>)>,
    chunks: Receiver<Bytes>,
    previous: Option<HttpsStreamBatch>,
    next_cursor: u64,
}

pub(crate) struct StreamAccess {
    // Closing a handle also discards its outcome. Stopping just the transfer
    // leaves the worker responsible for retaining the caller's terminal error.
    abort: CancellationToken,
    disconnect: CancellationToken,
    stop_transfer: CancellationToken,
    deadline: Instant,
    progress: Mutex<TransferProgress>,
}

#[derive(Default)]
struct TransferProgress {
    #[cfg(feature = "wasm-engine")]
    activation_closed: Option<Arc<Mutex<bool>>>,
    dispatch_id: Option<String>,
    outcome: Option<ActrResult<()>>,
    access_lost: Option<ActrError>,
}

impl TransferProgress {
    fn recorded_error(&self) -> Option<&ActrError> {
        self.access_lost
            .as_ref()
            .or_else(|| self.outcome.as_ref()?.as_ref().err())
    }
}

/// Activations started by one WASM RPC. The request scope keeps them alive
/// until the RPC reply is committed, even after the Guest returns.
#[cfg(feature = "wasm-engine")]
#[derive(Default)]
pub(crate) struct StreamActivations {
    closed: Arc<Mutex<bool>>,
    accesses: Mutex<Vec<Arc<StreamAccess>>>,
}

#[cfg(feature = "wasm-engine")]
impl StreamActivations {
    pub(crate) fn track(&self, access: &Arc<StreamAccess>) -> ActrResult<()> {
        let mut accesses = self.accesses.lock().unwrap();
        if *self.closed.lock().unwrap() {
            return Err(ActrError::TimedOut);
        }
        access.progress.lock().unwrap().activation_closed = Some(self.closed.clone());
        accesses.push(Arc::clone(access));
        Ok(())
    }

    /// Serialize the reply ownership decision with the last pre-send check.
    /// A losing timeout must leave the normal reply's streams running.
    pub(crate) fn claim_expiry(&self, claim: impl FnOnce() -> bool) -> bool {
        let mut closed = self.closed.lock().unwrap();
        if !claim() {
            return false;
        }
        *closed = true;
        true
    }

    pub(crate) fn abort(&self) -> Option<ActrError> {
        // Release the gate before taking any transfer's progress lock.
        *self.closed.lock().unwrap() = true;
        let mut failure = None;
        let mut uncertain = None;
        for access in self.accesses.lock().unwrap().iter() {
            match access.abort_activation() {
                Some(error @ ActrError::DeliveryUncertain { .. }) => {
                    uncertain.get_or_insert(error);
                }
                Some(error) => {
                    failure.get_or_insert(error);
                }
                None => {}
            }
        }
        // One known failure cannot rule out side effects from another POST.
        uncertain.or(failure)
    }
}

impl StreamAccess {
    fn prepare_dispatch(&self, may_have_side_effects: bool) -> ActrResult<Option<String>> {
        let operation_id = may_have_side_effects.then(|| uuid::Uuid::new_v4().to_string());
        let mut progress = self.progress.lock().unwrap();
        self.check_locked(&mut progress)?;
        // Holding progress until the ID is recorded ensures a timeout that
        // loses this check observes the dispatch when it aborts the transfer.
        #[cfg(feature = "wasm-engine")]
        if progress
            .activation_closed
            .as_ref()
            .is_some_and(|closed| *closed.lock().unwrap())
        {
            return Err(ActrError::TimedOut);
        }
        progress.dispatch_id.clone_from(&operation_id);
        Ok(operation_id)
    }

    #[cfg(feature = "wasm-engine")]
    fn abort_activation(&self) -> Option<ActrError> {
        // Serialize cancellation with dispatch and completion. The ID is
        // reserved before connecting, so a recorded failure takes precedence.
        let mut progress = self.progress.lock().unwrap();
        let error = progress.recorded_error().cloned().or_else(|| {
            progress
                .dispatch_id
                .as_ref()
                .map(|operation_id| ActrError::DeliveryUncertain {
                    operation_id: operation_id.clone(),
                    cause: "HTTPS stream interrupted after dispatch".into(),
                })
        });
        if let Some(error) = &error {
            // Publish the result before waking the worker. If it reclaims the
            // reader first, retire_store can still move the error to the new Store.
            progress.access_lost = Some(error.clone());
            self.stop_transfer.cancel();
        } else {
            self.abort.cancel();
        }
        error
    }

    pub(crate) fn check(&self) -> ActrResult<()> {
        self.check_locked(&mut self.progress.lock().unwrap())
    }

    fn check_locked(&self, progress: &mut TransferProgress) -> ActrResult<()> {
        if self.disconnect.is_cancelled() || self.abort.is_cancelled() {
            return Err(denied("HTTPS stream handle is unavailable"));
        }
        let (cause, error) = if self.stop_transfer.is_cancelled() {
            (
                "HTTPS stream grant was revoked",
                denied("HTTPS stream grant is inactive"),
            )
        } else if Instant::now() >= self.deadline {
            ("HTTPS stream expired", ActrError::TimedOut)
        } else {
            return Ok(());
        };

        if let Some(recorded) = progress.recorded_error() {
            return Err(recorded.clone());
        }
        let error = match &progress.dispatch_id {
            Some(operation_id) => ActrError::DeliveryUncertain {
                operation_id: operation_id.clone(),
                // HTTP EOF alone cannot tell the Guest the application outcome.
                cause: if progress.outcome.is_some() {
                    format!("{cause} after the HTTP response completed")
                } else {
                    cause.into()
                },
            },
            None if progress.outcome.is_some() => return Err(error),
            None => error,
        };
        progress.access_lost = Some(error.clone());
        Err(error)
    }

    fn finish(&self, outcome: ActrResult<()>) {
        self.progress.lock().unwrap().outcome.get_or_insert(outcome);
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.access.abort.cancel();
    }
}

impl HttpsStreams {
    pub(crate) fn new(disconnect: CancellationToken) -> Self {
        Self {
            entries: Arc::default(),
            slots: Arc::new(Semaphore::new(MAX_STREAMS)),
            #[cfg(feature = "wasm-engine")]
            retired: Mutex::default(),
            #[cfg(test)]
            fixture: None,
            disconnect,
        }
    }

    #[cfg(all(test, feature = "wasm-engine"))]
    pub(crate) fn with_fixture(fixture: crate::egress::HttpsFixture) -> Self {
        let mut streams = Self::new(CancellationToken::new());
        streams.fixture = Some(Arc::new(fixture));
        streams
    }

    /// End this Store's transfers and retain caller-scoped dispatch outcomes.
    #[cfg(feature = "wasm-engine")]
    pub(crate) fn retire_store(&self) {
        let mut entries = self.entries.lock().unwrap();
        let mut retired = self.retired.lock().unwrap();
        let now = Instant::now();
        retired.retain(|entry| now < entry.expires_at);
        for (handle, stream) in entries.drain() {
            if let Some(error) = stream.access.abort_activation() {
                if retired.len() >= MAX_HANDLES {
                    retired.pop_front();
                }
                retired.push_back(RetiredStream {
                    handle,
                    owner: stream.owner.clone(),
                    caller: stream.caller.clone(),
                    error,
                    expires_at: now + OUTCOME_RETENTION,
                });
            }
        }
    }

    pub(crate) fn open(
        &self,
        invocation: &InvocationContext,
        rule: HttpsPermission,
        headers: HeaderMap,
        permit: EgressPermit,
        body: Vec<u8>,
    ) -> ActrResult<String> {
        let caller = invocation
            .caller_id
            .clone()
            .ok_or_else(|| denied("HTTPS streams require an authenticated caller"))?;
        if !body.is_empty() && matches!(rule.method.as_str(), "GET" | "HEAD") {
            return Err(denied("HTTPS request body violates its scope"));
        }
        let now = Instant::now();
        let deadline = permit.expires_at.min(now + STREAM_LIFETIME);
        if self.disconnect.is_cancelled() || permit.revocation.is_cancelled() || now >= deadline {
            return Err(denied("HTTPS stream grant is inactive"));
        }
        let activation_deadline = deadline.min(now + ACTIVATION_TIMEOUT);
        let mut entries = self.entries.lock().unwrap();
        if entries.len() >= MAX_HANDLES {
            return Err(denied("HTTPS stream handle limit"));
        }
        let slot = Arc::clone(&self.slots)
            .try_acquire_owned()
            .map_err(|_| denied("HTTPS stream concurrency limit"))?;
        let handle = uuid::Uuid::new_v4().to_string();
        let access = Arc::new(StreamAccess {
            abort: CancellationToken::new(),
            disconnect: self.disconnect.clone(),
            // A reply timeout must not revoke the policy grant for other streams.
            stop_transfer: permit.revocation.child_token(),
            deadline,
            progress: Mutex::default(),
        });
        let (start, activated) = oneshot::channel();
        let (sender, chunks) = mpsc::channel(4);
        entries.insert(
            handle.clone(),
            Stream {
                caller,
                owner: invocation.self_id.clone(),
                access: Arc::clone(&access),
                reader: Some(StreamReader {
                    activation: Some((activation_deadline, start)),
                    chunks,
                    previous: None,
                    next_cursor: 0,
                }),
                retained_until: None,
            },
        );
        #[cfg(test)]
        let fixture = self.fixture.clone();
        let entries = Arc::downgrade(&self.entries);
        let worker_handle = handle.clone();
        tokio::spawn(async move {
            // The first valid read proves that the caller received the handle.
            let activated = tokio::select! {
                biased;
                _ = access.abort.cancelled() => false,
                _ = access.disconnect.cancelled() => false,
                _ = access.stop_transfer.cancelled() => false,
                ready = activated => ready.is_ok(),
                _ = timer::sleep_until(timer::ids::OCI_HTTPS_STREAM_ACTIVATION, activation_deadline) => false,
            };
            if activated {
                // The slot is released only after the transfer future (and
                // any response it owns) has been dropped.
                tokio::select! {
                    biased;
                    _ = access.abort.cancelled() => {},
                    _ = access.disconnect.cancelled() => {},
                    _ = access.stop_transfer.cancelled() => {},
                    _ = timer::sleep_until(timer::ids::OCI_HTTPS_STREAM_LIFETIME, deadline) => {},
                    outcome = transfer(&access, rule, body, headers, &sender, #[cfg(test)] fixture.as_deref()) => {
                        access.finish(outcome);
                    },
                }
                drop(slot);
                let _ = access.check();
                drop(sender);
                tokio::select! {
                    biased;
                    _ = access.abort.cancelled() => {},
                    _ = access.disconnect.cancelled() => {},
                    _ = access.stop_transfer.cancelled() => {},
                    _ = timer::sleep_until(timer::ids::OCI_HTTPS_STREAM_LIFETIME, deadline) => {},
                }
            } else {
                drop(body);
                drop(slot);
            }

            let retained_until = entries
                .upgrade()
                .and_then(|entries| reclaim(&entries, &worker_handle, activated));
            if let Some(retained_until) = retained_until {
                tokio::select! {
                    _ = access.abort.cancelled() => {},
                    _ = access.disconnect.cancelled() => {},
                    _ = timer::sleep_until(timer::ids::OCI_HTTPS_STREAM_OUTCOME_RETENTION, retained_until) => {},
                }
                if let Some(entries) = entries.upgrade() {
                    entries.lock().unwrap().remove(&worker_handle);
                }
            }
        });
        Ok(handle)
    }

    #[cfg(any(
        test,
        all(
            feature = "oci-engine",
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    pub(crate) fn read(
        &self,
        invocation: &InvocationContext,
        handle: &str,
        cursor: u64,
    ) -> ActrResult<(HttpsStreamBatch, Arc<StreamAccess>)> {
        self.read_with_activation(invocation, handle, cursor, |_| Ok(()))
    }

    pub(crate) fn read_with_activation(
        &self,
        invocation: &InvocationContext,
        handle: &str,
        cursor: u64,
        on_activate: impl FnOnce(&Arc<StreamAccess>) -> ActrResult<()>,
    ) -> ActrResult<(HttpsStreamBatch, Arc<StreamAccess>)> {
        let mut entries = self.entries.lock().unwrap();
        #[cfg(feature = "wasm-engine")]
        if let Some(retired) = self.retired.lock().unwrap().iter().find(|entry| {
            entry.handle == handle
                && entry.owned_by(invocation)
                && Instant::now() < entry.expires_at
        }) {
            return Err(retired.error.clone());
        }
        let stream = entries
            .get_mut(handle)
            .filter(|stream| stream.owned_by(invocation))
            .filter(|stream| {
                stream
                    .retained_until
                    .is_none_or(|until| Instant::now() < until)
            })
            .ok_or_else(|| denied("HTTPS stream handle is unavailable"))?;
        stream.access.check()?;
        let reader = stream
            .reader
            .as_mut()
            .ok_or_else(|| denied("HTTPS stream handle is unavailable"))?;
        let batch = reader.read(&stream.access, cursor, || on_activate(&stream.access))?;
        Ok((batch, Arc::clone(&stream.access)))
    }

    pub(crate) fn close(&self, invocation: &InvocationContext, handle: &str) -> ActrResult<()> {
        let mut entries = self.entries.lock().unwrap();
        if let Some(stream) = entries.get(handle) {
            if !stream.owned_by(invocation) {
                return Err(denied("HTTPS stream handle is unavailable"));
            }
            entries.remove(handle);
        }
        #[cfg(feature = "wasm-engine")]
        {
            let mut retired = self.retired.lock().unwrap();
            retired.retain(|entry| Instant::now() < entry.expires_at);
            if let Some(index) = retired.iter().position(|entry| entry.handle == handle) {
                if !retired[index].owned_by(invocation) {
                    return Err(denied("HTTPS stream handle is unavailable"));
                }
                retired.remove(index);
            }
        }
        Ok(())
    }
}

fn reclaim(
    entries: &Mutex<HashMap<String, Stream>>,
    handle: &str,
    activated: bool,
) -> Option<Instant> {
    let mut entries = entries.lock().unwrap();
    if activated
        && let Some(stream) = entries.get_mut(handle)
        && stream.access.check().is_err()
        && !stream.access.abort.is_cancelled()
        && !stream.access.disconnect.is_cancelled()
        && {
            let progress = stream.access.progress.lock().unwrap();
            progress.access_lost.is_some() || matches!(progress.outcome, Some(Err(_)))
        }
    {
        let retained_until = Instant::now() + OUTCOME_RETENTION;
        stream.reader = None;
        stream.retained_until = Some(retained_until);
        return Some(retained_until);
    }
    entries.remove(handle);
    None
}

impl Stream {
    fn owned_by(&self, invocation: &InvocationContext) -> bool {
        self.owner == invocation.self_id && invocation.caller_id.as_ref() == Some(&self.caller)
    }
}

impl StreamReader {
    fn read(
        &mut self,
        access: &StreamAccess,
        cursor: u64,
        on_activate: impl FnOnce() -> ActrResult<()>,
    ) -> ActrResult<HttpsStreamBatch> {
        if let Some(previous) = &self.previous {
            if previous.next_cursor - 1 == cursor {
                return Ok(previous.clone());
            }
            if previous.finished {
                return Err(denied("HTTPS stream is finished"));
            }
        }
        if cursor != self.next_cursor {
            return Err(denied("HTTPS stream cursor is invalid"));
        }
        if let Some((deadline, _)) = &self.activation {
            if Instant::now() >= *deadline {
                return Err(denied("HTTPS stream activation expired"));
            }
            on_activate()?;
        }
        if let Some((_, start)) = self.activation.take()
            && start.send(()).is_err()
        {
            access.abort.cancel();
            return Err(denied("HTTPS stream activation expired"));
        }
        let (data, finished) = match self.chunks.try_recv() {
            Ok(data) => (data, false),
            Err(TryRecvError::Empty) => {
                return Ok(HttpsStreamBatch {
                    data: Bytes::new(),
                    next_cursor: cursor,
                    finished: false,
                });
            }
            Err(TryRecvError::Disconnected) => {
                if let Some(Err(error)) = &access.progress.lock().unwrap().outcome {
                    return Err(error.clone());
                }
                (Bytes::new(), true)
            }
        };
        self.next_cursor += 1;
        let batch = HttpsStreamBatch {
            data,
            next_cursor: self.next_cursor,
            finished,
        };
        self.previous = Some(batch.clone());
        Ok(batch)
    }
}

pub(crate) fn headers(
    rule: &HttpsPermission,
    bearer_token_env: Option<&str>,
) -> ActrResult<HeaderMap> {
    headers_with(rule, bearer_token_env, |name| std::env::var(name))
}

fn headers_with(
    rule: &HttpsPermission,
    bearer_token_env: Option<&str>,
    read_env: impl FnOnce(&str) -> Result<String, std::env::VarError>,
) -> ActrResult<HeaderMap> {
    if rule.bearer != bearer_token_env.is_some() {
        return Err(denied(
            "HTTPS credential binding does not match the signed terminal",
        ));
    }
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Some(name) = bearer_token_env {
        let token = read_env(name).map_err(|_| denied("HTTPS bearer credential is unavailable"))?;
        if token.is_empty() || token.bytes().any(|byte| byte.is_ascii_whitespace()) {
            return Err(denied("HTTPS bearer credential is invalid"));
        }
        let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| denied("HTTPS bearer credential is invalid"))?;
        value.set_sensitive(true);
        headers.insert(AUTHORIZATION, value);
    }
    Ok(headers)
}

async fn transfer(
    access: &StreamAccess,
    rule: HttpsPermission,
    body: Vec<u8>,
    headers: HeaderMap,
    sender: &Sender<Bytes>,
    #[cfg(test)] fixture: Option<&crate::egress::HttpsFixture>,
) -> ActrResult<()> {
    let mut response = timer::timeout(
        timer::ids::OCI_HTTPS_STREAM_HEADERS,
        CONNECT_TIMEOUT,
        send_https(
            &rule,
            body,
            |may_have_side_effects| access.prepare_dispatch(may_have_side_effects),
            Some(headers),
            #[cfg(test)]
            fixture,
        ),
    )
    .await
    .map_err(|_| stream_error(access, "HTTPS stream response headers timed out"))??;
    if !response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("text/event-stream")
        })
    {
        return Err(stream_error(
            access,
            "HTTPS stream response did not use SSE",
        ));
    }
    let mut remaining = MAX_STREAM_BYTES;
    while let Some(mut chunk) = timer::timeout(
        timer::ids::OCI_HTTPS_STREAM_UPSTREAM_IDLE,
        IDLE_TIMEOUT,
        response.chunk(),
    )
    .await
    .map_err(|_| stream_error(access, "HTTPS stream read timed out"))?
    .map_err(|_| stream_error(access, "HTTPS stream read failed"))?
    {
        remaining = remaining
            .checked_sub(chunk.len())
            .ok_or_else(|| stream_error(access, "HTTPS stream exceeds its byte limit"))?;
        while !chunk.is_empty() {
            let next = chunk.split_to(CHUNK_BYTES.min(chunk.len()));
            timer::timeout(
                timer::ids::OCI_HTTPS_STREAM_CONSUMER_IDLE,
                IDLE_TIMEOUT,
                sender.send(Bytes::copy_from_slice(&next)),
            )
            .await
            .map_err(|_| stream_error(access, "HTTPS stream consumer timed out"))?
            .map_err(|_| stream_error(access, "HTTPS stream closed"))?;
        }
    }
    Ok(())
}

fn stream_error(access: &StreamAccess, message: &str) -> ActrError {
    match &access.progress.lock().unwrap().dispatch_id {
        Some(operation_id) => ActrError::DeliveryUncertain {
            operation_id: operation_id.clone(),
            cause: message.into(),
        },
        None => denied(message),
    }
}

#[cfg(test)]
#[path = "https_stream_tests.rs"]
mod tests;
