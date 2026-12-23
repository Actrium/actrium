//! Exercise the WASM SDK, scoped Host imports, and a local TLS SSE endpoint.

use super::*;
use std::process::Command;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::config::WasmRuntimeLimits;
use crate::lifecycle::dedup::{DedupKey, DedupOutcome, DedupState};
use crate::lifecycle::outstanding_replies::OutstandingReplies;
use crate::lifecycle::reply_deliver::{ReplyDeliver, ReplySink};
use crate::request_scope::CancelReason;
use crate::transport::HostTransport;
use crate::wasm::{WasmError, WasmHost, WasmWorkloadV2};
use actr_framework::{Deliver, ReplyOutcome};
use actr_protocol::{Direction, RpcEnvelope, prost::Message};

const TOKEN_ENV: &str = "ACTR_WASM_HTTPS_TEST_TOKEN";
const CHILD_ENV: &str = "ACTR_WASM_HTTPS_TEST_CHILD";
const TOKEN: &str = "fixture-token";
const FIRST_EVENT: &[u8] = b"data: first\n\n";
const SECOND_EVENT: &[u8] = b"data: second\n\n";
const BETWEEN_EVENTS: Duration = Duration::from_millis(5_250);

struct Policy {
    url: String,
    alias: String,
    revocation: CancellationToken,
    bearer: bool,
}

impl EgressPolicy for Policy {
    fn authorize(&self, request: EgressRequest<'_>) -> ActrResult<EgressPermit> {
        let target = match request.operation {
            EgressOperation::Https {
                url,
                method: "POST",
                streaming: true,
                ..
            } if request.alias == self.alias
                && url == self.url
                && request.data_classes == ["private"] =>
            {
                None
            }
            EgressOperation::Actr {
                route: "fixture.Barrier.Wait",
                ..
            } if request.alias == "barrier" => Some(ActrId {
                realm: request.invocation.self_id.realm.clone(),
                serial_number: 4,
            }),
            _ => return Err(deny("fixture rejected egress")),
        };
        Ok(EgressPermit {
            expires_at: Instant::now() + Duration::from_secs(30),
            revocation: self.revocation.clone(),
            target,
        })
    }

    fn https_stream_bearer_env(&self, _: EgressRequest<'_>) -> ActrResult<Option<String>> {
        Ok(self.bearer.then(|| TOKEN_ENV.into()))
    }

    fn authorize_inbound(
        &self,
        _: &InvocationContext,
        _: &str,
        _: &str,
        _: &str,
    ) -> ActrResult<()> {
        Ok(())
    }
}

async fn local_sse(
    expected_auth: Option<&'static str>,
    first_event_read: Option<oneshot::Receiver<()>>,
) -> (HttpsFixture, JoinHandle<()>, oneshot::Receiver<()>) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let root = reqwest::Certificate::from_der(cert.cert.der()).unwrap();
    let key = rustls_pki_types::PrivateKeyDer::Pkcs8(cert.signing_key.serialize_der().into());
    let tls = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert.der().clone()], key)
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (request_seen, request_received) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
        let mut reader = BufReader::new(acceptor.accept(socket).await.unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(line, "POST /responses HTTP/1.1\r\n");
        let mut content_length = None;
        let mut authorization = None;
        loop {
            line.clear();
            assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = Some(value.trim().parse::<usize>().unwrap());
                }
                if name.eq_ignore_ascii_case("authorization") {
                    assert!(authorization.is_none(), "duplicate authorization header");
                    authorization = Some(value.trim().to_owned());
                }
            }
        }
        assert_eq!(authorization.as_deref(), expected_auth);
        let mut body = vec![0; content_length.unwrap()];
        reader.read_exact(&mut body).await.unwrap();
        assert_eq!(body, b"request-body");
        let _ = request_seen.send(());
        let Some(first_event_read) = first_event_read else {
            let _ = reader.read(&mut [0]).await;
            return;
        };
        reader.get_mut().write_all(format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            FIRST_EVENT.len() + SECOND_EVENT.len()
        ).as_bytes()).await.unwrap();
        reader.get_mut().write_all(FIRST_EVENT).await.unwrap();
        reader.get_mut().flush().await.unwrap();
        // A reader that waits for EOF cannot release the second event.
        first_event_read.await.unwrap();
        tokio::time::sleep(BETWEEN_EVENTS).await;
        reader.get_mut().write_all(SECOND_EVENT).await.unwrap();
        reader.get_mut().shutdown().await.unwrap();
    });
    (HttpsFixture { address, root }, server, request_received)
}

