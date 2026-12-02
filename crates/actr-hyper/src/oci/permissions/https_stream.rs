//! Host-owned SSE connections, scoped to an OCI Actor and its authenticated caller.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use actr_config::OciHttpsGrant;
use actr_pack::egress::HttpsPermission;
use actr_protocol::oci::HttpsStreamBatch;
use actr_protocol::{ActorResult, ActrError, ActrId};
use bytes::Bytes;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use tokio::sync::{
    mpsc::{self, Receiver, Sender, error::TryRecvError},
    oneshot,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::egress::{EgressPermit, send_https};
use crate::timer;
use crate::workload::InvocationContext;

use super::denied;

pub(super) const STREAM_LIFETIME: Duration = Duration::from_secs(300);
const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(45);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_STREAMS: usize = 8;
const CHUNK_BYTES: usize = 32 * 1024;
const MAX_STREAM_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct HttpsStreams {
    entries: Arc<Mutex<HashMap<String, Stream>>>,
}

struct Stream {
    caller: ActrId,
    owner: ActrId,
    abort: CancellationToken,
    revocation: CancellationToken,
    deadline: Instant,
    activation: Option<(Instant, oneshot::Sender<()>)>,
    chunks: Receiver<Bytes>,
    error: Arc<Mutex<Option<ActrError>>>,
    previous: Option<HttpsStreamBatch>,
    next_cursor: u64,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.abort.cancel();
    }
}

impl HttpsStreams {
    pub(super) fn open(
        &self,
        invocation: &InvocationContext,
        rule: HttpsPermission,
        headers: HeaderMap,
        permit: EgressPermit,
        body: Vec<u8>,
    ) -> ActorResult<String> {
        let caller = invocation
            .caller_id
            .clone()
            .ok_or_else(|| denied("HTTPS streams require an authenticated caller"))?;
        if !body.is_empty() && matches!(rule.method.as_str(), "GET" | "HEAD") {
            return Err(denied("HTTPS request body violates its scope"));
        }
        let now = Instant::now();
        let deadline = permit.expires_at.min(now + STREAM_LIFETIME);
        if permit.revocation.is_cancelled() || now >= deadline {
            return Err(denied("HTTPS stream grant is inactive"));
        }
        let activation_deadline = deadline.min(now + ACTIVATION_TIMEOUT);
        let mut entries = self.entries.lock().unwrap();
        if entries.len() >= MAX_STREAMS {
            return Err(denied("HTTPS stream concurrency limit"));
        }
        let handle = uuid::Uuid::new_v4().to_string();
        let abort = CancellationToken::new();
        let revocation = permit.revocation;
        let (start, activated) = oneshot::channel();
        let (sender, chunks) = mpsc::channel(4);
        let error = Arc::new(Mutex::new(None));
        entries.insert(
            handle.clone(),
            Stream {
                caller,
                owner: invocation.self_id.clone(),
                abort: abort.clone(),
                revocation: revocation.clone(),
                deadline,
                activation: Some((activation_deadline, start)),
                chunks,
                error: error.clone(),
                previous: None,
                next_cursor: 0,
            },
        );
        let entries = Arc::downgrade(&self.entries);
        let worker_handle = handle.clone();
        tokio::spawn(async move {
            // The first valid read proves that the caller received the handle.
            let activated = tokio::select! {
                biased;
                _ = abort.cancelled() => return,
                _ = revocation.cancelled() => false,
                ready = activated => ready.is_ok(),
                _ = timer::sleep_until(timer::ids::OCI_HTTPS_STREAM_ACTIVATION, activation_deadline) => false,
            };
            if activated {
                let result = tokio::select! {
                    biased;
                    _ = abort.cancelled() => return,
                    _ = revocation.cancelled() => Err(denied("HTTPS stream grant was revoked")),
                    _ = timer::sleep_until(timer::ids::OCI_HTTPS_STREAM_LIFETIME, deadline) => Err(ActrError::TimedOut),
                    result = transfer(rule, body, headers, &sender) => result,
                };
                *error.lock().unwrap() = result.err();
                drop(sender);
                tokio::select! {
                    _ = abort.cancelled() => return,
                    _ = revocation.cancelled() => {},
                    _ = timer::sleep_until(timer::ids::OCI_HTTPS_STREAM_LIFETIME, deadline) => {},
                }
            }
            if let Some(entries) = entries.upgrade() {
                entries.lock().unwrap().remove(&worker_handle);
            }
        });
        Ok(handle)
    }

