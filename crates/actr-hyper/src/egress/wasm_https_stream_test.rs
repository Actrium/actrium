//! Exercise the WASM SDK, scoped Host imports, and a local TLS SSE endpoint.

use super::*;
use std::process::Command;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::config::WasmRuntimeLimits;
use crate::wasm::{WasmError, WasmHost, WasmWorkloadV2};
use actr_protocol::{Direction, RpcEnvelope, prost::Message};

const TOKEN_ENV: &str = "ACTR_WASM_HTTPS_TEST_TOKEN";
const CHILD_ENV: &str = "ACTR_WASM_HTTPS_TEST_CHILD";
const TOKEN: &str = "fixture-token";

struct Policy {
    url: String,
    revocation: CancellationToken,
}

impl EgressPolicy for Policy {
    fn authorize(&self, request: EgressRequest<'_>) -> ActrResult<EgressPermit> {
        match request.operation {
            EgressOperation::Https {
                url,
                method: "POST",
                streaming: true,
                ..
            } if request.alias == "model"
                && url == self.url
                && request.data_classes == ["private"] => {}
            _ => return Err(deny("fixture rejected egress")),
        }
        Ok(EgressPermit {
            expires_at: Instant::now() + Duration::from_secs(30),
            revocation: self.revocation.clone(),
            target: None,
        })
    }

    fn https_stream_bearer_env(&self, _: EgressRequest<'_>) -> ActrResult<Option<String>> {
        Ok(Some(TOKEN_ENV.into()))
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

async fn local_sse() -> (HttpsFixture, tokio::task::JoinHandle<()>) {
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
                    authorization = Some(value.trim().to_owned());
                }
            }
        }
        assert_eq!(authorization.as_deref(), Some("Bearer fixture-token"));
        let mut body = vec![0; content_length.unwrap()];
        reader.read_exact(&mut body).await.unwrap();
        assert_eq!(body, b"request-body");
        let response = b"data: first\n\ndata: second\n\n";
        reader.get_mut().write_all(format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            response.len()
        ).as_bytes()).await.unwrap();
        reader.get_mut().write_all(response).await.unwrap();
        reader.get_mut().shutdown().await.unwrap();
    });
    (HttpsFixture { address, root }, server)
}

async fn dispatch(
    workload: &mut WasmWorkloadV2,
    route: &str,
    payload: Vec<u8>,
    caller: u64,
    bridge: &HostAbiFn,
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
        .handle(&envelope.encode_to_vec(), invocation, bridge)
        .await
}

fn read_payload(handle: &[u8], cursor: u64) -> Vec<u8> {
    [cursor.to_le_bytes().as_slice(), handle].concat()
}

#[test]
fn wasm_https_stream_authentication_and_caller_scope() {
    // A child process owns the synthetic credential, so the parent test
    // runner never mutates its process-wide environment while tests run.
    if std::env::var_os(CHILD_ENV).is_none() {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "egress::wasm_https_stream_test::wasm_https_stream_authentication_and_caller_scope",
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
            let (fixture, server) = local_sse().await;
            let url = format!("https://localhost:{}/responses", fixture.address.port());
            let contract = PackagePrivacyContract {
                sha256: "cc".repeat(32),
                egress: EgressPermissions {
                    https: BTreeMap::from([(
                        "model".into(),
                        HttpsPermission {
                            url: url.clone(),
                            method: "POST".into(),
                            required: true,
                            data_classes: vec!["private".into()],
                            streaming: true,
                            bearer: true,
                        },
                    )]),
                    ..Default::default()
                },
                dependency_digests: BTreeMap::new(),
            };
            let revocation = CancellationToken::new();
            let mut broker = EgressBroker::new(
                Arc::new(Policy {
                    url,
                    revocation: revocation.clone(),
                }),
                "bb".repeat(32),
                contract,
                None,
            );
            broker.https_fixture = Some(fixture);
            let host = WasmHost::compile_with_limits(
                include_bytes!(env!("ACTR_WASM_FIXTURE")),
                &WasmRuntimeLimits::default(),
            )
            .unwrap();
            let mut workload = host
                .instantiate_scoped(None, Some(Arc::new(broker)))
                .await
                .unwrap();
            let bridge: HostAbiFn = Arc::new(|_| {
                Box::pin(async { HostOperationResult::Error(deny("unexpected legacy operation")) })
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
            let deadline = Instant::now() + Duration::from_secs(10);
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
                } else {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                if finished {
                    break;
                }
            }
            assert_eq!(received, b"data: first\n\ndata: second\n\n");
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