async fn dispatch(
    workload: &mut WasmWorkloadV2,
    route: &str,
    payload: Vec<u8>,
    caller: u64,
    bridge: &HostAbiFn,
) -> Result<Vec<u8>, WasmError> {
    dispatch_with_scope(workload, route, payload, caller, bridge, None).await
}

async fn dispatch_with_scope(
    workload: &mut WasmWorkloadV2,
    route: &str,
    payload: Vec<u8>,
    caller: u64,
    bridge: &HostAbiFn,
    scope: Option<Arc<RequestScope>>,
) -> Result<Vec<u8>, WasmError> {
    let envelope = RpcEnvelope {
        route_key: route.into(),
        request_id: format!("fixture-{route}-{caller}"),
        payload: Some(payload.into()),
        direction: Some(Direction::Request as i32),
        timeout_ms: 5_000,
        ..Default::default()
    };
    let invocation = InvocationContext {
        self_id: ActrId {
            realm: "test@example.org".into(),
            serial_number: 1,
        },
        caller_id: Some(ActrId {
            realm: "test@example.org".into(),
            serial_number: caller,
        }),
        request_id: envelope.request_id.clone(),
    };
    workload
        .handle_with_reply(
            &envelope.encode_to_vec(),
            invocation,
            bridge,
            None,
            true,
            None,
            None,
            scope,
        )
        .await
}

fn read_payload(handle: &[u8], cursor: u64) -> Vec<u8> {
    [cursor.to_le_bytes().as_slice(), handle].concat()
}

async fn scoped_workload(
    fixture: HttpsFixture,
    revocation: CancellationToken,
    bearer: bool,
    alias: &str,
) -> WasmWorkloadV2 {
    let url = format!("https://localhost:{}/responses", fixture.address.port());
    let contract = PackagePrivacyContract {
        sha256: "cc".repeat(32),
        egress: EgressPermissions {
            https: BTreeMap::from([(
                alias.into(),
                HttpsPermission {
                    json_body: false,
                    query_policy: None,
                    url: url.clone(),
                    destination: None,
                    scheme: None,
                    method: "POST".into(),
                    required: true,
                    data_classes: vec!["private".into()],
                    streaming: true,
                    bearer,
                },
            )]),
            actr: BTreeMap::from([(
                "barrier".into(),
                actr_pack::egress::ActrPermission {
                    rpc_routes: vec!["fixture.Barrier.Wait".into()],
                    data_classes: vec!["private".into()],
                    target_actr_type: "fixture.example/Barrier@1.0.0".into(),
                },
            )]),
        },
        dependency_digests: BTreeMap::new(),
    };
    let lock = actr_config::lock::LockFile {
        metadata: None,
        dependencies: vec![actr_config::lock::LockedDependency {
            name: "barrier".into(),
            alias: "barrier".into(),
            actr_type: "fixture.example/Barrier@1.0.0".into(),
            package_sha256: Some("dd".repeat(32)),
            description: None,
            fingerprint: "service_semantic:fixture".into(),
            published_at: None,
            tags: Vec::new(),
            cached_at: String::new(),
            files: Vec::new(),
        }],
    };
    let broker = EgressBroker::new(
        Arc::new(Policy {
            url,
            alias: alias.into(),
            revocation,
            bearer,
        }),
        "bb".repeat(32),
        contract,
        Some(&lock),
    );
    instantiate(broker, fixture).await
}

async fn instantiate(mut broker: EgressBroker, fixture: HttpsFixture) -> WasmWorkloadV2 {
    broker.https_fixture = Some(fixture);
    let host = WasmHost::compile_with_limits(
        include_bytes!(env!("ACTR_WASM_FIXTURE")),
        &WasmRuntimeLimits::default(),
    )
    .unwrap();
    host.instantiate_scoped(None, Some(Arc::new(broker)))
        .await
        .unwrap()
}