    pub(super) fn read(
        &self,
        invocation: &InvocationContext,
        handle: &str,
        cursor: u64,
    ) -> ActorResult<HttpsStreamBatch> {
        let mut entries = self.entries.lock().unwrap();
        let stream = entries
            .get_mut(handle)
            .filter(|stream| stream.owned_by(invocation))
            .ok_or_else(|| denied("HTTPS stream handle is unavailable"))?;
        if stream.revocation.is_cancelled() || Instant::now() >= stream.deadline {
            return Err(denied("HTTPS stream grant is inactive"));
        }
        if let Some(previous) = &stream.previous {
            if previous.next_cursor - 1 == cursor {
                return Ok(previous.clone());
            }
            if previous.finished {
                return Err(denied("HTTPS stream is finished"));
            }
        }
        if cursor != stream.next_cursor {
            return Err(denied("HTTPS stream cursor is invalid"));
        }
        if let Some((deadline, _)) = &stream.activation
            && Instant::now() >= *deadline
        {
            return Err(denied("HTTPS stream activation expired"));
        }
        if let Some((_, start)) = stream.activation.take()
            && start.send(()).is_err()
        {
            return Err(denied("HTTPS stream activation expired"));
        }
        let (data, finished) = match stream.chunks.try_recv() {
            Ok(data) => (data, false),
            Err(TryRecvError::Empty) => {
                return Ok(HttpsStreamBatch {
                    data: Bytes::new(),
                    next_cursor: cursor,
                    finished: false,
                });
            }
            Err(TryRecvError::Disconnected) => {
                if let Some(error) = stream.error.lock().unwrap().as_ref() {
                    return Err(error.clone());
                }
                (Bytes::new(), true)
            }
        };
        stream.next_cursor += 1;
        let batch = HttpsStreamBatch {
            data,
            next_cursor: stream.next_cursor,
            finished,
        };
        stream.previous = Some(batch.clone());
        Ok(batch)
    }

    pub(super) fn close(&self, invocation: &InvocationContext, handle: &str) -> ActorResult<()> {
        let mut entries = self.entries.lock().unwrap();
        if let Some(stream) = entries.get(handle) {
            if !stream.owned_by(invocation) {
                return Err(denied("HTTPS stream handle is unavailable"));
            }
            entries.remove(handle);
        }
        Ok(())
    }
}

impl Stream {
    fn owned_by(&self, invocation: &InvocationContext) -> bool {
        self.owner == invocation.self_id && invocation.caller_id.as_ref() == Some(&self.caller)
    }
}