fn deployment_broker(url: String, credential: Option<&str>) -> EgressBroker {
    use actr_pack::deployment::ResolvedHttp;
    use actr_pack::egress::{DestinationMode, HttpScheme};
    let bearer = credential.is_some();
    let grant = ManagedHttpsStream {
        url: url.clone(),
        method: "POST".into(),
        data_classes: vec!["private".into()],
        bearer_token_env: None,
        stream_binding: Some(StreamBinding::for_terminal(bearer)),
    };
    let rule = HttpsPermission {
        json_body: false,
        query_policy: None,
        destination: Some(DestinationMode::Deployment),
        scheme: Some(HttpScheme::Https),
        url: String::new(),
        method: grant.method.clone(),
        data_classes: grant.data_classes.clone(),
        streaming: true,
        required: true,
        bearer,
    };
    let digest = "bb".repeat(32);
    let policy = ManagedActrEgress {
        realm: "test@example.org".into(),
        source_sha256: digest.clone(),
        dependencies: BTreeMap::new(),
        public_https: BTreeMap::new(),
        http_terminals: BTreeMap::new(),
        streaming_https: BTreeMap::from([("model".into(), grant)]),
    };
    let contract = PackagePrivacyContract {
        sha256: "cc".repeat(32),
        egress: EgressPermissions {
            https: BTreeMap::from([("model".into(), rule)]),
            ..Default::default()
        },
        dependency_digests: BTreeMap::new(),
    };
    EgressBroker::new(Arc::new(policy), digest, contract, None).with_http(BTreeMap::from([(
        "model".into(),
        ResolvedHttp {
            url,
            credential: credential.map(str::to_owned),
        },
    )]))
}

fn reject_legacy_operation() -> HostAbiFn {
    Arc::new(|_| {
        Box::pin(async { HostOperationResult::Error(deny("unexpected legacy operation")) })
    })
}