pub(super) fn headers(rule: &HttpsPermission, grant: &OciHttpsGrant) -> ActorResult<HeaderMap> {
    if rule.bearer != grant.bearer_token_env.is_some() {
        return Err(denied(
            "HTTPS credential binding does not match the signed terminal",
        ));
    }
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Some(name) = &grant.bearer_token_env {
        let token =
            std::env::var(name).map_err(|_| denied("HTTPS bearer credential is unavailable"))?;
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
    rule: HttpsPermission,
    body: Vec<u8>,
    headers: HeaderMap,
    sender: &Sender<Bytes>,
) -> ActorResult<()> {
    let dispatch = OnceLock::new();
    let mut response = timer::timeout(
        timer::ids::OCI_HTTPS_STREAM_HEADERS,
        CONNECT_TIMEOUT,
        send_https(
            &rule,
            body,
            &dispatch,
            || Ok(()),
            Some(headers),
            #[cfg(test)]
            None,
        ),
    )
    .await
    .map_err(|_| stream_error(&dispatch, "HTTPS stream response headers timed out"))??;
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
            &dispatch,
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
    .map_err(|_| stream_error(&dispatch, "HTTPS stream read timed out"))?
    .map_err(|_| stream_error(&dispatch, "HTTPS stream read failed"))?
    {
        remaining = remaining
            .checked_sub(chunk.len())
            .ok_or_else(|| stream_error(&dispatch, "HTTPS stream exceeds its byte limit"))?;
        while !chunk.is_empty() {
            let next = chunk.split_to(CHUNK_BYTES.min(chunk.len()));
            timer::timeout(
                timer::ids::OCI_HTTPS_STREAM_CONSUMER_IDLE,
                IDLE_TIMEOUT,
                sender.send(next),
            )
            .await
            .map_err(|_| stream_error(&dispatch, "HTTPS stream consumer timed out"))?
            .map_err(|_| stream_error(&dispatch, "HTTPS stream closed"))?;
        }
    }
    Ok(())
}

fn stream_error(dispatch: &OnceLock<String>, message: &str) -> ActrError {
    match dispatch.get() {
        Some(operation_id) => ActrError::DeliveryUncertain {
            operation_id: operation_id.clone(),
            cause: message.into(),
        },
        None => denied(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invocation() -> InvocationContext {
        InvocationContext {
            self_id: ActrId {
                realm: "test@example.org".into(),
                serial_number: 1,
            },
            caller_id: Some(ActrId {
                realm: "test@example.org".into(),
                serial_number: 2,
            }),
            request_id: "first".into(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn first_valid_read_starts_the_request_and_unread_handles_expire() {
        let invocation = invocation();
        let streams = HttpsStreams::default();
        let open = || {
            streams
                .open(
                    &invocation,
                    HttpsPermission {
                        // Fail immediately if the transfer begins, without contacting a server.
                        url: "invalid URL".into(),
                        method: "POST".into(),
                        required: false,
                        data_classes: vec!["public".into()],
                        streaming: true,
                        bearer: false,
                    },
                    HeaderMap::new(),
                    EgressPermit {
                        expires_at: Instant::now() + STREAM_LIFETIME,
                        revocation: CancellationToken::new(),
                        target: None,
                    },
                    Vec::new(),
                )
                .unwrap()
        };
        let read = open();
        let unread = open();

        assert!(streams.read(&invocation, &unread, 1).is_err());
        tokio::task::yield_now().await;
        assert!(
            streams.entries.lock().unwrap()[&unread]
                .error
                .lock()
                .unwrap()
                .is_none()
        );
        let first = streams.read(&invocation, &read, 0).unwrap();
        assert!(first.data.is_empty() && !first.finished && first.next_cursor == 0);
        tokio::task::yield_now().await;
        assert!(matches!(
            streams.read(&invocation, &read, 0),
            Err(ActrError::PermissionDenied(message)) if message.contains("invalid signed HTTPS URL")
        ));

        tokio::time::advance(ACTIVATION_TIMEOUT + Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        assert!(!streams.entries.lock().unwrap().contains_key(&unread));
        assert!(streams.entries.lock().unwrap().contains_key(&read));
    }

    #[test]
    fn partial_data_is_replayed_and_only_the_owner_can_read_or_cancel() {
        let mut invocation = invocation();
        let streams = HttpsStreams::default();
        let (send, chunks) = mpsc::channel(2);
        let abort = CancellationToken::new();
        streams.entries.lock().unwrap().insert(
            "stream".into(),
            Stream {
                caller: invocation.caller_id.clone().unwrap(),
                owner: invocation.self_id.clone(),
                abort: abort.clone(),
                revocation: CancellationToken::new(),
                deadline: Instant::now() + STREAM_LIFETIME,
                activation: None,
                chunks,
                error: Arc::new(Mutex::new(None)),
                previous: None,
                next_cursor: 0,
            },
        );
        assert_eq!(
            streams.read(&invocation, "stream", 0).unwrap().next_cursor,
            0
        );
        send.try_send(Bytes::from_static(b"data: first\n\n"))
            .unwrap();
        let first = streams.read(&invocation, "stream", 0).unwrap();
        assert!(!first.finished);
        assert_eq!(first.data, b"data: first\n\n"[..]);
        invocation.request_id = "second".into();
        assert_eq!(streams.read(&invocation, "stream", 0).unwrap(), first);
        let mut stranger = invocation.clone();
        stranger.caller_id.as_mut().unwrap().serial_number = 3;
        assert!(streams.read(&stranger, "stream", 1).is_err());
        assert!(streams.close(&stranger, "stream").is_err());
        assert!(!abort.is_cancelled());
        streams.close(&invocation, "stream").unwrap();
        assert!(abort.is_cancelled());
        assert!(streams.read(&invocation, "stream", 1).is_err());
    }
}