#[test]
fn wasm_https_stream_authentication_and_caller_scope() {
    // A child process owns the synthetic credential, so the parent test
    // runner never mutates its process-wide environment while tests run.
    if std::env::var_os(CHILD_ENV).is_none() {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "egress::wasm_https_stream_tests::wasm_https_stream_authentication_and_caller_scope",
            ])
            .env(CHILD_ENV, "1")
            .env(TOKEN_ENV, TOKEN)
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "isolated WASM HTTPS test failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let (first_event_seen, first_event_read) = oneshot::channel();
            let (fixture, server, _) =
                local_sse(Some("Bearer fixture-token"), Some(first_event_read)).await;
            let mut first_event_seen = Some(first_event_seen);
            let revocation = CancellationToken::new();
            // The signed alias is valid even when it exceeds 128 bytes.
            let alias = "a".repeat(129);
            let mut workload = scoped_workload(fixture, revocation.clone(), true, &alias).await;
            let bridge = reject_legacy_operation();
            let handle = dispatch(
                &mut workload,
                "test/https-stream-open-by-alias",
                alias.into_bytes(),
                2,
                &bridge,
            )
            .await
            .unwrap();
            let foreign_read = dispatch(
                &mut workload,
                "test/https-stream-read",
                read_payload(&handle, 0),
                3,
                &bridge,
            )
            .await;
            assert!(
                matches!(foreign_read, Err(WasmError::ExecutionFailed(_))),
                "unexpected foreign read: {foreign_read:?}"
            );
            let foreign_close = dispatch(
                &mut workload,
                "test/https-stream-close",
                handle.clone(),
                3,
                &bridge,
            )
            .await;
            assert!(
                matches!(foreign_close, Err(WasmError::ExecutionFailed(_))),
                "unexpected foreign close: {foreign_close:?}"
            );

            let mut cursor = 0;
            let mut received = Vec::new();
            let started = Instant::now();
            let deadline = started + Duration::from_secs(15);
            loop {
                assert!(Instant::now() < deadline, "stream did not finish");
                let batch = dispatch(
                    &mut workload,
                    "test/https-stream-read",
                    read_payload(&handle, cursor),
                    2,
                    &bridge,
                )
                .await
                .unwrap();
                let next = u64::from_le_bytes(batch[..8].try_into().unwrap());
                let finished = batch[8] == 1;
                if next != cursor {
                    let replay = dispatch(
                        &mut workload,
                        "test/https-stream-read",
                        read_payload(&handle, cursor),
                        2,
                        &bridge,
                    )
                    .await
                    .unwrap();
                    assert_eq!(batch, replay);
                    cursor = next;
                    received.extend_from_slice(&batch[9..]);
                    if received == FIRST_EVENT
                        && let Some(first_event_seen) = first_event_seen.take()
                    {
                        assert!(!finished);
                        first_event_seen.send(()).unwrap();
                    }
                } else {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                if finished {
                    break;
                }
            }
            assert!(first_event_seen.is_none());
            assert_eq!(received, b"data: first\n\ndata: second\n\n");
            assert!(started.elapsed() >= BETWEEN_EVENTS);
            revocation.cancel();
            assert!(matches!(
                dispatch(
                    &mut workload,
                    "test/https-stream-read",
                    read_payload(&handle, cursor),
                    2,
                    &bridge
                )
                .await,
                Err(WasmError::DispatchFailed(
                    ActrError::DeliveryUncertain { .. }
                ))
            ));
            dispatch(
                &mut workload,
                "test/https-stream-close",
                handle.clone(),
                2,
                &bridge,
            )
            .await
            .unwrap();
            assert!(matches!(
                dispatch(
                    &mut workload,
                    "test/https-stream-read",
                    read_payload(&handle, cursor),
                    2,
                    &bridge
                )
                .await,
                Err(WasmError::ExecutionFailed(_))
            ));
            server.await.unwrap();
        });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deployment_stream_delivers_incrementally_and_closes_upstream() {
    let host = reject_legacy_operation();
    for (credential, auth) in [
        (Some("instance-token"), Some("Bearer instance-token")),
        (None, None),
    ] {
        let (first, wait_for_first) = oneshot::channel();
        let (fixture, server, mut received) =
            local_sse(auth, credential.map(|_| wait_for_first)).await;
        let url = format!("https://localhost:{}/responses", fixture.address.port());
        let mut workload = instantiate(deployment_broker(url, credential), fixture).await;
        let handle = dispatch(
            &mut workload,
            "test/https-stream-open",
            b"request-body".to_vec(),
            2,
            &host,
        )
        .await
        .unwrap();
        assert!(matches!(
            received.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(
            dispatch(
                &mut workload,
                "test/https-stream-read",
                read_payload(&handle, 0),
                3,
                &host
            )
            .await
            .is_err()
        );
        let mut first = Some(first);
        let mut cursor = 0;
        let mut data = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            assert!(Instant::now() < deadline, "stream did not finish");
            let batch = dispatch(
                &mut workload,
                "test/https-stream-read",
                read_payload(&handle, cursor),
                2,
                &host,
            )
            .await
            .unwrap();
            if credential.is_none() {
                // Leave this response pending and verify close reaches the socket.
                tokio::time::timeout(Duration::from_secs(5), received)
                    .await
                    .unwrap()
                    .unwrap();
                break;
            }
            cursor = u64::from_le_bytes(batch[..8].try_into().unwrap());
            data.extend_from_slice(&batch[9..]);
            if data == FIRST_EVENT
                && let Some(first) = first.take()
            {
                assert_eq!(batch[8], 0);
                first.send(()).unwrap();
            }
            if batch[8] == 1 {
                assert_eq!(data, [FIRST_EVENT, SECOND_EVENT].concat());
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        dispatch(&mut workload, "test/https-stream-close", handle, 2, &host)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_the_first_read_reports_dispatched_post_as_uncertain() {
    let (fixture, server, request_received) = local_sse(None, None).await;
    let mut workload = scoped_workload(fixture, CancellationToken::new(), false, "model").await;
    let bridge: HostAbiFn = Arc::new(|operation| {
        assert!(matches!(operation, HostOperation::ScopedActrCall { .. }));
        // Hold the RPC open without submitting a second outbound operation.
        Box::pin(std::future::pending())
    });
    let handle = dispatch(
        &mut workload,
        "test/https-stream-open",
        b"request-body".to_vec(),
        2,
        &bridge,
    )
    .await
    .unwrap();

    let scope = RequestScope::root(5_000);
    let outcome = {
        let read = dispatch_with_scope(
            &mut workload,
            "test/https-stream-read-pending",
            read_payload(&handle, 0),
            2,
            &bridge,
            Some(scope.clone()),
        );
        tokio::pin!(read);
        tokio::select! {
            result = &mut read => panic!("first read RPC finished before cancellation: {result:?}"),
            received = tokio::time::timeout(Duration::from_secs(4), request_received) => {
                received.expect("upstream should receive the POST before cancellation").unwrap();
                scope.cancel(CancelReason::CallerDropped);
                read.await
            }
        }
    };
    let Err(WasmError::DispatchFailed(ActrError::DeliveryUncertain { operation_id, .. })) = outcome
    else {
        panic!("unexpected cancellation result: {outcome:?}");
    };
    assert!(uuid::Uuid::parse_str(&operation_id).is_ok());
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .expect("cancellation should close the upstream connection")
        .unwrap();
    assert!(matches!(
        dispatch(&mut workload, "test/https-stream-read", read_payload(&handle, 0), 2, &bridge)
            .await,
        Err(WasmError::DispatchFailed(ActrError::DeliveryUncertain { operation_id: id, .. }))
            if id == operation_id
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reply_writeback_preserves_stream_uncertainty_after_the_guest_returns() {
    assert_expired_stream_reply(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expiry_sweep_preserves_stream_uncertainty_for_waiters_and_retries() {
    assert_expired_stream_reply(true).await;
}

async fn assert_expired_stream_reply(sweep_wins: bool) {
    let (fixture, server, request_received) = local_sse(None, None).await;
    let mut workload = scoped_workload(fixture, CancellationToken::new(), false, "model").await;
    let bridge = reject_legacy_operation();
    let handle = dispatch(
        &mut workload,
        "test/https-stream-open",
        b"request-body".to_vec(),
        2,
        &bridge,
    )
    .await
    .unwrap();

    let scope = RequestScope::root(5_000);
    let returned = dispatch_with_scope(
        &mut workload,
        "test/https-stream-read",
        read_payload(&handle, 0),
        2,
        &bridge,
        Some(scope.clone()),
    )
    .await
    .expect("the Guest must return a successful first read");
    tokio::time::timeout(Duration::from_secs(4), request_received)
        .await
        .expect("the upstream must receive the POST before reply writeback")
        .unwrap();

    let key = DedupKey::test_request("fixture-test/https-stream-read-2");
    let dedup = Arc::new(tokio::sync::Mutex::new(DedupState::new()));
    let mut pending_writeback = dedup.lock().await;
    assert!(matches!(
        pending_writeback.check_or_mark(&key),
        DedupOutcome::Fresh
    ));
    let DedupOutcome::InFlight(mut waiter) = pending_writeback.check_or_mark(&key) else {
        panic!("a duplicate arriving before writeback must wait");
    };
    let outstanding = Arc::new(OutstandingReplies::new());
    let attempt = outstanding.allocate_attempt_id();
    let transport = Arc::new(HostTransport::new());
    let (deliver, _) = ReplyDeliver::new(
        None,
        None,
        dedup.clone(),
        outstanding.clone(),
        attempt,
        key.clone(),
        None,
        None,
        None,
        Vec::new(),
        None,
        ReplySink::Inproc {
            response_tx: transport.clone(),
            span: tracing::Span::none(),
        },
        true,
        Some(scope.clone()),
    );
    let deliver = Arc::new(deliver);
    outstanding
        .register_with_deliver(key.clone(), attempt, deliver.clone(), None)
        .await;
    if sweep_wins {
        let expired = outstanding
            .sweep_expired(Duration::ZERO, actr_framework::ReplyDeadline::now())
            .await;
        assert!(
            expired.is_empty(),
            "the expiry writer owns dedup completion"
        );
    } else {
        deliver.deliver(ReplyOutcome {
            request_id: key.request_id.clone(),
            result: Ok(returned.into()),
            emit_response: true,
        });
        scope.cancel(CancelReason::DeadlineExpired);
    }
    drop(pending_writeback);

    let reply = tokio::time::timeout(Duration::from_secs(3), transport.recv_reliable_raw())
        .await
        .expect("the reply must be sent")
        .unwrap();
    let DedupOutcome::Duplicate(Err(ActrError::DeliveryUncertain { operation_id, .. })) =
        dedup.lock().await.check_or_mark(&key)
    else {
        panic!("the dedup entry must retain DeliveryUncertain");
    };
    let error = reply.error.expect("the wire reply must be an error");
    assert_eq!(error.code, 10012);
    assert!(uuid::Uuid::parse_str(&operation_id).is_ok());
    assert!(error.message.contains(&operation_id));
    waiter.changed().await.unwrap();
    assert!(matches!(
        waiter.borrow().as_ref(),
        Some(Err(ActrError::DeliveryUncertain { operation_id: waited, .. }))
            if waited == &operation_id
    ));
    assert_eq!(outstanding.len(), 0);
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .expect("expired reply writeback must close the upstream connection")
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn store_rebuild_preserves_the_other_callers_dispatched_stream_outcome() {
    let (fixture, server, request_received) = local_sse(None, None).await;
    let mut workload = scoped_workload(fixture, CancellationToken::new(), false, "model").await;
    let bridge = reject_legacy_operation();
    let lifecycle = InvocationContext {
        self_id: ActrId {
            realm: "test@example.org".into(),
            serial_number: 1,
        },
        caller_id: None,
        request_id: "test:start".into(),
    };
    let lifecycle_bridge: HostAbiFn = Arc::new(|_| Box::pin(async { HostOperationResult::Done }));
    workload
        .call_on_start(lifecycle.clone(), &lifecycle_bridge)
        .await
        .unwrap();
    workload
        .call_on_ready(lifecycle, &lifecycle_bridge)
        .await
        .unwrap();
    let handle = dispatch(
        &mut workload,
        "test/https-stream-open",
        b"request-body".to_vec(),
        2,
        &bridge,
    )
    .await
    .unwrap();
    dispatch(
        &mut workload,
        "test/https-stream-read",
        read_payload(&handle, 0),
        2,
        &bridge,
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(4), request_received)
        .await
        .expect("the first caller's POST must reach the upstream before the rebuild")
        .unwrap();

    let scope = RequestScope::root(5_000);
    let cancel = scope.clone();
    let pending: HostAbiFn = Arc::new(move |operation| {
        assert!(matches!(operation, HostOperation::ScopedActrCall { .. }));
        cancel.cancel(CancelReason::CallerDropped);
        Box::pin(std::future::pending())
    });
    assert!(matches!(
        dispatch_with_scope(
            &mut workload,
            "test/https-stream-barrier",
            Vec::new(),
            3,
            &pending,
            Some(scope),
        )
        .await,
        Err(WasmError::RequestScopeEnded)
    ));
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .expect("the old Store must close its upstream connection")
        .unwrap();

    assert_eq!(
        dispatch(&mut workload, "test/stateful", Vec::new(), 3, &bridge)
            .await
            .unwrap(),
        0u32.to_le_bytes()
    );
    assert!(matches!(
        dispatch(
            &mut workload,
            "test/https-stream-read",
            read_payload(&handle, 0),
            3,
            &bridge
        )
        .await,
        Err(WasmError::ExecutionFailed(_))
    ));
    let result = dispatch(
        &mut workload,
        "test/https-stream-read",
        read_payload(&handle, 0),
        2,
        &bridge,
    )
    .await;
    let Err(WasmError::DispatchFailed(ActrError::DeliveryUncertain { operation_id, .. })) = result
    else {
        panic!("the original caller must recover the POST operation ID: {result:?}");
    };
    assert!(uuid::Uuid::parse_str(&operation_id).is_ok());
    assert!(matches!(
        dispatch(&mut workload, "test/https-stream-read", read_payload(&handle, 0), 2, &bridge)
            .await,
        Err(WasmError::DispatchFailed(ActrError::DeliveryUncertain { operation_id: replayed, .. }))
            if replayed == operation_id
    ));
    dispatch(
        &mut workload,
        "test/https-stream-close",
        handle.clone(),
        2,
        &bridge,
    )
    .await
    .unwrap();
    assert!(matches!(
        dispatch(
            &mut workload,
            "test/https-stream-read",
            read_payload(&handle, 0),
            2,
            &bridge
        )
        .await,
        Err(WasmError::ExecutionFailed(_))
    ));
}
