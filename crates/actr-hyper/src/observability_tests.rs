use super::*;
use actr_config::ObservabilityConfig;

fn cfg() -> ObservabilityConfig {
    ObservabilityConfig {
        filter_level: "info".into(),
        tracing_enabled: false,
        tracing_endpoint: String::new(),
        tracing_service_name: "actr-test".into(),
        logs_enabled: false,
        ca_cert_path: None,
        enforce_public_destination: false,
    }
}

#[test]
fn init_observability_returns_guard() {
    // Global subscriber init is best-effort (try_init errors are swallowed),
    // so this returns Ok whether or not a subscriber was already installed.
    let guard = init_observability(&cfg()).unwrap();
    let _ = guard; // drop runs without panic
}

#[test]
fn init_with_default_layer() {
    let _guard =
        init_observability_with_layer(&cfg(), None::<BoxedLayer<tracing_subscriber::Registry>>)
            .unwrap();
}

#[test]
fn init_with_custom_platform_layer() {
    // A plain fmt layer stands in for a platform-specific layer (android/oslog).
    let layer = fmt::layer();
    let _guard = init_observability_with_layer(&cfg(), Some(layer)).unwrap();
}

#[test]
fn default_fmt_layer_builds_without_panic() {
    // Exercises the cfg!(unix/mobile) branch and writer configuration.
    let _layer = create_default_fmt_layer::<tracing_subscriber::Registry>();
}

#[test]
fn observability_guard_default_constructs() {
    // Without the opentelemetry feature the guard holds no provider; drop is a no-op.
    let guard = ObservabilityGuard::default();
    drop(guard);
}

#[test]
fn env_filter_falls_back_on_invalid_level() {
    // An unparseable configured level must not panic — EnvFilter falls back to "info".
    let bad = ObservabilityConfig {
        filter_level: "not-a-real-level!!!".into(),
        ..cfg()
    };
    let _guard = init_observability(&bad).unwrap();
}

#[cfg(feature = "opentelemetry")]
#[test]
fn resolve_otlp_endpoint_selects_expected_transport_and_base_url() {
    // Default / legacy gRPC endpoints remain gRPC.
    assert_eq!(
        resolve_otlp_endpoint("http://localhost:4317", false),
        ResolvedOtlpEndpoint {
            transport: OtlpTransport::Grpc,
            base_url: "http://localhost:4317".into(),
        }
    );
    assert_eq!(
        resolve_otlp_endpoint("http://203.0.113.10:4316", true),
        ResolvedOtlpEndpoint {
            transport: OtlpTransport::Grpc,
            base_url: "https://203.0.113.10:4316".into(),
        }
    );

    // Explicit otlp+https:// and otlp+http:// schemes select OTLP HTTP.
    assert_eq!(
        resolve_otlp_endpoint("otlp+https://obs-otlp.example.com", false),
        ResolvedOtlpEndpoint {
            transport: OtlpTransport::Http,
            base_url: "https://obs-otlp.example.com".into(),
        }
    );
    assert_eq!(
        resolve_otlp_endpoint("otlp+http://localhost:4318", false),
        ResolvedOtlpEndpoint {
            transport: OtlpTransport::Http,
            base_url: "http://localhost:4318".into(),
        }
    );
    assert_eq!(
        resolve_otlp_endpoint("otlp+http://collector.internal:4318", true),
        ResolvedOtlpEndpoint {
            transport: OtlpTransport::Http,
            base_url: "https://collector.internal:4318".into(),
        }
    );

    // Standard port 4318 or signal path suffix auto-selects OTLP HTTP.
    assert_eq!(
        resolve_otlp_endpoint("http://localhost:4318", false),
        ResolvedOtlpEndpoint {
            transport: OtlpTransport::Http,
            base_url: "http://localhost:4318".into(),
        }
    );
    assert_eq!(
        resolve_otlp_endpoint("https://obs-otlp.example.com/v1/traces", false),
        ResolvedOtlpEndpoint {
            transport: OtlpTransport::Http,
            base_url: "https://obs-otlp.example.com".into(),
        }
    );
    assert_eq!(
        resolve_otlp_endpoint("https://obs-otlp.example.com/v1/logs/", false),
        ResolvedOtlpEndpoint {
            transport: OtlpTransport::Http,
            base_url: "https://obs-otlp.example.com".into(),
        }
    );

    // Signal URL builder appends /v1/traces and /v1/logs cleanly.
    assert_eq!(
        http_signal_endpoint("https://obs-otlp.example.com", "/v1/traces"),
        "https://obs-otlp.example.com/v1/traces"
    );
    assert_eq!(
        http_signal_endpoint("https://obs-otlp.example.com/", "/v1/logs"),
        "https://obs-otlp.example.com/v1/logs"
    );
}

#[cfg(feature = "opentelemetry")]
#[tokio::test]
async fn build_otlp_http_providers_succeed_without_ca_cert() {
    let http_cfg = ObservabilityConfig {
        tracing_enabled: true,
        logs_enabled: true,
        tracing_endpoint: "otlp+https://obs-otlp.example.com".into(),
        ..cfg()
    };

    let tracer = build_otel_provider(&http_cfg).expect("OTLP HTTP tracer provider builds");
    let logger = build_logs_provider(&http_cfg).expect("OTLP HTTP logger provider builds");
    let _ = tracer.shutdown();
    let _ = logger.shutdown();
}

#[cfg(feature = "opentelemetry")]
#[tokio::test]
async fn scoped_otel_sessions_isolate_tabs_and_inject_w3c_traceparent() {
    use opentelemetry_sdk::error::OTelSdkResult;
    use opentelemetry_sdk::trace::{SpanData, SpanExporter};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default, Debug)]
    struct CapturingSpanExporter {
        spans: Arc<Mutex<Vec<SpanData>>>,
    }

    impl SpanExporter for CapturingSpanExporter {
        async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
            self.spans.lock().unwrap().extend(batch);
            Ok(())
        }
    }

    // Build an isolated local subscriber with the exact scoped OTel layers so
    // this test is deterministic even if another test initialized a global subscriber.
    ensure_text_map_propagator();
    let otel_trace_layer = tracing_opentelemetry::layer()
        .with_tracer(ScopedDispatchTracer)
        .with_filter(ScopedActiveFilter);
    let subscriber = tracing_subscriber::registry()
        .with(ScopedSessionInheritanceLayer)
        .with(otel_trace_layer)
        .with(ScopedLogsRouterLayer);
    let dispatch = tracing::Dispatch::new(subscriber);

    // Tab 1: observability disabled -> returns None and exports nothing.
    let disabled_session = register_otel_session(&cfg()).unwrap();
    assert!(disabled_session.is_none());

    // Tab 2 & Tab 3: distinct collectors in the same process.
    let exporter_b = CapturingSpanExporter::default();
    let provider_b = SdkTracerProvider::builder()
        .with_simple_exporter(exporter_b.clone())
        .build();
    let enabled_cfg = ObservabilityConfig {
        tracing_enabled: true,
        tracing_endpoint: "otlp+https://collector-b.example.com".into(),
        tracing_service_name: "actrium-client-b".into(),
        ..cfg()
    };
    let session_b =
        register_otel_session_with_providers(&enabled_cfg, Some(provider_b), None, None);

    let exporter_c = CapturingSpanExporter::default();
    let provider_c = SdkTracerProvider::builder()
        .with_simple_exporter(exporter_c.clone())
        .build();
    let session_c = register_otel_session_with_providers(
        &ObservabilityConfig {
            tracing_service_name: "actrium-client-c".into(),
            ..enabled_cfg.clone()
        },
        Some(provider_c),
        None,
        None,
    );

    // Unscoped / Tab 1 disabled RPC injects no traceparent and exports to neither collector.
    tracing::dispatcher::with_default(&dispatch, || {
        scope_otel_session_sync(disabled_session.as_ref(), || {
            let span = tracing::info_span!("tab1_disabled_rpc");
            let _enter = span.enter();
            let mut env = actr_protocol::RpcEnvelope {
                route_key: "demo.Echo".into(),
                request_id: "req-1".into(),
                timeout_ms: 1000,
                ..Default::default()
            };
            crate::wire::webrtc::trace::inject_span_context_to_rpc(&span, &mut env);
            assert!(env.traceparent.is_none());
        });
    });
    assert!(exporter_b.spans.lock().unwrap().is_empty());
    assert!(exporter_c.spans.lock().unwrap().is_empty());

    // Tab 2 scoped RPC exports only to Collector B and injects a valid W3C traceparent.
    let mut tab2_traceparent = None;
    tracing::dispatcher::with_default(&dispatch, || {
        session_b.scope_sync(|| {
            let span = tracing::info_span!("tab2_traced_rpc");
            let _enter = span.enter();
            let mut env = actr_protocol::RpcEnvelope {
                route_key: "demo.Echo".into(),
                request_id: "req-2".into(),
                timeout_ms: 1000,
                ..Default::default()
            };
            crate::wire::webrtc::trace::inject_span_context_to_rpc(&span, &mut env);
            tab2_traceparent = env.traceparent;
        });
    });
    let traceparent = tab2_traceparent.expect("Tab 2 must inject W3C traceparent");
    assert!(traceparent.starts_with("00-"), "{traceparent}");
    {
        let spans_b = exporter_b.spans.lock().unwrap();
        assert_eq!(spans_b.len(), 1);
        assert_eq!(spans_b[0].name, "tab2_traced_rpc");
        let trace_id_hex = spans_b[0].span_context.trace_id().to_string();
        assert!(
            traceparent.contains(&trace_id_hex),
            "traceparent {traceparent} should embed exported trace_id {trace_id_hex}"
        );
    }
    assert!(exporter_c.spans.lock().unwrap().is_empty());

    // Closing Tab 2 drops session_b without disturbing Tab 3.
    drop(session_b);
    tracing::dispatcher::with_default(&dispatch, || {
        session_c.scope_sync(|| {
            let span = tracing::info_span!("tab3_traced_rpc");
            let _enter = span.enter();
        });
    });
    assert_eq!(exporter_b.spans.lock().unwrap().len(), 1);
    {
        let spans_c = exporter_c.spans.lock().unwrap();
        assert_eq!(spans_c.len(), 1);
        assert_eq!(spans_c[0].name, "tab3_traced_rpc");
    }
    drop(session_c);
}

#[cfg(feature = "opentelemetry")]
#[tokio::test]
async fn explicit_otel_session_shutdown_finalizes_even_with_retained_clones() {
    use opentelemetry_sdk::error::OTelSdkResult;
    use opentelemetry_sdk::trace::{SpanData, SpanExporter};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    #[derive(Clone, Default, Debug)]
    struct TrackingSpanExporter {
        spans: Arc<Mutex<Vec<SpanData>>>,
        shutdown_called: Arc<AtomicBool>,
    }

    impl SpanExporter for TrackingSpanExporter {
        async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
            self.spans.lock().unwrap().extend(batch);
            Ok(())
        }

        fn shutdown_with_timeout(&self, _timeout: std::time::Duration) -> OTelSdkResult {
            self.shutdown_called.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    ensure_text_map_propagator();
    let otel_trace_layer = tracing_opentelemetry::layer()
        .with_tracer(ScopedDispatchTracer)
        .with_filter(ScopedActiveFilter);
    let subscriber = tracing_subscriber::registry()
        .with(ScopedSessionInheritanceLayer)
        .with(otel_trace_layer)
        .with(ScopedLogsRouterLayer);
    let dispatch = tracing::Dispatch::new(subscriber);

    let exporter = TrackingSpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let session_cfg = ObservabilityConfig {
        tracing_enabled: true,
        tracing_endpoint: "otlp+https://collector.example.com".into(),
        tracing_service_name: "actrium-shutdown-test".into(),
        ..cfg()
    };
    let primary_guard =
        register_otel_session_with_providers(&session_cfg, Some(provider), None, None);
    let retained_node_clone = primary_guard.clone();
    let retained_peer_session_clone = primary_guard.clone();
    assert!(primary_guard.is_active());

    tracing::dispatcher::with_default(&dispatch, || {
        primary_guard.scope_sync(|| {
            let span = tracing::info_span!("before_shutdown_span");
            let _enter = span.enter();
        });
    });
    assert_eq!(exporter.spans.lock().unwrap().len(), 1);

    // Explicit shutdown finalizes the exporter immediately even though two foreign clones remain.
    primary_guard.shutdown();
    assert!(
        exporter.shutdown_called.load(Ordering::SeqCst),
        "explicit session shutdown must finalize the provider before foreign clones drop"
    );
    assert!(!primary_guard.is_active());
    assert!(!retained_node_clone.is_active());
    assert!(!retained_peer_session_clone.is_active());

    tracing::dispatcher::with_default(&dispatch, || {
        retained_peer_session_clone.scope_sync(|| {
            let span = tracing::info_span!("after_shutdown_span");
            let _enter = span.enter();
        });
    });
    assert_eq!(
        exporter.spans.lock().unwrap().len(),
        1,
        "retained clones must not export spans after explicit session shutdown"
    );

    // Subsequent shutdowns and final drops are idempotent no-ops.
    retained_node_clone.shutdown();
    drop(retained_peer_session_clone);
    drop(retained_node_clone);
    drop(primary_guard);
}

#[cfg(feature = "opentelemetry")]
#[tokio::test]
async fn profile_exporter_enforces_https_public_dns_and_no_redirects_while_preserving_operator_config()
 {
    use opentelemetry_http::HttpClient as _;
    use opentelemetry_sdk::trace::{SpanData, SpanExporter as _};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // 1. Up-front Profile policy rejects plaintext schemes, private/reserved hosts, and custom CA certs.
    for rejected in [
        "http://otel.example.com:4317",
        "otlp+http://otel.example.com:4318",
        "otlp+grpc://otel.example.com:4317",
        "https://localhost:4317",
        "https://collector.local:4318",
        "https://127.0.0.1:4317",
        "https://10.0.0.5:4317",
        "https://user:pass@otel.example.com",
    ] {
        let profile_cfg = ObservabilityConfig {
            tracing_enabled: true,
            tracing_endpoint: rejected.into(),
            enforce_public_destination: true,
            ..cfg()
        };
        assert!(
            register_otel_session(&profile_cfg).is_err(),
            "Profile-provided exporter must reject {rejected}"
        );
    }

    let custom_ca_profile_cfg = ObservabilityConfig {
        tracing_enabled: true,
        tracing_endpoint: "otlp+https://otel.example.com".into(),
        ca_cert_path: Some(std::path::PathBuf::from("/tmp/nonexistent-ca.pem")),
        enforce_public_destination: true,
        ..cfg()
    };
    assert!(
        register_otel_session(&custom_ca_profile_cfg).is_err(),
        "Profile-provided exporter must not accept a custom ca_cert_path"
    );

    // Operator-authored config (`enforce_public_destination: false`) continues to allow
    // plaintext localhost / internal collectors unchanged.
    for operator_endpoint in ["http://localhost:4317", "otlp+http://127.0.0.1:4318"] {
        let operator_cfg = ObservabilityConfig {
            tracing_enabled: true,
            tracing_endpoint: operator_endpoint.into(),
            enforce_public_destination: false,
            ..cfg()
        };
        let session = register_otel_session(&operator_cfg)
            .expect("operator config should still build plaintext/local exporters")
            .expect("session enabled");
        session.shutdown();
    }

    // 2. Connection-time DNS enforcement for OTLP/HTTP: a hostname resolving to loopback
    // (or mixed public + private records) must fail BEFORE opening a TCP connection.
    let trap_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let trap_addr = trap_listener.local_addr().unwrap();
    let trap_hits = Arc::new(AtomicUsize::new(0));
    let trap_hits_task = Arc::clone(&trap_hits);
    let trap_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = trap_listener.accept().await {
            trap_hits_task.fetch_add(1, Ordering::SeqCst);
            let _ = stream.shutdown().await;
        }
    });

    let rebind_opts = TestPublicClientOptions {
        dns_override: Some(Arc::new(move |host, port| {
            assert_eq!(host, "rebind.otel.example.test");
            let effective_port = if port == 0 { trap_addr.port() } else { port };
            Ok(vec![SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
                effective_port,
            )])
        })),
        ..Default::default()
    };

    let profile_http_cfg = ObservabilityConfig {
        tracing_enabled: true,
        tracing_endpoint: format!("otlp+https://rebind.otel.example.test:{}", trap_addr.port()),
        enforce_public_destination: true,
        ..cfg()
    };
    let http_client = build_http_client_inner(&profile_http_cfg, Some(&rebind_opts))
        .expect("lazy HTTP client builds");
    let http_req = opentelemetry_http::Request::builder()
        .method("POST")
        .uri(format!(
            "https://rebind.otel.example.test:{}/v1/traces",
            trap_addr.port()
        ))
        .header("content-type", "application/x-protobuf")
        .body(opentelemetry_http::Bytes::from_static(b"otlp"))
        .unwrap();
    let http_err = http_client
        .send_bytes(http_req)
        .await
        .expect_err("DNS resolution to loopback must fail at connection time");
    assert!(
        trap_hits.load(Ordering::SeqCst) == 0,
        "OTLP/HTTP client connected to forbidden DNS address ({http_err})"
    );

    // 3. Connection-time DNS enforcement for OTLP/gRPC (tonic channel): a hostname resolving
    // to a mixed public + loopback record set must also fail closed without connecting.
    let grpc_rebind_opts = TestPublicClientOptions {
        dns_override: Some(Arc::new(move |host, port| {
            assert_eq!(host, "rebind-grpc.otel.example.test");
            Ok(vec![SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
                port,
            )])
        })),
        ..Default::default()
    };
    let channel = build_public_tonic_channel(
        &format!("https://rebind-grpc.otel.example.test:{}", trap_addr.port()),
        Some(&grpc_rebind_opts),
    )
    .expect("lazy tonic channel builds");
    let grpc_exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_tonic()
        .with_channel(channel)
        .build()
        .expect("tonic span exporter builds");
    // Trigger an actual export on the tonic channel using a dummy SpanData batch via a provider.
    let dummy_spans: Vec<SpanData> = {
        #[derive(Clone, Default, Debug)]
        struct CaptureOne(Arc<std::sync::Mutex<Vec<SpanData>>>);
        impl opentelemetry_sdk::trace::SpanExporter for CaptureOne {
            async fn export(
                &self,
                batch: Vec<SpanData>,
            ) -> opentelemetry_sdk::error::OTelSdkResult {
                self.0.lock().unwrap().extend(batch);
                Ok(())
            }
        }
        let cap = CaptureOne::default();
        let p = SdkTracerProvider::builder()
            .with_simple_exporter(cap.clone())
            .build();
        let tracer = p.tracer("seed");
        {
            use opentelemetry::trace::Tracer as _;
            let mut span = tracer.start("probe");
            opentelemetry::trace::Span::end(&mut span);
        }
        let _ = p.shutdown();
        cap.0.lock().unwrap().clone()
    };
    let grpc_res = grpc_exporter.export(dummy_spans).await;
    assert!(
        grpc_res.is_err(),
        "OTLP/gRPC export to DNS-rebound loopback address must fail"
    );
    let _ = grpc_exporter.shutdown();
    assert_eq!(
        trap_hits.load(Ordering::SeqCst),
        0,
        "OTLP/gRPC client must reject forbidden DNS addresses before TCP connect"
    );

    // 4. Connection-time HTTP redirect enforcement: a TLS collector returning 307 Redirect
    // (to loopback or another host) must NOT be followed and must return an error.
    let redirect_target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirect_target_addr = redirect_target.local_addr().unwrap();
    let redirect_hits = Arc::new(AtomicUsize::new(0));
    let redirect_hits_task = Arc::clone(&redirect_hits);
    let redirect_target_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = redirect_target.accept().await {
            redirect_hits_task.fetch_add(1, Ordering::SeqCst);
            let _ = stream.shutdown().await;
        }
    });

    let certified =
        rcgen::generate_simple_self_signed(vec!["collector.otel.example.test".to_string()])
            .expect("generate self-signed test cert");
    let cert_pem = certified.cert.pem().into_bytes();
    let cert_der = rustls_pki_types::CertificateDer::from(certified.cert.der().to_vec());
    let key_der =
        rustls_pki_types::PrivateKeyDer::Pkcs8(certified.signing_key.serialize_der().into());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_tls_cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .unwrap();
    let tls_acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_tls_cfg));
    let tls_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tls_addr = tls_listener.local_addr().unwrap();

    let tls_server_task = tokio::spawn(async move {
        // First request -> 307 Temporary Redirect to internal target.
        // Second request -> 200 OK.
        for idx in 0..2 {
            let (tcp, _) = tls_listener.accept().await.unwrap();
            let mut tls = tls_acceptor.accept(tcp).await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = tls.read(&mut buf).await.unwrap();
            let reply = if idx == 0 {
                format!(
                    "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:{}/v1/traces\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    redirect_target_addr.port()
                )
            } else {
                "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
            };
            tls.write_all(reply.as_bytes()).await.unwrap();
            let _ = tls.shutdown().await;
        }
    });

    let tls_fixture_opts = TestPublicClientOptions {
        dns_override: Some(Arc::new(move |host, _port| {
            if host == "collector.otel.example.test" {
                Ok(vec![tls_addr])
            } else {
                Ok(vec![redirect_target_addr])
            }
        })),
        allowed_fixture: Some(("collector.otel.example.test".to_string(), tls_addr)),
        extra_root_pem: Some(cert_pem),
        ..Default::default()
    };
    let redirect_cfg = ObservabilityConfig {
        tracing_enabled: true,
        tracing_endpoint: format!(
            "otlp+https://collector.otel.example.test:{}",
            tls_addr.port()
        ),
        enforce_public_destination: true,
        ..cfg()
    };
    let redirect_client = build_http_client_inner(&redirect_cfg, Some(&tls_fixture_opts))
        .expect("build TLS OTLP HTTP client");
    let make_req = || {
        opentelemetry_http::Request::builder()
            .method("POST")
            .uri(format!(
                "https://collector.otel.example.test:{}/v1/traces",
                tls_addr.port()
            ))
            .header("content-type", "application/x-protobuf")
            .body(opentelemetry_http::Bytes::from_static(b"otlp"))
            .unwrap()
    };

    let redirect_res = redirect_client.send_bytes(make_req()).await;
    assert!(
        redirect_res.is_err(),
        "307 HTTP redirect must be rejected for Profile-provided OTLP exporters"
    );
    assert_eq!(
        redirect_hits.load(Ordering::SeqCst),
        0,
        "OTLP HTTP client must never follow redirects"
    );

    let ok_res = redirect_client
        .send_bytes(make_req())
        .await
        .expect("direct 200 OK HTTPS export succeeds");
    assert_eq!(ok_res.status().as_u16(), 200);

    tls_server_task.await.unwrap();
    trap_task.abort();
    redirect_target_task.abort();
}

#[cfg(all(feature = "opentelemetry", feature = "test-utils"))]
#[test]
fn two_running_nodes_propagate_otel_scope_across_guest_receive_and_mailbox_loops() {
    use crate::Node;
    use actr_framework::{Bytes as FrameworkBytes, Dest, MessageDispatcher, Workload};
    use actr_mock_loran::MockLoranServer;
    use opentelemetry_sdk::error::OTelSdkResult;
    use opentelemetry_sdk::logs::{LogBatch, LogExporter, SdkLoggerProvider};
    use opentelemetry_sdk::trace::{SpanData, SpanExporter};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default, Debug)]
    struct CapturingSpanExporter {
        spans: Arc<Mutex<Vec<SpanData>>>,
    }

    impl SpanExporter for CapturingSpanExporter {
        async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
            self.spans.lock().unwrap().extend(batch);
            Ok(())
        }
    }

    #[derive(Clone, Default, Debug)]
    struct CapturingLogExporter {
        messages: Arc<Mutex<Vec<String>>>,
    }

    impl LogExporter for CapturingLogExporter {
        async fn export(&self, batch: LogBatch<'_>) -> OTelSdkResult {
            let mut out = self.messages.lock().unwrap();
            for (record, _) in batch.iter() {
                if let Some(body) = record.body() {
                    out.push(format!("{body:?}"));
                }
            }
            Ok(())
        }
    }

    #[derive(Clone)]
    struct TaggedEchoWorkload {
        label: &'static str,
    }

    struct TaggedEchoDispatcher;

    #[async_trait::async_trait]
    impl MessageDispatcher for TaggedEchoDispatcher {
        type Workload = TaggedEchoWorkload;

        async fn dispatch<C: actr_framework::Context>(
            workload: &Self::Workload,
            envelope: actr_protocol::RpcEnvelope,
            _ctx: &C,
        ) -> actr_protocol::ActrResult<FrameworkBytes> {
            let span = tracing::info_span!(
                "test_workload.dispatch",
                workload_node = workload.label,
                route = %envelope.route_key
            );
            let _entered = span.enter();
            tracing::info!("background_dispatch_log:{}", workload.label);
            Ok(FrameworkBytes::from(format!(
                "{}:{}",
                workload.label, envelope.route_key
            )))
        }
    }

    impl Workload for TaggedEchoWorkload {
        type Dispatcher = TaggedEchoDispatcher;
    }

    // Install an isolated scoped-OTel subscriber on every worker thread of a
    // dedicated multi-thread runtime so task-hopping across spawned loops is
    // genuinely exercised regardless of global subscriber initialization order.
    ensure_text_map_propagator();
    let otel_trace_layer = tracing_opentelemetry::layer()
        .with_tracer(ScopedDispatchTracer)
        .with_filter(ScopedActiveFilter);
    let subscriber = tracing_subscriber::registry()
        .with(ScopedSessionInheritanceLayer)
        .with(otel_trace_layer)
        .with(ScopedLogsRouterLayer);
    let dispatch = tracing::Dispatch::new(subscriber);
    let worker_dispatch = dispatch.clone();

    crate::wire::ensure_tls_provider();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .on_thread_start(move || {
            let guard = tracing::dispatcher::set_default(&worker_dispatch);
            std::mem::forget(guard);
        })
        .build()
        .expect("build multi-thread test runtime");

    tracing::dispatcher::with_default(&dispatch, || {
        rt.block_on(async {
            let mut loran = MockLoranServer::start().await.expect("start mock loran");
            let dir_a = tempfile::tempdir().unwrap();
            let dir_b = tempfile::tempdir().unwrap();

            let write_node_cfg = |dir: &std::path::Path, name: &str| -> std::path::PathBuf {
                let path = dir.join("actr.toml");
                let data_dir = dir.join("hyper").display().to_string().replace('\\', "/");
                std::fs::write(
                    &path,
                    format!(
                        "edition = 1\n\
                         [signaling]\n\
                         url = \"{}\"\n\
                         [issuer_endpoint]\n\
                         url = \"{}/issuer\"\n\
                         [deployment]\n\
                         realm = \"otel-two-nodes@example.com\"\n\
                         [hyper]\n\
                         data_dir = \"{}\"\n\
                         [hyper.trust]\n\
                         kind = \"dev_only\"\n\
                         [[acl.rules]]\n\
                         permission = \"allow\"\n\
                         type = \"acme/NodeA@1.0.0\"\n\
                         realm = \"self\"\n\
                         [[acl.rules]]\n\
                         permission = \"allow\"\n\
                         type = \"acme/NodeB@1.0.0\"\n\
                         realm = \"self\"\n\
                         [observability]\n\
                         tracing_enabled = true\n\
                         tracing_endpoint = \"otlp+https://otel.example.com\"\n\
                         tracing_service_name = \"{}\"\n\
                         logs_enabled = true\n\
                         enforce_public_destination = true\n",
                        loran.ws_url(),
                        loran.http_url(),
                        data_dir,
                        name,
                    ),
                )
                .unwrap();
                path
            };

            let spans_a = CapturingSpanExporter::default();
            let logs_a = CapturingLogExporter::default();
            let session_a = register_otel_session_with_providers(
                &ObservabilityConfig {
                    tracing_enabled: true,
                    logs_enabled: true,
                    tracing_service_name: "node-a".into(),
                    ..cfg()
                },
                Some(
                    SdkTracerProvider::builder()
                        .with_simple_exporter(spans_a.clone())
                        .build(),
                ),
                Some(
                    SdkLoggerProvider::builder()
                        .with_simple_exporter(logs_a.clone())
                        .build(),
                ),
                None,
            );

            let spans_b = CapturingSpanExporter::default();
            let logs_b = CapturingLogExporter::default();
            let session_b = register_otel_session_with_providers(
                &ObservabilityConfig {
                    tracing_enabled: true,
                    logs_enabled: true,
                    tracing_service_name: "node-b".into(),
                    ..cfg()
                },
                Some(
                    SdkTracerProvider::builder()
                        .with_simple_exporter(spans_b.clone())
                        .build(),
                ),
                Some(
                    SdkLoggerProvider::builder()
                        .with_simple_exporter(logs_b.clone())
                        .build(),
                ),
                None,
            );

            let cfg_a_path = write_node_cfg(dir_a.path(), "NodeA");
            let init_a = Node::from_config_file(&cfg_a_path).await.unwrap();
            assert!(
                init_a
                    .runtime_config()
                    .observability
                    .enforce_public_destination
            );
            let issuer_a = init_a.runtime_config().issuer_endpoint.clone();
            let ref_a = init_a
                .with_actr_type(
                    actr_protocol::ActrType::from_string_repr("acme/NodeA@1.0.0").unwrap(),
                )
                .with_otel_session(Some(session_a.clone()))
                .link(TaggedEchoWorkload { label: "node_a" })
                .await
                .unwrap()
                .register(&issuer_a)
                .await
                .unwrap()
                .start()
                .await
                .unwrap();

            let cfg_b_path = write_node_cfg(dir_b.path(), "NodeB");
            let init_b = Node::from_config_file(&cfg_b_path).await.unwrap();
            let issuer_b = init_b.runtime_config().issuer_endpoint.clone();
            let ref_b = init_b
                .with_actr_type(
                    actr_protocol::ActrType::from_string_repr("acme/NodeB@1.0.0").unwrap(),
                )
                .with_otel_session(Some(session_b.clone()))
                .link(TaggedEchoWorkload { label: "node_b" })
                .await
                .unwrap()
                .register(&issuer_b)
                .await
                .unwrap()
                .start()
                .await
                .unwrap();

            // 1. Dispatched work through each node's spawned Guest receive + Executor + Shell receive loops.
            let reply_a = ref_a
                .app_context()
                .await
                .call_raw(
                    &Dest::Workload,
                    "inproc.route.a".to_string(),
                    actr_protocol::PayloadType::RpcReliable,
                    FrameworkBytes::from_static(b"hello-a"),
                    5_000,
                )
                .await
                .expect("inproc call on Node A");
            assert_eq!(reply_a.as_ref(), b"node_a:inproc.route.a");

            let reply_b = ref_b
                .app_context()
                .await
                .call_raw(
                    &Dest::Workload,
                    "inproc.route.b".to_string(),
                    actr_protocol::PayloadType::RpcReliable,
                    FrameworkBytes::from_static(b"hello-b"),
                    5_000,
                )
                .await
                .expect("inproc call on Node B");
            assert_eq!(reply_b.as_ref(), b"node_b:inproc.route.b");

            // 2. Cross-node peer RPCs routed through live transport -> Mailbox -> spawned Mailbox loop!
            let id_a = ref_a.actr_id();
            let id_b = ref_b.actr_id();
            let peer_ab = session_a
                .scope(async {
                    ref_a
                        .app_context()
                        .await
                        .call_raw(
                            &Dest::Peer(id_b),
                            "peer.route.a_to_b".to_string(),
                            actr_protocol::PayloadType::RpcReliable,
                            FrameworkBytes::from_static(b"ping-b"),
                            10_000,
                        )
                        .await
                })
                .await
                .expect("peer call Node A -> Node B");
            assert_eq!(peer_ab.as_ref(), b"node_b:peer.route.a_to_b");

            let peer_ba = session_b
                .scope(async {
                    ref_b
                        .app_context()
                        .await
                        .call_raw(
                            &Dest::Peer(id_a),
                            "peer.route.b_to_a".to_string(),
                            actr_protocol::PayloadType::RpcReliable,
                            FrameworkBytes::from_static(b"ping-a"),
                            10_000,
                        )
                        .await
                })
                .await
                .expect("peer call Node B -> Node A");
            assert_eq!(peer_ba.as_ref(), b"node_a:peer.route.b_to_a");

            ref_a.shutdown();
            ref_a.wait_for_shutdown().await;
            assert!(
                !session_a.is_active(),
                "Node A shutdown must finalize session_a even while session_a clone is retained"
            );

            ref_b.shutdown();
            ref_b.wait_for_shutdown().await;
            assert!(
                !session_b.is_active(),
                "Node B shutdown must finalize session_b even while session_b clone is retained"
            );
            loran.shutdown().await;

            // Verify background loop spans and logs were exported strictly to their owning node!
            let exported_spans_a = spans_a.spans.lock().unwrap();
            let exported_spans_b = spans_b.spans.lock().unwrap();

            let has_workload_span = |spans: &[SpanData],
                                     expected_node: &str,
                                     expected_route: &str| {
                spans.iter().any(|span| {
                    span.name == "test_workload.dispatch"
                        && span.attributes.iter().any(|kv| {
                            kv.key.as_str() == "workload_node" && kv.value.as_str() == expected_node
                        })
                        && span.attributes.iter().any(|kv| {
                            kv.key.as_str() == "route" && kv.value.as_str() == expected_route
                        })
                })
            };

            assert!(
                exported_spans_a
                    .iter()
                    .any(|s| s.name == "ActrNode.lane_receive"),
                "Node A guest receive loop span missing: {:?}",
                exported_spans_a.iter().map(|s| &s.name).collect::<Vec<_>>()
            );
            assert!(
                has_workload_span(&exported_spans_a, "node_a", "inproc.route.a"),
                "Node A inproc workload span missing"
            );
            assert!(
                has_workload_span(&exported_spans_a, "node_a", "peer.route.b_to_a"),
                "Node A mailbox-dispatched workload span missing"
            );
            assert!(
                !exported_spans_a.iter().any(|s| {
                    s.attributes.iter().any(|kv| {
                        kv.key.as_str() == "workload_node" && kv.value.as_str() == "node_b"
                    })
                }),
                "Node A exporter must never receive Node B background spans"
            );

            assert!(
                exported_spans_b
                    .iter()
                    .any(|s| s.name == "ActrNode.lane_receive"),
                "Node B guest receive loop span missing"
            );
            assert!(
                has_workload_span(&exported_spans_b, "node_b", "inproc.route.b"),
                "Node B inproc workload span missing"
            );
            assert!(
                has_workload_span(&exported_spans_b, "node_b", "peer.route.a_to_b"),
                "Node B mailbox-dispatched workload span missing"
            );
            assert!(
                !exported_spans_b.iter().any(|s| {
                    s.attributes.iter().any(|kv| {
                        kv.key.as_str() == "workload_node" && kv.value.as_str() == "node_a"
                    })
                }),
                "Node B exporter must never receive Node A background spans"
            );

            let exported_logs_a = logs_a.messages.lock().unwrap();
            let exported_logs_b = logs_b.messages.lock().unwrap();
            assert!(
                exported_logs_a
                    .iter()
                    .any(|m| m.contains("background_dispatch_log:node_a")),
                "Node A background logs missing: {exported_logs_a:?}"
            );
            assert!(
                !exported_logs_a
                    .iter()
                    .any(|m| m.contains("background_dispatch_log:node_b")),
                "Node A log exporter received Node B log: {exported_logs_a:?}"
            );
            assert!(
                exported_logs_b
                    .iter()
                    .any(|m| m.contains("background_dispatch_log:node_b")),
                "Node B background logs missing: {exported_logs_b:?}"
            );
            assert!(
                !exported_logs_b
                    .iter()
                    .any(|m| m.contains("background_dispatch_log:node_a")),
                "Node B log exporter received Node A log: {exported_logs_b:?}"
            );
        });
    });
}

#[cfg(feature = "opentelemetry")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live smoke test against an external OTLP HTTP collector"]
async fn smoke_export_otlp_http_to_endpoint() {
    let endpoint = std::env::var("ACTR_OTLP_SMOKE_ENDPOINT")
        .unwrap_or_else(|_| "otlp+http://localhost:4318".to_string());
    let marker = std::env::var("ACTR_OTLP_SMOKE_MARKER")
        .unwrap_or_else(|_| "actr-otlp-http-smoke".to_string());
    let smoke_cfg = ObservabilityConfig {
        filter_level: "info".into(),
        tracing_enabled: true,
        logs_enabled: true,
        tracing_endpoint: endpoint,
        tracing_service_name: "actr-otlp-http-smoke".into(),
        ca_cert_path: None,
        enforce_public_destination: false,
    };

    let guard = init_observability(&smoke_cfg).expect("init_observability succeeds");
    {
        let span = tracing::info_span!("actr.otlp_http_smoke", smoke_marker = %marker);
        let _entered = span.enter();
        tracing::info!(smoke_marker = %marker, "actr-hyper OTLP HTTP smoke log");
    }
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    drop(guard);
}

#[cfg(feature = "opentelemetry")]
#[tokio::test]
async fn profile_http_exporter_rejects_hosts_normalizing_to_non_public_ip_before_connect() {
    use opentelemetry::trace::Tracer as _;
    use opentelemetry_sdk::trace::{SpanData, SpanExporter as _};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncWriteExt;

    let trap_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let trap_addr = trap_listener.local_addr().unwrap();
    let trap_hits = Arc::new(AtomicUsize::new(0));
    let trap_hits_task = Arc::clone(&trap_hits);
    let trap_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = trap_listener.accept().await {
            trap_hits_task.fetch_add(1, Ordering::SeqCst);
            let _ = stream.shutdown().await;
        }
    });

    let dns_lookups = Arc::new(AtomicUsize::new(0));
    let dns_lookups_cb = Arc::clone(&dns_lookups);
    let test_opts = TestPublicClientOptions {
        dns_override: Some(Arc::new(move |host, port| {
            dns_lookups_cb.fetch_add(1, Ordering::SeqCst);
            assert_eq!(host, "rebind.otel.example.test");
            let effective_port = if port == 0 { trap_addr.port() } else { port };
            Ok(vec![SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
                effective_port,
            )])
        })),
        ..Default::default()
    };

    // `0x7f000001` is treated as an RFC 3986 reg-name by the initial URI check,
    // but WHATWG URL parsing inside `request.try_into()` normalizes it to the
    // IPv4 literal `127.0.0.1`, which hyper-util would otherwise dial directly
    // without consulting `PublicOtlpDnsResolver`.
    let normalized_ip_cfg = ObservabilityConfig {
        tracing_enabled: true,
        tracing_endpoint: format!("otlp+https://0x7f000001:{}", trap_addr.port()),
        enforce_public_destination: true,
        ..cfg()
    };
    let http_client = build_http_client_inner(&normalized_ip_cfg, Some(&test_opts))
        .expect("initial URI check treats 0x7f000001 as a DNS reg-name");

    let seed_spans: Vec<SpanData> = {
        #[derive(Clone, Default, Debug)]
        struct SeedCapture(Arc<std::sync::Mutex<Vec<SpanData>>>);
        impl opentelemetry_sdk::trace::SpanExporter for SeedCapture {
            async fn export(
                &self,
                batch: Vec<SpanData>,
            ) -> opentelemetry_sdk::error::OTelSdkResult {
                self.0.lock().unwrap().extend(batch);
                Ok(())
            }
        }
        let cap = SeedCapture::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(cap.clone())
            .build();
        let tracer = provider.tracer("seed");
        let mut span = tracer.start("probe");
        opentelemetry::trace::Span::end(&mut span);
        let _ = provider.shutdown();
        cap.0.lock().unwrap().clone()
    };

    let http_exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_http_client(http_client.clone())
        .with_endpoint(format!("https://0x7f000001:{}/v1/traces", trap_addr.port()))
        .build()
        .expect("build OTLP HTTP span exporter");
    let export_res = http_exporter.export(seed_spans).await;
    assert!(
        export_res.is_err(),
        "exporter targeting host normalized to 127.0.0.1 must fail before connecting"
    );
    let _ = http_exporter.shutdown();
    assert_eq!(
        trap_hits.load(Ordering::SeqCst),
        0,
        "must not attempt any TCP connection for normalized non-public IP"
    );
    assert_eq!(
        dns_lookups.load(Ordering::SeqCst),
        0,
        "normalized IP literal must be rejected before DNS or socket I/O"
    );

    for raw_uri in [
        format!("https://0x7f000001:{}/v1/traces", trap_addr.port()),
        format!("https://2130706433:{}/v1/traces", trap_addr.port()),
        format!("https://127.1:{}/v1/traces", trap_addr.port()),
        format!("https://0177.0.0.1:{}/v1/traces", trap_addr.port()),
        format!("https://0x0a000001:{}/v1/traces", trap_addr.port()),
        format!("https://0xa9fe0001:{}/v1/traces", trap_addr.port()),
        format!("https://0:{}/v1/traces", trap_addr.port()),
    ] {
        let req = opentelemetry_http::Request::builder()
            .method("POST")
            .uri(&raw_uri)
            .header("content-type", "application/x-protobuf")
            .body(opentelemetry_http::Bytes::from_static(b"otlp"))
            .unwrap();
        let err = http_client.send_bytes(req).await.expect_err(&format!(
            "normalized non-public destination must fail: {raw_uri}"
        ));
        assert_eq!(
            trap_hits.load(Ordering::SeqCst),
            0,
            "unexpected connection attempt for {raw_uri} ({err})"
        );
        assert_eq!(
            dns_lookups.load(Ordering::SeqCst),
            0,
            "unexpected DNS lookup for {raw_uri} ({err})"
        );
    }

    // Genuine DNS names must continue going through `PublicOtlpDnsResolver`.
    let dns_req = opentelemetry_http::Request::builder()
        .method("POST")
        .uri(format!(
            "https://rebind.otel.example.test:{}/v1/traces",
            trap_addr.port()
        ))
        .header("content-type", "application/x-protobuf")
        .body(opentelemetry_http::Bytes::from_static(b"otlp"))
        .unwrap();
    let dns_err = http_client
        .send_bytes(dns_req)
        .await
        .expect_err("DNS name resolving to loopback must still be rejected by resolver");
    assert_eq!(
        dns_lookups.load(Ordering::SeqCst),
        1,
        "DNS resolver check must remain active for DNS names ({dns_err})"
    );
    assert_eq!(
        trap_hits.load(Ordering::SeqCst),
        0,
        "DNS-rebound loopback address must not be dialed"
    );

    trap_task.abort();
}

#[cfg(all(feature = "opentelemetry", feature = "test-utils"))]
#[test]
fn concurrent_wait_for_shutdown_waiters_preserve_final_task_telemetry_and_return_after_flush() {
    use crate::Node;
    use actr_framework::{Bytes as FrameworkBytes, MessageDispatcher, Workload};
    use actr_mock_loran::MockLoranServer;
    use opentelemetry_sdk::error::{OTelSdkError, OTelSdkResult};
    use opentelemetry_sdk::logs::{LogBatch, LogExporter, SdkLoggerProvider};
    use opentelemetry_sdk::trace::{SpanData, SpanExporter};
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Duration;

    #[derive(Clone, Debug)]
    struct FlushGatedSpanExporter {
        spans: Arc<Mutex<Vec<SpanData>>>,
        shutdown_started: Arc<AtomicBool>,
        flush_completed: Arc<AtomicBool>,
        flush_entered_tx: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
        release_flush_rx: Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
    }

    impl SpanExporter for FlushGatedSpanExporter {
        async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
            if self.shutdown_started.load(Ordering::SeqCst) {
                return Err(OTelSdkError::AlreadyShutdown);
            }
            self.spans.lock().unwrap().extend(batch);
            Ok(())
        }

        fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
            self.shutdown_started.store(true, Ordering::SeqCst);
            if let Some(tx) = self.flush_entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release_flush_rx.lock().unwrap().take() {
                rx.recv_timeout(Duration::from_secs(5))
                    .expect("test must release gated exporter flush");
            }
            self.flush_completed.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    #[derive(Clone, Debug)]
    struct FlushGatedLogExporter {
        messages: Arc<Mutex<Vec<String>>>,
        shutdown_started: Arc<AtomicBool>,
    }

    impl LogExporter for FlushGatedLogExporter {
        async fn export(&self, batch: LogBatch<'_>) -> OTelSdkResult {
            if self.shutdown_started.load(Ordering::SeqCst) {
                return Err(OTelSdkError::AlreadyShutdown);
            }
            let mut out = self.messages.lock().unwrap();
            for (record, _) in batch.iter() {
                if let Some(body) = record.body() {
                    out.push(format!("{body:?}"));
                }
            }
            Ok(())
        }
    }

    #[derive(Clone)]
    struct NoopWorkload;
    struct NoopDispatcher;

    #[async_trait::async_trait]
    impl MessageDispatcher for NoopDispatcher {
        type Workload = NoopWorkload;

        async fn dispatch<C: actr_framework::Context>(
            _workload: &Self::Workload,
            _envelope: actr_protocol::RpcEnvelope,
            _ctx: &C,
        ) -> actr_protocol::ActrResult<FrameworkBytes> {
            Ok(FrameworkBytes::new())
        }
    }

    impl Workload for NoopWorkload {
        type Dispatcher = NoopDispatcher;
    }

    ensure_text_map_propagator();
    let otel_trace_layer = tracing_opentelemetry::layer()
        .with_tracer(ScopedDispatchTracer)
        .with_filter(ScopedActiveFilter);
    let subscriber = tracing_subscriber::registry()
        .with(ScopedSessionInheritanceLayer)
        .with(otel_trace_layer)
        .with(ScopedLogsRouterLayer);
    let dispatch = tracing::Dispatch::new(subscriber);
    let worker_dispatch = dispatch.clone();

    crate::wire::ensure_tls_provider();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .on_thread_start(move || {
            let guard = tracing::dispatcher::set_default(&worker_dispatch);
            std::mem::forget(guard);
        })
        .build()
        .expect("build multi-thread test runtime");

    tracing::dispatcher::with_default(&dispatch, || {
        rt.block_on(async {
            let mut loran = MockLoranServer::start().await.expect("start mock loran");
            let dir = tempfile::tempdir().unwrap();
            let cfg_path = dir.path().join("actr.toml");
            let data_dir = dir
                .path()
                .join("hyper")
                .display()
                .to_string()
                .replace('\\', "/");
            std::fs::write(
                &cfg_path,
                format!(
                    "edition = 1\n\
                     [signaling]\n\
                     url = \"{}\"\n\
                     [issuer_endpoint]\n\
                     url = \"{}/issuer\"\n\
                     [deployment]\n\
                     realm = \"otel-concurrent-shutdown@example.com\"\n\
                     [hyper]\n\
                     data_dir = \"{}\"\n\
                     [hyper.trust]\n\
                     kind = \"dev_only\"\n\
                     [observability]\n\
                     tracing_enabled = true\n\
                     tracing_endpoint = \"otlp+https://otel.example.com\"\n\
                     tracing_service_name = \"concurrent-shutdown-node\"\n\
                     logs_enabled = true\n\
                     enforce_public_destination = true\n",
                    loran.ws_url(),
                    loran.http_url(),
                    data_dir,
                ),
            )
            .unwrap();

            let exported_spans = Arc::new(Mutex::new(Vec::new()));
            let exported_logs = Arc::new(Mutex::new(Vec::new()));
            let shutdown_started = Arc::new(AtomicBool::new(false));
            let flush_completed = Arc::new(AtomicBool::new(false));
            let (flush_entered_tx, flush_entered_rx) = tokio::sync::oneshot::channel();
            let (release_flush_tx, release_flush_rx) = std::sync::mpsc::channel();

            let span_exporter = FlushGatedSpanExporter {
                spans: Arc::clone(&exported_spans),
                shutdown_started: Arc::clone(&shutdown_started),
                flush_completed: Arc::clone(&flush_completed),
                flush_entered_tx: Arc::new(Mutex::new(Some(flush_entered_tx))),
                release_flush_rx: Arc::new(Mutex::new(Some(release_flush_rx))),
            };
            let log_exporter = FlushGatedLogExporter {
                messages: Arc::clone(&exported_logs),
                shutdown_started: Arc::clone(&shutdown_started),
            };

            let session = register_otel_session_with_providers(
                &ObservabilityConfig {
                    tracing_enabled: true,
                    logs_enabled: true,
                    tracing_service_name: "concurrent-shutdown-node".into(),
                    ..cfg()
                },
                Some(
                    SdkTracerProvider::builder()
                        .with_simple_exporter(span_exporter)
                        .build(),
                ),
                Some(
                    SdkLoggerProvider::builder()
                        .with_simple_exporter(log_exporter)
                        .build(),
                ),
                None,
            );

            let init = Node::from_config_file(&cfg_path).await.unwrap();
            let issuer = init.runtime_config().issuer_endpoint.clone();
            let actr_ref = init
                .with_actr_type(
                    actr_protocol::ActrType::from_string_repr("acme/ShutdownNode@1.0.0").unwrap(),
                )
                .with_otel_session(Some(session.clone()))
                .link(NoopWorkload)
                .await
                .unwrap()
                .register(&issuer)
                .await
                .unwrap()
                .start()
                .await
                .unwrap();

            // Hold one runtime background task open inside `task_handles`. When
            // released after shutdown starts, it emits a final span and log event.
            let (held_ready_tx, held_ready_rx) = tokio::sync::oneshot::channel();
            let release_held_task = Arc::new(tokio::sync::Notify::new());
            let release_held_task_in_bg = Arc::clone(&release_held_task);
            let held_handle = scope_otel_session_sync(Some(&session), || {
                spawn_otel_scoped(async move {
                    let _ = held_ready_tx.send(());
                    release_held_task_in_bg.notified().await;
                    let span = tracing::info_span!("held_shutdown_task.final_span");
                    let _entered = span.enter();
                    tracing::info!("held_shutdown_task.final_log");
                })
            });
            actr_ref.shared.task_handles.lock().await.push(held_handle);
            held_ready_rx.await.expect("held task started");

            actr_ref.shutdown();

            let (w1_entered_tx, w1_entered_rx) = tokio::sync::oneshot::channel();
            let (w2_entered_tx, w2_entered_rx) = tokio::sync::oneshot::channel();
            let waiter_1 = {
                let r = actr_ref.clone();
                let flush_done = Arc::clone(&flush_completed);
                tokio::spawn(async move {
                    let _ = w1_entered_tx.send(());
                    r.wait_for_shutdown().await;
                    flush_done.load(Ordering::SeqCst)
                })
            };
            let waiter_2 = {
                let r = actr_ref.clone();
                let flush_done = Arc::clone(&flush_completed);
                tokio::spawn(async move {
                    let _ = w2_entered_tx.send(());
                    r.wait_for_shutdown().await;
                    flush_done.load(Ordering::SeqCst)
                })
            };

            w1_entered_rx.await.unwrap();
            w2_entered_rx.await.unwrap();
            // Give both concurrent waiters time to poll into `wait_for_shutdown()`.
            tokio::time::sleep(Duration::from_millis(50)).await;

            assert!(
                !waiter_1.is_finished() && !waiter_2.is_finished(),
                "neither waiter may return while a background task is still running"
            );
            assert!(
                !shutdown_started.load(Ordering::SeqCst),
                "a concurrent waiter must not shut down the exporter before tasks finish"
            );

            // Release the held task so it emits its final telemetry and exits.
            release_held_task.notify_one();

            // Wait until task teardown has completed and the shared flush has entered
            // `shutdown_with_timeout`, where it remains paused until `release_flush_tx`.
            tokio::time::timeout(Duration::from_secs(5), flush_entered_rx)
                .await
                .expect("shared shutdown flush should start after held task exits")
                .expect("flush_entered_tx sent");

            {
                let spans = exported_spans.lock().unwrap();
                assert!(
                    spans
                        .iter()
                        .any(|s| s.name == "held_shutdown_task.final_span"),
                    "final span from held background task must be exported before exporter shutdown"
                );
                let logs = exported_logs.lock().unwrap();
                assert!(
                    logs.iter()
                        .any(|m| m.contains("held_shutdown_task.final_log")),
                    "final log from held background task must be exported before exporter shutdown: {logs:?}"
                );
            }
            assert!(
                !flush_completed.load(Ordering::SeqCst),
                "exporter flush is still gated open"
            );
            assert!(
                !waiter_1.is_finished() && !waiter_2.is_finished(),
                "both concurrent waiters must remain pending until the exporter flush completes"
            );

            // Unblock exporter flush completion and verify both waiters now finish
            // and observed `flush_completed == true`.
            release_flush_tx.send(()).unwrap();

            let w1_saw_flushed = tokio::time::timeout(Duration::from_secs(5), waiter_1)
                .await
                .expect("waiter_1 completes after flush")
                .expect("waiter_1 did not panic");
            let w2_saw_flushed = tokio::time::timeout(Duration::from_secs(5), waiter_2)
                .await
                .expect("waiter_2 completes after flush")
                .expect("waiter_2 did not panic");
            assert!(
                w1_saw_flushed && w2_saw_flushed,
                "both waiters must return only after exporter flush completes"
            );
            assert!(
                !session.is_active(),
                "OTel session must be unregistered once wait_for_shutdown finishes"
            );

            loran.shutdown().await;
        });
    });
}

#[cfg(feature = "opentelemetry")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn profile_http_exporter_accepts_max_length_base_endpoint_across_logs_traces_and_metrics() {
    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry::trace::Tracer as _;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // 1. Retain the 512-byte limit on the configured endpoint itself.
    let prefix_4318 = "https://collector.otel.example.test:4318/";
    let over_limit_513 = format!("{prefix_4318}{}", "a".repeat(513 - prefix_4318.len()));
    assert_eq!(over_limit_513.len(), 513);
    let over_limit_cfg = ObservabilityConfig {
        tracing_enabled: true,
        tracing_endpoint: over_limit_513,
        enforce_public_destination: true,
        ..cfg()
    };
    assert!(
        build_http_client_inner(&over_limit_cfg, None).is_err(),
        "configured endpoint exceeding 512 bytes must still be rejected"
    );

    // 2. Verify exact 504-byte (logs=512, traces=514, metrics=515) and 512-byte
    // (logs=520, traces=522, metrics=523) HTTPS base URLs on port 4318 pass
    // configured-endpoint validation, resolve to OTLP/HTTP, and pass normalized
    // destination validation across all three signal suffixes.
    for target_base_len in [504usize, 512usize] {
        let base_4318 = format!(
            "{prefix_4318}{}",
            "p".repeat(target_base_len - prefix_4318.len())
        );
        assert_eq!(base_4318.len(), target_base_len);
        let boundary_cfg = ObservabilityConfig {
            tracing_enabled: true,
            tracing_endpoint: base_4318.clone(),
            enforce_public_destination: true,
            ..cfg()
        };
        validate_exporter_config(&boundary_cfg)
            .expect("configured endpoint within 512-byte Profile limit must be valid");
        let resolved = resolve_otlp_endpoint(&boundary_cfg.tracing_endpoint, false);
        assert_eq!(resolved.transport, OtlpTransport::Http);
        assert_eq!(resolved.base_url.len(), target_base_len);

        let logs_url = http_signal_endpoint(&resolved.base_url, "/v1/logs");
        let traces_url = http_signal_endpoint(&resolved.base_url, "/v1/traces");
        let metrics_url = http_signal_endpoint(&resolved.base_url, "/v1/metrics");
        assert_eq!(logs_url.len(), target_base_len + 8);
        assert_eq!(traces_url.len(), target_base_len + 10);
        assert_eq!(metrics_url.len(), target_base_len + 11);

        for signal_url in [&logs_url, &traces_url, &metrics_url] {
            let parsed = reqwest::Url::parse(signal_url).unwrap();
            validate_public_reqwest_url(&parsed).unwrap_or_else(|err| {
                panic!(
                    "normalized signal URL ({} bytes) must pass destination check: {err}",
                    signal_url.len()
                )
            });
        }
    }

    // 3. End-to-end live TLS export across all three signals (logs, traces, metrics)
    // when the base URL is 504 bytes (producing 512 / 514 / 515-byte signal URLs)
    // and when the configured `otlp+https://` endpoint is at the full 512-byte cap.
    let certified =
        rcgen::generate_simple_self_signed(vec!["collector.otel.example.test".to_string()])
            .expect("generate self-signed test cert");
    let cert_pem = certified.cert.pem().into_bytes();
    let cert_der = rustls_pki_types::CertificateDer::from(certified.cert.der().to_vec());
    let key_der =
        rustls_pki_types::PrivateKeyDer::Pkcs8(certified.signing_key.serialize_der().into());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_tls_cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .unwrap();
    let tls_acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_tls_cfg));
    let tls_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tls_addr = tls_listener.local_addr().unwrap();

    #[derive(Debug)]
    struct CheckedLogExporter {
        inner: opentelemetry_otlp::LogExporter,
        outcomes: Arc<Mutex<Vec<Result<(), String>>>>,
    }

    impl opentelemetry_sdk::logs::LogExporter for CheckedLogExporter {
        async fn export(
            &self,
            batch: opentelemetry_sdk::logs::LogBatch<'_>,
        ) -> opentelemetry_sdk::error::OTelSdkResult {
            let res = self.inner.export(batch).await;
            self.outcomes
                .lock()
                .unwrap()
                .push(res.as_ref().copied().map_err(|e| format!("{e:?}")));
            res
        }
    }

    #[derive(Debug)]
    struct CheckedSpanExporter {
        inner: opentelemetry_otlp::SpanExporter,
        outcomes: Arc<Mutex<Vec<Result<(), String>>>>,
    }

    impl opentelemetry_sdk::trace::SpanExporter for CheckedSpanExporter {
        async fn export(
            &self,
            batch: Vec<opentelemetry_sdk::trace::SpanData>,
        ) -> opentelemetry_sdk::error::OTelSdkResult {
            let res = self.inner.export(batch).await;
            self.outcomes
                .lock()
                .unwrap()
                .push(res.as_ref().copied().map_err(|e| format!("{e:?}")));
            res
        }
    }

    #[derive(Debug)]
    struct CheckedMetricExporter {
        inner: opentelemetry_otlp::MetricExporter,
        outcomes: Arc<Mutex<Vec<Result<(), String>>>>,
    }

    impl opentelemetry_sdk::metrics::exporter::PushMetricExporter for CheckedMetricExporter {
        async fn export(
            &self,
            metrics: &opentelemetry_sdk::metrics::data::ResourceMetrics,
        ) -> opentelemetry_sdk::error::OTelSdkResult {
            let res = self.inner.export(metrics).await;
            self.outcomes
                .lock()
                .unwrap()
                .push(res.as_ref().copied().map_err(|e| format!("{e:?}")));
            res
        }

        fn force_flush(&self) -> opentelemetry_sdk::error::OTelSdkResult {
            self.inner.force_flush()
        }

        fn shutdown_with_timeout(
            &self,
            timeout: std::time::Duration,
        ) -> opentelemetry_sdk::error::OTelSdkResult {
            self.inner.shutdown_with_timeout(timeout)
        }

        fn temporality(&self) -> opentelemetry_sdk::metrics::Temporality {
            self.inner.temporality()
        }
    }

    let received_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let received_paths_srv = Arc::clone(&received_paths);
    let expected_requests = 6usize; // 3 signals * 2 boundary configurations
    let handled = Arc::new(AtomicUsize::new(0));
    let handled_srv = Arc::clone(&handled);
    let all_done = Arc::new(tokio::sync::Notify::new());
    let all_done_srv = Arc::clone(&all_done);
    let tls_server_task = tokio::spawn(async move {
        loop {
            let (tcp, _) = match tls_listener.accept().await {
                Ok(conn) => conn,
                Err(_) => break,
            };
            let acceptor = tls_acceptor.clone();
            let paths = Arc::clone(&received_paths_srv);
            let count = Arc::clone(&handled_srv);
            let done = Arc::clone(&all_done_srv);
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut raw = Vec::with_capacity(4096);
                let mut chunk = [0u8; 2048];
                let header_end = loop {
                    let Ok(n) = tls.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let req_head = String::from_utf8_lossy(&raw[..header_end]);
                let mut content_len = 0usize;
                for (idx, line) in req_head.lines().enumerate() {
                    if idx == 0 {
                        let parts: Vec<&str> = line.split_whitespace().collect();
                        if parts.len() >= 2 {
                            paths.lock().unwrap().push(parts[1].to_string());
                        }
                    } else if let Some((name, val)) = line.split_once(':')
                        && name.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = val.trim().parse().unwrap_or(0);
                    }
                }
                while raw.len() < header_end + content_len {
                    let Ok(n) = tls.read(&mut chunk).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&chunk[..n]);
                }
                let _ = tls
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                let _ = tls.shutdown().await;
                if count.fetch_add(1, Ordering::SeqCst) + 1 >= expected_requests {
                    done.notify_waiters();
                }
            });
        }
    });

    let tls_fixture_opts = TestPublicClientOptions {
        dns_override: Some(Arc::new(move |host, _port| {
            assert_eq!(host, "collector.otel.example.test");
            Ok(vec![tls_addr])
        })),
        allowed_fixture: Some(("collector.otel.example.test".to_string(), tls_addr)),
        extra_root_pem: Some(cert_pem),
        ..Default::default()
    };

    // Case A: 509-byte `otlp+https://...` -> 504-byte `https://...` base URL ->
    // 512-byte `/v1/logs`, 514-byte `/v1/traces`, 515-byte `/v1/metrics`.
    // Case B: 512-byte `otlp+https://...` (max configured endpoint length) ->
    // 507-byte `https://...` base URL -> 515 / 517 / 518-byte signal URLs.
    let otlp_prefix = format!(
        "otlp+https://collector.otel.example.test:{}/",
        tls_addr.port()
    );
    for configured_len in [509usize, 512usize] {
        let configured_endpoint = format!(
            "{otlp_prefix}{}",
            "x".repeat(configured_len - otlp_prefix.len())
        );
        assert_eq!(configured_endpoint.len(), configured_len);
        let export_cfg = ObservabilityConfig {
            tracing_enabled: true,
            logs_enabled: true,
            tracing_endpoint: configured_endpoint,
            enforce_public_destination: true,
            ..cfg()
        };
        let resolved = resolve_otlp_endpoint(&export_cfg.tracing_endpoint, false);
        assert_eq!(resolved.transport, OtlpTransport::Http);
        assert_eq!(resolved.base_url.len(), configured_len - 5);

        let logs_endpoint = http_signal_endpoint(&resolved.base_url, "/v1/logs");
        let traces_endpoint = http_signal_endpoint(&resolved.base_url, "/v1/traces");
        let metrics_endpoint = http_signal_endpoint(&resolved.base_url, "/v1/metrics");
        assert!(traces_endpoint.len() > 512 && metrics_endpoint.len() > 512);

        let client = build_http_client_inner(&export_cfg, Some(&tls_fixture_opts))
            .expect("build OTLP HTTP client for boundary endpoint");

        // Export 1: Logs
        let log_outcomes = Arc::new(Mutex::new(Vec::new()));
        let log_exporter = opentelemetry_otlp::LogExporter::builder()
            .with_http()
            .with_http_client(client.clone())
            .with_endpoint(logs_endpoint)
            .build()
            .expect("build OTLP HTTP log exporter");
        let logger_provider = SdkLoggerProvider::builder()
            .with_simple_exporter(CheckedLogExporter {
                inner: log_exporter,
                outcomes: Arc::clone(&log_outcomes),
            })
            .build();
        {
            use opentelemetry::logs::{LogRecord as _, Logger as _, LoggerProvider as _, Severity};
            let logger = logger_provider.logger("boundary-test");
            let mut record = logger.create_log_record();
            record.set_severity_number(Severity::Info);
            record.set_body("boundary-log".into());
            logger.emit(record);
        }
        logger_provider
            .shutdown()
            .expect("logs shutdown succeeds at boundary URL length");
        assert_eq!(
            *log_outcomes.lock().unwrap(),
            vec![Ok(())],
            "logs OTLP HTTP export must succeed at boundary URL length"
        );

        // Export 2: Traces
        let span_outcomes = Arc::new(Mutex::new(Vec::new()));
        let span_exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_http_client(client.clone())
            .with_endpoint(traces_endpoint)
            .build()
            .expect("build OTLP HTTP span exporter");
        let tracer_provider = SdkTracerProvider::builder()
            .with_simple_exporter(CheckedSpanExporter {
                inner: span_exporter,
                outcomes: Arc::clone(&span_outcomes),
            })
            .build();
        {
            let tracer = tracer_provider.tracer("boundary-test");
            let mut span = tracer.start("boundary-span");
            opentelemetry::trace::Span::end(&mut span);
        }
        tracer_provider
            .shutdown()
            .expect("traces shutdown succeeds when signal URL exceeds 512 bytes");
        assert_eq!(
            *span_outcomes.lock().unwrap(),
            vec![Ok(())],
            "traces OTLP HTTP export must succeed when signal URL exceeds 512 bytes"
        );

        // Export 3: Metrics
        let metric_outcomes = Arc::new(Mutex::new(Vec::new()));
        let metric_exporter = opentelemetry_otlp::MetricExporter::builder()
            .with_http()
            .with_http_client(client)
            .with_endpoint(metrics_endpoint)
            .build()
            .expect("build OTLP HTTP metric exporter");
        let reader = opentelemetry_sdk::metrics::PeriodicReader::builder(CheckedMetricExporter {
            inner: metric_exporter,
            outcomes: Arc::clone(&metric_outcomes),
        })
        .build();
        let meter_provider = SdkMeterProvider::builder().with_reader(reader).build();
        let counter = meter_provider
            .meter("boundary-test")
            .u64_counter("boundary_counter")
            .build();
        counter.add(1, &[]);
        meter_provider
            .force_flush()
            .expect("metrics force_flush succeeds when signal URL exceeds 512 bytes");
        meter_provider
            .shutdown()
            .expect("metrics shutdown succeeds");
        {
            let outcomes = metric_outcomes.lock().unwrap();
            assert!(
                !outcomes.is_empty() && outcomes.iter().all(Result::is_ok),
                "metrics OTLP HTTP export must succeed when signal URL exceeds 512 bytes: {outcomes:?}"
            );
        }
    }

    if handled.load(Ordering::SeqCst) < expected_requests {
        tokio::time::timeout(std::time::Duration::from_secs(5), all_done.notified())
            .await
            .expect("TLS collector received all signal exports");
    }
    tls_server_task.abort();

    let paths = received_paths.lock().unwrap();
    assert_eq!(paths.iter().filter(|p| p.ends_with("/v1/logs")).count(), 2);
    assert_eq!(
        paths.iter().filter(|p| p.ends_with("/v1/traces")).count(),
        2
    );
    assert!(
        paths.iter().filter(|p| p.ends_with("/v1/metrics")).count() >= 2,
        "expected at least 2 /v1/metrics exports (cumulative reader exports on flush and shutdown), got: {paths:?}"
    );
    for configured_len in [509usize, 512usize] {
        let pad = "x".repeat(configured_len - otlp_prefix.len());
        for suffix in ["/v1/logs", "/v1/traces", "/v1/metrics"] {
            let expected_path = format!("/{pad}{suffix}");
            assert!(
                paths.contains(&expected_path),
                "missing expected signal path ({} bytes) for configured_len={configured_len}",
                expected_path.len()
            );
        }
    }
}

#[cfg(all(feature = "opentelemetry", feature = "test-utils"))]
#[test]
fn session_rpcs_propagate_shared_trace_and_parent_hierarchy_across_client_primary_and_dependency() {
    use crate::Node;
    use crate::actrium::ActriumAttachParams;
    use actr_framework::{Bytes as FrameworkBytes, Dest, MessageDispatcher, Workload};
    use actr_mock_loran::MockLoranServer;
    use actrium_runtime::{
        AttachmentPolicy, InMemorySessionService, ProgramRelease, ServiceConfig, ServicePolicies,
    };
    use opentelemetry::trace::{SpanId, TraceId};
    use opentelemetry_sdk::error::OTelSdkResult;
    use opentelemetry_sdk::trace::{SpanData, SpanExporter};
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    const CAP_INVOKE: &str = "svc.invoke";

    #[derive(Clone, Default, Debug)]
    struct CapturingSpanExporter {
        spans: Arc<Mutex<Vec<SpanData>>>,
    }

    impl SpanExporter for CapturingSpanExporter {
        async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
            self.spans.lock().unwrap().extend(batch);
            Ok(())
        }
    }

    struct AllowSessionPolicies;

    #[async_trait::async_trait]
    impl actrium_runtime::MembershipProvider for AllowSessionPolicies {
        async fn principal(
            &self,
            _front_actr_id: &str,
            member: &str,
            client_key: &str,
        ) -> Result<Option<actrium_runtime::Principal>, actrium_runtime::SessionError> {
            Ok(Some(actrium_runtime::Principal {
                member: member.to_string(),
                client_key: client_key.to_string(),
                role: actrium_runtime::MemberRole::Owner,
                capabilities: BTreeSet::from([CAP_INVOKE.to_string()]),
            }))
        }
    }

    #[async_trait::async_trait]
    impl actrium_runtime::AuthorizeAttach for AllowSessionPolicies {
        async fn authorize_attach(
            &self,
            context: actrium_runtime::AttachAuthorization,
        ) -> Result<actrium_runtime::AuthorizeAttachDecision, actrium_runtime::SessionError>
        {
            Ok(actrium_runtime::AuthorizeAttachDecision {
                allowed: true,
                denial_reason: None,
                allowed_capabilities: context.requested_capabilities,
            })
        }
    }

    #[async_trait::async_trait]
    impl actrium_runtime::AuthorizeTakeover for AllowSessionPolicies {
        async fn authorize_takeover(
            &self,
            _context: actrium_runtime::TakeoverContext,
        ) -> Result<bool, actrium_runtime::SessionError> {
            Ok(true)
        }
    }

    #[async_trait::async_trait]
    impl actrium_runtime::AuthorizeRequest for AllowSessionPolicies {
        async fn authorize_request(
            &self,
            _context: actrium_runtime::RequestContext,
        ) -> Result<actrium_runtime::RequestAuthorizationDecision, actrium_runtime::SessionError>
        {
            Ok(actrium_runtime::RequestAuthorizationDecision {
                allowed: true,
                denial_reason: None,
            })
        }
    }

    #[async_trait::async_trait]
    impl actrium_runtime::PrivacyPolicy for AllowSessionPolicies {
        async fn evaluate(
            &self,
            context: actrium_runtime::PrivacyContext,
        ) -> Result<actrium_runtime::PrivacyDecision, actrium_runtime::SessionError> {
            Ok(actrium_runtime::PrivacyDecision {
                state: actrium_runtime::PrivacyState {
                    actr_state_digest: vec![1; 32],
                    application_state_digest: vec![2; 32],
                    assurance_digest: vec![3; 32],
                    expires_at_epoch_secs: u64::MAX,
                },
                allowed_capabilities: context.requested_capabilities,
            })
        }
    }

    #[async_trait::async_trait]
    impl actrium_runtime::ResourceQuota for AllowSessionPolicies {
        async fn check_attach(
            &self,
            _context: actrium_runtime::AttachQuotaContext,
        ) -> Result<actrium_runtime::QuotaDecision, actrium_runtime::SessionError> {
            Ok(actrium_runtime::QuotaDecision {
                allowed: true,
                denial_reason: None,
            })
        }

        async fn check_request(
            &self,
            _context: actrium_runtime::RequestQuotaContext,
        ) -> Result<actrium_runtime::QuotaDecision, actrium_runtime::SessionError> {
            Ok(actrium_runtime::QuotaDecision {
                allowed: true,
                denial_reason: None,
            })
        }
    }

    #[derive(Clone, PartialEq, actr_protocol::prost::Message)]
    struct DepNotify {
        #[prost(string, tag = "1")]
        tag: String,
    }

    impl actr_protocol::RpcRequest for DepNotify {
        type Response = DepNotify;

        fn route_key() -> &'static str {
            "dep.notify"
        }
    }

    #[derive(Clone)]
    struct PrimaryWorkload {
        dep_id: actr_protocol::ActrId,
    }
    struct PrimaryDispatcher;

    #[async_trait::async_trait]
    impl MessageDispatcher for PrimaryDispatcher {
        type Workload = PrimaryWorkload;

        async fn dispatch<C: actr_framework::Context>(
            workload: &Self::Workload,
            envelope: actr_protocol::RpcEnvelope,
            ctx: &C,
        ) -> actr_protocol::ActrResult<FrameworkBytes> {
            use tracing::Instrument as _;
            let payload = envelope.payload.unwrap_or_default();
            let tag = String::from_utf8_lossy(&payload).into_owned();
            let span = tracing::info_span!(
                "primary_service.dispatch",
                route = %envelope.route_key,
                tag = %tag.clone()
            );
            async move {
                match envelope.route_key.as_str() {
                    "forward.call" => {
                        let dep_reply = ctx
                            .call_raw(&workload.dep_id, "dep.compute", payload, 10_000)
                            .await?;
                        Ok(FrameworkBytes::from(format!(
                            "primary->{}",
                            String::from_utf8_lossy(&dep_reply)
                        )))
                    }
                    "forward.tell" => {
                        ctx.tell(&Dest::Peer(workload.dep_id.clone()), DepNotify { tag })
                            .await?;
                        Ok(FrameworkBytes::new())
                    }
                    other => Err(actr_protocol::ActrError::UnknownRoute(other.to_string())),
                }
            }
            .instrument(span)
            .await
        }
    }

    impl Workload for PrimaryWorkload {
        type Dispatcher = PrimaryDispatcher;
    }

    #[derive(Clone)]
    struct DependencyWorkload {
        tell_tx: tokio::sync::mpsc::UnboundedSender<String>,
    }
    struct DependencyDispatcher;

    #[async_trait::async_trait]
    impl MessageDispatcher for DependencyDispatcher {
        type Workload = DependencyWorkload;

        async fn dispatch<C: actr_framework::Context>(
            workload: &Self::Workload,
            envelope: actr_protocol::RpcEnvelope,
            _ctx: &C,
        ) -> actr_protocol::ActrResult<FrameworkBytes> {
            use actr_protocol::prost::Message as _;
            let payload = envelope.payload.unwrap_or_default();
            if envelope.route_key == "dep.notify" {
                let msg = DepNotify::decode(payload)
                    .map_err(|e| actr_protocol::ActrError::DecodeFailure(e.to_string()))?;
                let span = tracing::info_span!(
                    "dependency_service.dispatch",
                    route = %envelope.route_key,
                    tag = %msg.tag
                );
                let _entered = span.enter();
                let _ = workload.tell_tx.send(msg.tag);
                return Ok(FrameworkBytes::new());
            }
            let tag = String::from_utf8_lossy(&payload).into_owned();
            let span = tracing::info_span!(
                "dependency_service.dispatch",
                route = %envelope.route_key,
                tag = %tag
            );
            let _entered = span.enter();
            Ok(FrameworkBytes::from(format!("dep:{tag}")))
        }
    }

    impl Workload for DependencyWorkload {
        type Dispatcher = DependencyDispatcher;
    }

    ensure_text_map_propagator();
    let otel_trace_layer = tracing_opentelemetry::layer()
        .with_tracer(ScopedDispatchTracer)
        .with_filter(ScopedActiveFilter);
    let subscriber = tracing_subscriber::registry()
        .with(ScopedSessionInheritanceLayer)
        .with(otel_trace_layer);
    let dispatch = tracing::Dispatch::new(subscriber);
    let worker_dispatch = dispatch.clone();

    crate::wire::ensure_tls_provider();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .on_thread_start(move || {
            let guard = tracing::dispatcher::set_default(&worker_dispatch);
            std::mem::forget(guard);
        })
        .build()
        .expect("build multi-thread test runtime");

    tracing::dispatcher::with_default(&dispatch, || {
        rt.block_on(async {
            let mut loran = MockLoranServer::start().await.expect("start mock loran");
            let dir_client = tempfile::tempdir().unwrap();
            let dir_primary = tempfile::tempdir().unwrap();
            let dir_dep = tempfile::tempdir().unwrap();

            let write_cfg = |dir: &std::path::Path, svc_name: &str| -> std::path::PathBuf {
                let path = dir.join("actr.toml");
                let data_dir = dir.join("hyper").display().to_string().replace('\\', "/");
                std::fs::write(
                    &path,
                    format!(
                        "edition = 1\n\
                         [signaling]\n\
                         url = \"{}\"\n\
                         [issuer_endpoint]\n\
                         url = \"{}/issuer\"\n\
                         [deployment]\n\
                         realm = \"otel-session-3node@example.com\"\n\
                         [hyper]\n\
                         data_dir = \"{}\"\n\
                         [hyper.trust]\n\
                         kind = \"dev_only\"\n\
                         [[acl.rules]]\n\
                         permission = \"allow\"\n\
                         type = \"acme/SessionClient@1.0.0\"\n\
                         realm = \"self\"\n\
                         [[acl.rules]]\n\
                         permission = \"allow\"\n\
                         type = \"acme/PrimaryService@1.0.0\"\n\
                         realm = \"self\"\n\
                         [[acl.rules]]\n\
                         permission = \"allow\"\n\
                         type = \"acme/DependencyService@1.0.0\"\n\
                         realm = \"self\"\n\
                         [observability]\n\
                         tracing_enabled = true\n\
                         tracing_endpoint = \"otlp+https://otel.example.com\"\n\
                         tracing_service_name = \"{}\"\n",
                        loran.ws_url(),
                        loran.http_url(),
                        data_dir,
                        svc_name,
                    ),
                )
                .unwrap();
                path
            };

            let make_session = |name: &str| {
                let exporter = CapturingSpanExporter::default();
                let guard = register_otel_session_with_providers(
                    &ObservabilityConfig {
                        tracing_enabled: true,
                        tracing_service_name: name.into(),
                        ..cfg()
                    },
                    Some(
                        SdkTracerProvider::builder()
                            .with_simple_exporter(exporter.clone())
                            .build(),
                    ),
                    None,
                    None,
                );
                (guard, exporter)
            };

            let (client_otel, client_exporter) = make_session("client");
            let (primary_otel, primary_exporter) = make_session("primary");
            let (dep_otel, dep_exporter) = make_session("dependency");

            let make_actrium_service =
                |actr_id: &actr_protocol::ActrId, signing_key: ed25519_dalek::SigningKey| {
                    let policies = ServicePolicies {
                        membership: Arc::new(AllowSessionPolicies),
                        authorize_attach: Arc::new(AllowSessionPolicies),
                        authorize_takeover: Arc::new(AllowSessionPolicies),
                        authorize_request: Arc::new(AllowSessionPolicies),
                        privacy: Arc::new(AllowSessionPolicies),
                        quota: Arc::new(AllowSessionPolicies),
                    };
                    let config = ServiceConfig {
                        service_actr_id: actr_id.to_string_repr(),
                        runtime_instance_id: crate::process_runtime_instance_id().to_owned(),
                        service_signing_key: signing_key,
                        allowed_front_actr_types: BTreeSet::from([
                            "acme/SessionClient@1.0.0".to_string(),
                            "acme/PrimaryService@1.0.0".to_string(),
                        ]),
                        program: ProgramRelease {
                            publisher: "acme".into(),
                            name: "primary".into(),
                            version: "1.0.0".into(),
                        },
                        package_digest: vec![4; 32],
                        guest_digest: vec![5; 32],
                        protocol_fingerprint: vec![6; 32],
                        supported_runtimes: vec![actrium_runtime::Runtime {
                            actrium_version: "1".into(),
                            front_host_api: "1".into(),
                            keel_api: "1".into(),
                        }],
                        program_capabilities: BTreeSet::from([CAP_INVOKE.to_string()]),
                        routes: BTreeMap::from([
                            (
                                "forward.call".to_string(),
                                BTreeSet::from([CAP_INVOKE.to_string()]),
                            ),
                            (
                                "forward.tell".to_string(),
                                BTreeSet::from([CAP_INVOKE.to_string()]),
                            ),
                        ]),
                        attachment_policy: AttachmentPolicy::Concurrent,
                        lease_duration: Duration::from_secs(120),
                        heartbeat_interval: Duration::from_secs(30),
                        grace_period: Duration::from_secs(60),
                        replay_retention: ServiceConfig::DEFAULT_REPLAY_RETENTION,
                        max_active_sessions: ServiceConfig::DEFAULT_MAX_ACTIVE_SESSIONS,
                        max_replay_entries: ServiceConfig::DEFAULT_MAX_REPLAY_ENTRIES,
                        max_completed_sessions: ServiceConfig::DEFAULT_MAX_COMPLETED_SESSIONS,
                    };
                    InMemorySessionService::new(config, policies).unwrap()
                };

            // 1. Start Dependency Service
            let (tell_tx, mut tell_rx) = tokio::sync::mpsc::unbounded_channel();
            let dep_init = Node::from_config_file(&write_cfg(dir_dep.path(), "dependency"))
                .await
                .unwrap();
            let dep_issuer = dep_init.runtime_config().issuer_endpoint.clone();
            let dep_ref = dep_init
                .with_actr_type(
                    actr_protocol::ActrType::from_string_repr("acme/DependencyService@1.0.0")
                        .unwrap(),
                )
                .with_otel_session(Some(dep_otel.clone()))
                .link(DependencyWorkload {
                    tell_tx: tell_tx.clone(),
                })
                .await
                .unwrap()
                .register(&dep_issuer)
                .await
                .unwrap()
                .start()
                .await
                .unwrap();
            let dep_id = dep_ref.actr_id();

            // 2. Start Primary Service (with Actrium session registry + guard)
            let primary_init = Node::from_config_file(&write_cfg(dir_primary.path(), "primary"))
                .await
                .unwrap();
            let primary_issuer = primary_init.runtime_config().issuer_endpoint.clone();
            let primary_registered = primary_init
                .with_actr_type(
                    actr_protocol::ActrType::from_string_repr("acme/PrimaryService@1.0.0").unwrap(),
                )
                .with_otel_session(Some(primary_otel.clone()))
                .link(PrimaryWorkload {
                    dep_id: dep_id.clone(),
                })
                .await
                .unwrap()
                .register(&primary_issuer)
                .await
                .unwrap();
            let primary_service = make_actrium_service(
                &primary_registered.actr_id(),
                primary_registered.actrium_actr_signing_key().unwrap(),
            );
            let primary_ref = primary_registered
                .with_actrium_service(primary_service)
                .start()
                .await
                .unwrap();
            let primary_id = primary_ref.actr_id();

            // 3. Start Client Node (with Actrium peer runtime enabled)
            let client_init = Node::from_config_file(&write_cfg(dir_client.path(), "client"))
                .await
                .unwrap();
            let client_issuer = client_init.runtime_config().issuer_endpoint.clone();
            let client_registered = client_init
                .with_actr_type(
                    actr_protocol::ActrType::from_string_repr("acme/SessionClient@1.0.0").unwrap(),
                )
                .with_otel_session(Some(client_otel.clone()))
                .link(DependencyWorkload { tell_tx })
                .await
                .unwrap()
                .register(&client_issuer)
                .await
                .unwrap();
            let client_peer_service = make_actrium_service(
                &client_registered.actr_id(),
                client_registered.actrium_actr_signing_key().unwrap(),
            );
            let client_ref = client_registered
                .with_actrium_service(client_peer_service)
                .start()
                .await
                .unwrap();

            let attach_params = ActriumAttachParams {
                program: ProgramRelease {
                    publisher: "acme".into(),
                    name: "primary".into(),
                    version: "1.0.0".into(),
                },
                package_digest: vec![4; 32],
                guest_digest: vec![5; 32],
                protocol_fingerprint: vec![6; 32],
                runtime: actrium_runtime::Runtime {
                    actrium_version: "1".into(),
                    front_host_api: "1".into(),
                    keel_api: "1".into(),
                },
                requested_capabilities: vec![CAP_INVOKE.to_string()],
            };
            let peer_session = client_ref
                .attach_actrium(&primary_id, attach_params)
                .await
                .expect("client attaches Actrium session to primary service");

            // Case A: Inherited outer client span across Client -> Primary -> Dependency (`call`)
            let reply_inherited = {
                use tracing::Instrument as _;
                let client_root = client_otel.scope_sync(|| tracing::info_span!("client.root_op"));
                peer_session
                    .call(
                        "forward.call",
                        CAP_INVOKE,
                        b"inherited-call".to_vec(),
                        Duration::from_secs(10),
                    )
                    .instrument(client_root)
                    .await
                    .expect("session.call with inherited outer span")
            };
            assert_eq!(reply_inherited, b"primary->dep:inherited-call");

            // Case B: Direct `session.call` without an outer span (creates its own root trace)
            let reply_direct = peer_session
                .call(
                    "forward.call",
                    CAP_INVOKE,
                    b"direct-call".to_vec(),
                    Duration::from_secs(10),
                )
                .await
                .expect("direct session.call creates root client span");
            assert_eq!(reply_direct, b"primary->dep:direct-call");

            // Case C: Direct `session.tell` across Client -> Primary -> Dependency
            peer_session
                .tell("forward.tell", CAP_INVOKE, b"direct-tell".to_vec())
                .await
                .expect("session.tell succeeds");
            let told = tokio::time::timeout(Duration::from_secs(10), tell_rx.recv())
                .await
                .expect("dependency receives forwarded tell")
                .expect("tell channel open");
            assert_eq!(told, "direct-tell");
            tokio::time::sleep(Duration::from_millis(50)).await;

            peer_session.detach().await.expect("detach session");
            client_ref.shutdown();
            client_ref.wait_for_shutdown().await;
            primary_ref.shutdown();
            primary_ref.wait_for_shutdown().await;
            dep_ref.shutdown();
            dep_ref.wait_for_shutdown().await;
            loran.shutdown().await;

            let client_spans = client_exporter.spans.lock().unwrap();
            let primary_spans = primary_exporter.spans.lock().unwrap();
            let dep_spans = dep_exporter.spans.lock().unwrap();

            let has_attr = |span: &SpanData, key: &str, val: &str| {
                span.attributes
                    .iter()
                    .any(|kv| kv.key.as_str() == key && kv.value.as_str() == val)
            };
            let is_ancestor = |spans: &[SpanData], ancestor: SpanId, mut cur: SpanId| -> bool {
                for _ in 0..8 {
                    if cur == ancestor {
                        return true;
                    }
                    let Some(found) = spans.iter().find(|s| s.span_context.span_id() == cur) else {
                        return false;
                    };
                    cur = found.parent_span_id;
                }
                false
            };

            // Verify Case A (`inherited-call`): client.root_op -> ActriumPeerSession.call ->
            // Primary ActrNode.mailbox_receive -> primary_service.dispatch -> RuntimeContext.call_raw ->
            // Dependency ActrNode.mailbox_receive -> dependency_service.dispatch
            let client_root = client_spans
                .iter()
                .find(|s| s.name == "client.root_op")
                .expect("client.root_op exported");
            let trace_a = client_root.span_context.trace_id();
            assert_ne!(trace_a, TraceId::INVALID);
            assert_eq!(client_root.parent_span_id, SpanId::INVALID);

            let client_call_a = client_spans
                .iter()
                .find(|s| {
                    s.name == "ActriumPeerSession.call"
                        && s.parent_span_id == client_root.span_context.span_id()
                })
                .expect("ActriumPeerSession.call inherits client.root_op");
            assert_eq!(client_call_a.span_context.trace_id(), trace_a);

            let primary_work_a = primary_spans
                .iter()
                .find(|s| {
                    s.name == "primary_service.dispatch" && has_attr(s, "tag", "inherited-call")
                })
                .expect("primary_service.dispatch for inherited-call");
            assert_eq!(primary_work_a.span_context.trace_id(), trace_a);
            let primary_recv_a = primary_spans
                .iter()
                .find(|s| {
                    s.name == "ActrNode.mailbox_receive"
                        && s.span_context.span_id() == primary_work_a.parent_span_id
                })
                .expect("primary ActrNode.mailbox_receive is parent of primary_service.dispatch");
            assert_eq!(primary_recv_a.span_context.trace_id(), trace_a);
            assert_eq!(
                primary_recv_a.parent_span_id,
                client_call_a.span_context.span_id(),
                "primary mailbox_receive must parent directly to client ActriumPeerSession.call"
            );

            let dep_work_a = dep_spans
                .iter()
                .find(|s| {
                    s.name == "dependency_service.dispatch" && has_attr(s, "tag", "inherited-call")
                })
                .expect("dependency_service.dispatch for inherited-call");
            assert_eq!(dep_work_a.span_context.trace_id(), trace_a);
            let dep_recv_a = dep_spans
                .iter()
                .find(|s| {
                    s.name == "ActrNode.mailbox_receive"
                        && s.span_context.span_id() == dep_work_a.parent_span_id
                })
                .expect(
                    "dependency ActrNode.mailbox_receive is parent of dependency_service.dispatch",
                );
            assert_eq!(dep_recv_a.span_context.trace_id(), trace_a);

            let primary_out_a = primary_spans
                .iter()
                .find(|s| {
                    s.name == "RuntimeContext.call_raw"
                        && s.span_context.span_id() == dep_recv_a.parent_span_id
                })
                .expect(
                    "dependency mailbox_receive must parent to primary RuntimeContext.call_raw",
                );
            assert_eq!(primary_out_a.span_context.trace_id(), trace_a);
            assert!(
                is_ancestor(
                    &primary_spans,
                    primary_work_a.span_context.span_id(),
                    primary_out_a.parent_span_id
                ),
                "primary RuntimeContext.call_raw must descend from primary_service.dispatch"
            );

            // Verify Case B (`direct-call`): created root ActriumPeerSession.call -> Primary -> Dependency
            let primary_work_b = primary_spans
                .iter()
                .find(|s| s.name == "primary_service.dispatch" && has_attr(s, "tag", "direct-call"))
                .expect("primary_service.dispatch for direct-call");
            let trace_b = primary_work_b.span_context.trace_id();
            assert_ne!(trace_b, TraceId::INVALID);
            assert_ne!(trace_b, trace_a);

            let client_call_b = client_spans
                .iter()
                .find(|s| {
                    s.name == "ActriumPeerSession.call" && s.span_context.trace_id() == trace_b
                })
                .expect("direct ActriumPeerSession.call creates root client span");
            assert_eq!(client_call_b.parent_span_id, SpanId::INVALID);

            let primary_recv_b = primary_spans
                .iter()
                .find(|s| {
                    s.name == "ActrNode.mailbox_receive"
                        && s.span_context.span_id() == primary_work_b.parent_span_id
                })
                .expect("primary mailbox_receive for direct-call");
            assert_eq!(
                primary_recv_b.parent_span_id,
                client_call_b.span_context.span_id()
            );

            let dep_work_b = dep_spans
                .iter()
                .find(|s| {
                    s.name == "dependency_service.dispatch" && has_attr(s, "tag", "direct-call")
                })
                .expect("dependency_service.dispatch for direct-call");
            assert_eq!(dep_work_b.span_context.trace_id(), trace_b);
            let dep_recv_b = dep_spans
                .iter()
                .find(|s| {
                    s.name == "ActrNode.mailbox_receive"
                        && s.span_context.span_id() == dep_work_b.parent_span_id
                })
                .expect("dependency mailbox_receive for direct-call");
            let primary_out_b = primary_spans
                .iter()
                .find(|s| {
                    s.name == "RuntimeContext.call_raw"
                        && s.span_context.span_id() == dep_recv_b.parent_span_id
                })
                .expect("dependency mailbox_receive parents to primary call_raw for direct-call");
            assert!(is_ancestor(
                &primary_spans,
                primary_work_b.span_context.span_id(),
                primary_out_b.parent_span_id
            ));

            // Verify Case C (`direct-tell`): ActriumPeerSession.tell -> Primary -> Dependency
            let primary_work_c = primary_spans
                .iter()
                .find(|s| s.name == "primary_service.dispatch" && has_attr(s, "tag", "direct-tell"))
                .expect("primary_service.dispatch for direct-tell");
            let trace_c = primary_work_c.span_context.trace_id();
            assert_ne!(trace_c, TraceId::INVALID);
            assert_ne!(trace_c, trace_a);
            assert_ne!(trace_c, trace_b);

            let client_tell_c = client_spans
                .iter()
                .find(|s| {
                    s.name == "ActriumPeerSession.tell" && s.span_context.trace_id() == trace_c
                })
                .expect("ActriumPeerSession.tell creates client span");
            assert_eq!(client_tell_c.parent_span_id, SpanId::INVALID);

            let primary_recv_c = primary_spans
                .iter()
                .find(|s| {
                    s.name == "ActrNode.mailbox_receive"
                        && s.span_context.span_id() == primary_work_c.parent_span_id
                })
                .expect("primary mailbox_receive for direct-tell");
            assert_eq!(
                primary_recv_c.parent_span_id,
                client_tell_c.span_context.span_id()
            );

            let dep_work_c = dep_spans
                .iter()
                .find(|s| {
                    s.name == "dependency_service.dispatch" && has_attr(s, "tag", "direct-tell")
                })
                .expect("dependency_service.dispatch for direct-tell");
            assert_eq!(dep_work_c.span_context.trace_id(), trace_c);
            let dep_recv_c = dep_spans
                .iter()
                .find(|s| {
                    s.name == "ActrNode.mailbox_receive"
                        && s.span_context.span_id() == dep_work_c.parent_span_id
                })
                .expect("dependency mailbox_receive for direct-tell");
            assert_eq!(dep_recv_c.span_context.trace_id(), trace_c);
            assert!(
                is_ancestor(
                    &primary_spans,
                    primary_work_c.span_context.span_id(),
                    dep_recv_c.parent_span_id
                ),
                "dependency mailbox_receive must descend from primary_service.dispatch for direct-tell"
            );
        });
    });
}

#[cfg(all(feature = "opentelemetry", feature = "test-utils"))]
#[test]
fn profile_exporters_strip_host_otlp_headers_across_http_and_grpc_while_preserving_operator_config()
{
    const MODE_VAR: &str = "ACTR_TEST_OTLP_HEADER_ISOLATION_MODE";
    const TEST_FILTER: &str = "observability::tests::profile_exporters_strip_host_otlp_headers_across_http_and_grpc_while_preserving_operator_config";

    let Some(mode) = std::env::var(MODE_VAR).ok() else {
        // Run in isolated child processes so setting `OTEL_EXPORTER_OTLP_*_HEADERS`
        // never mutates the parent test runner's process-wide environment or races
        // with sibling tests.
        let exe = std::env::current_exe().expect("locate current test executable");
        for child_mode in ["global_only", "global_and_signal"] {
            let mut cmd = std::process::Command::new(&exe);
            cmd.args([TEST_FILTER, "--exact", "--nocapture"])
                .env(MODE_VAR, child_mode)
                .env(
                    "OTEL_EXPORTER_OTLP_HEADERS",
                    "authorization=Bearer dummy-global-collector-a,x-host-global=global-collector-a,x-binary-meta-bin=YWJj,user-agent=host-ua-collector-a",
                );
            for cleared in [
                "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
                "OTEL_EXPORTER_OTLP_LOGS_HEADERS",
                "OTEL_EXPORTER_OTLP_METRICS_HEADERS",
                "OTEL_EXPORTER_OTLP_COMPRESSION",
                "OTEL_EXPORTER_OTLP_TRACES_COMPRESSION",
                "OTEL_EXPORTER_OTLP_LOGS_COMPRESSION",
                "OTEL_EXPORTER_OTLP_METRICS_COMPRESSION",
                "OTEL_EXPORTER_OTLP_PROTOCOL",
                "OTEL_EXPORTER_OTLP_TRACES_PROTOCOL",
                "OTEL_EXPORTER_OTLP_LOGS_PROTOCOL",
                "OTEL_EXPORTER_OTLP_METRICS_PROTOCOL",
                "OTEL_EXPORTER_OTLP_ENDPOINT",
                "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT",
                "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
            ] {
                cmd.env_remove(cleared);
            }
            if child_mode == "global_and_signal" {
                cmd.env(
                    "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
                    "authorization=Bearer dummy-traces-collector-a,x-host-traces=traces-collector-a",
                )
                .env(
                    "OTEL_EXPORTER_OTLP_LOGS_HEADERS",
                    "authorization=Bearer dummy-logs-collector-a,x-host-logs=logs-collector-a",
                )
                .env(
                    "OTEL_EXPORTER_OTLP_METRICS_HEADERS",
                    "authorization=Bearer dummy-metrics-collector-a,x-host-metrics=metrics-collector-a",
                );
            }
            let output = cmd.output().expect("spawn isolated OTLP header child test");
            assert!(
                output.status.success(),
                "isolated OTLP header child ({child_mode}) failed (status={}):\nstdout:\n{}\nstderr:\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    };

    use bytes::Buf as _;
    use opentelemetry::logs::{LogRecord as _, Logger as _, LoggerProvider as _, Severity};
    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry::trace::Tracer as _;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Clone, Default)]
    struct RawEmptyGrpcCodec;

    #[derive(Default)]
    struct RawEmptyEncoder;

    impl tonic::codec::Encoder for RawEmptyEncoder {
        type Item = ();
        type Error = tonic::Status;

        fn encode(
            &mut self,
            _item: Self::Item,
            _dst: &mut tonic::codec::EncodeBuf<'_>,
        ) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct RawEmptyDecoder;

    impl tonic::codec::Decoder for RawEmptyDecoder {
        type Item = ();
        type Error = tonic::Status;

        fn decode(
            &mut self,
            src: &mut tonic::codec::DecodeBuf<'_>,
        ) -> Result<Option<Self::Item>, Self::Error> {
            let remaining = src.remaining();
            src.advance(remaining);
            Ok(Some(()))
        }
    }

    impl tonic::codec::Codec for RawEmptyGrpcCodec {
        type Encode = ();
        type Decode = ();
        type Encoder = RawEmptyEncoder;
        type Decoder = RawEmptyDecoder;

        fn encoder(&mut self) -> Self::Encoder {
            RawEmptyEncoder
        }

        fn decoder(&mut self) -> Self::Decoder {
            RawEmptyDecoder
        }
    }

    struct EmptyUnarySvc;

    impl tonic::server::UnaryService<()> for EmptyUnarySvc {
        type Response = ();
        type Future = std::pin::Pin<
            Box<dyn Future<Output = Result<tonic::Response<()>, tonic::Status>> + Send>,
        >;

        fn call(&mut self, _request: tonic::Request<()>) -> Self::Future {
            Box::pin(async { Ok(tonic::Response::new(())) })
        }
    }

    type CapturedRequests = Arc<Mutex<Vec<(String, BTreeMap<String, String>)>>>;

    fn export_all_three_signals(
        config: &ObservabilityConfig,
        test_options: Option<&TestPublicClientOptions>,
    ) {
        let log_exporter =
            build_log_exporter_inner(config, test_options).expect("build OTLP log exporter");
        let logger_provider = SdkLoggerProvider::builder()
            .with_simple_exporter(log_exporter)
            .build();
        {
            let logger = logger_provider.logger("header-isolation-test");
            let mut record = logger.create_log_record();
            record.set_severity_number(Severity::Info);
            record.set_body("header-isolation-log".into());
            logger.emit(record);
        }
        logger_provider
            .shutdown()
            .expect("flush and shut down OTLP log provider");

        let span_exporter =
            build_span_exporter_inner(config, test_options).expect("build OTLP span exporter");
        let tracer_provider = SdkTracerProvider::builder()
            .with_simple_exporter(span_exporter)
            .build();
        {
            let tracer = tracer_provider.tracer("header-isolation-test");
            let mut span = tracer.start("header-isolation-span");
            opentelemetry::trace::Span::end(&mut span);
        }
        tracer_provider
            .shutdown()
            .expect("flush and shut down OTLP tracer provider");

        let metric_exporter =
            build_metric_exporter_inner(config, test_options).expect("build OTLP metric exporter");
        let reader = opentelemetry_sdk::metrics::PeriodicReader::builder(metric_exporter).build();
        let meter_provider = SdkMeterProvider::builder().with_reader(reader).build();
        let counter = meter_provider
            .meter("header-isolation-test")
            .u64_counter("header_isolation_counter")
            .build();
        counter.add(1, &[]);
        meter_provider
            .force_flush()
            .expect("force_flush OTLP meter provider");
        meter_provider
            .shutdown()
            .expect("shut down OTLP meter provider");
    }

    fn assert_no_host_headers_leaked(
        captured: &[(String, BTreeMap<String, String>)],
        expected_paths: &[&str],
        transport_label: &str,
    ) {
        for expected in expected_paths {
            assert!(
                captured.iter().any(|(path, _)| path == expected),
                "Profile {transport_label} collector did not receive expected signal path {expected}; got {:?}",
                captured.iter().map(|(p, _)| p).collect::<Vec<_>>()
            );
        }
        for (path, headers) in captured {
            for forbidden_key in [
                "authorization",
                "x-host-global",
                "x-binary-meta-bin",
                "x-host-traces",
                "x-host-logs",
                "x-host-metrics",
            ] {
                assert!(
                    !headers.contains_key(forbidden_key),
                    "Profile {transport_label} request to {path} leaked host header '{forbidden_key}'"
                );
            }
            if let Some(ua) = headers.get("user-agent") {
                assert!(
                    !ua.contains("host-ua-collector-a"),
                    "Profile {transport_label} request to {path} leaked host user-agent override"
                );
            }
        }
    }

    fn assert_operator_headers_preserved(
        captured: &[(String, BTreeMap<String, String>)],
        mode: &str,
        traces_path: &str,
        logs_path: &str,
        metrics_path: &str,
        transport_label: &str,
    ) {
        let find_headers = |target_path: &str| -> &BTreeMap<String, String> {
            &captured
                .iter()
                .find(|(path, _)| path == target_path)
                .unwrap_or_else(|| {
                    panic!("operator {transport_label} collector missing path {target_path}")
                })
                .1
        };
        let traces_hdrs = find_headers(traces_path);
        let logs_hdrs = find_headers(logs_path);
        let metrics_hdrs = find_headers(metrics_path);

        if mode == "global_only" {
            for hdrs in [traces_hdrs, logs_hdrs, metrics_hdrs] {
                assert_eq!(
                    hdrs.get("authorization").map(String::as_str),
                    Some("Bearer dummy-global-collector-a"),
                    "operator {transport_label} must preserve global authorization header"
                );
                assert_eq!(
                    hdrs.get("x-host-global").map(String::as_str),
                    Some("global-collector-a"),
                    "operator {transport_label} must preserve global custom header"
                );
            }
        } else {
            assert_eq!(
                traces_hdrs.get("authorization").map(String::as_str),
                Some("Bearer dummy-traces-collector-a"),
                "operator {transport_label} traces must preserve signal-specific authorization"
            );
            assert_eq!(
                traces_hdrs.get("x-host-traces").map(String::as_str),
                Some("traces-collector-a")
            );
            assert_eq!(
                logs_hdrs.get("authorization").map(String::as_str),
                Some("Bearer dummy-logs-collector-a"),
                "operator {transport_label} logs must preserve signal-specific authorization"
            );
            assert_eq!(
                logs_hdrs.get("x-host-logs").map(String::as_str),
                Some("logs-collector-a")
            );
            assert_eq!(
                metrics_hdrs.get("authorization").map(String::as_str),
                Some("Bearer dummy-metrics-collector-a"),
                "operator {transport_label} metrics must preserve signal-specific authorization"
            );
            assert_eq!(
                metrics_hdrs.get("x-host-metrics").map(String::as_str),
                Some("metrics-collector-a")
            );
        }
    }

    crate::wire::ensure_tls_provider();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async move {
        let certified =
            rcgen::generate_simple_self_signed(vec!["collector.otel.example.test".to_string()])
                .expect("generate self-signed test cert");
        let cert_pem = certified.cert.pem().into_bytes();
        let key_pem = certified.signing_key.serialize_pem().into_bytes();
        let cert_der = rustls_pki_types::CertificateDer::from(certified.cert.der().to_vec());
        let key_der =
            rustls_pki_types::PrivateKeyDer::Pkcs8(certified.signing_key.serialize_der().into());

        // 1. Profile OTLP/HTTP collector (TLS, `enforce_public_destination = true`)
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let http_tls_cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der], key_der)
            .unwrap();
        let http_tls_acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(http_tls_cfg));
        let profile_http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let profile_http_addr = profile_http_listener.local_addr().unwrap();
        let profile_http_captured: CapturedRequests = Arc::new(Mutex::new(Vec::new()));
        let profile_http_captured_srv = Arc::clone(&profile_http_captured);
        let profile_http_srv = tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = profile_http_listener.accept().await else {
                    break;
                };
                let acceptor = http_tls_acceptor.clone();
                let captured = Arc::clone(&profile_http_captured_srv);
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut raw = Vec::with_capacity(4096);
                    let mut chunk = [0u8; 2048];
                    let header_end = loop {
                        let Ok(n) = tls.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]);
                    let mut path = String::new();
                    let mut headers = BTreeMap::new();
                    let mut content_len = 0usize;
                    for (idx, line) in head.lines().enumerate() {
                        if idx == 0 {
                            if let Some(p) = line.split_whitespace().nth(1) {
                                path = p.to_string();
                            }
                        } else if let Some((k, v)) = line.split_once(':') {
                            let key = k.trim().to_ascii_lowercase();
                            let val = v.trim().to_string();
                            if key == "content-length" {
                                content_len = val.parse().unwrap_or(0);
                            }
                            headers.insert(key, val);
                        }
                    }
                    while raw.len() < header_end + content_len {
                        let Ok(n) = tls.read(&mut chunk).await else {
                            break;
                        };
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&chunk[..n]);
                    }
                    captured.lock().unwrap().push((path, headers));
                    let _ = tls
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                    let _ = tls.shutdown().await;
                });
            }
        });

        let profile_http_opts = TestPublicClientOptions {
            dns_override: Some(Arc::new(move |host, _port| {
                assert_eq!(host, "collector.otel.example.test");
                Ok(vec![profile_http_addr])
            })),
            allowed_fixture: Some(("collector.otel.example.test".to_string(), profile_http_addr)),
            extra_root_pem: Some(cert_pem.clone()),
            ..Default::default()
        };
        let profile_http_cfg = ObservabilityConfig {
            tracing_enabled: true,
            logs_enabled: true,
            tracing_endpoint: format!(
                "otlp+https://collector.otel.example.test:{}",
                profile_http_addr.port()
            ),
            enforce_public_destination: true,
            ..cfg()
        };
        export_all_three_signals(&profile_http_cfg, Some(&profile_http_opts));
        profile_http_srv.abort();
        {
            let captured = profile_http_captured.lock().unwrap();
            assert_no_host_headers_leaked(
                &captured,
                &["/v1/logs", "/v1/traces", "/v1/metrics"],
                "HTTP",
            );
            for (_, hdrs) in captured.iter() {
                assert_eq!(
                    hdrs.get("content-type").map(String::as_str),
                    Some("application/x-protobuf")
                );
            }
        }

        // 2. Profile OTLP/gRPC collector (TLS HTTP/2, `enforce_public_destination = true`)
        let make_grpc_router = |captured: CapturedRequests| {
            axum::Router::new().fallback(move |req: axum::http::Request<axum::body::Body>| {
                let captured = Arc::clone(&captured);
                async move {
                    let path = req.uri().path().to_string();
                    let mut headers = BTreeMap::new();
                    for (k, v) in req.headers() {
                        headers.insert(
                            k.as_str().to_ascii_lowercase(),
                            String::from_utf8_lossy(v.as_bytes()).into_owned(),
                        );
                    }
                    captured.lock().unwrap().push((path, headers));
                    let mut grpc = tonic::server::Grpc::new(RawEmptyGrpcCodec);
                    grpc.unary(EmptyUnarySvc, req).await
                }
            })
        };

        let profile_grpc_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let profile_grpc_addr = profile_grpc_listener.local_addr().unwrap();
        let profile_grpc_captured: CapturedRequests = Arc::new(Mutex::new(Vec::new()));
        let (profile_grpc_stop_tx, profile_grpc_stop_rx) = tokio::sync::oneshot::channel::<()>();
        let profile_grpc_router = make_grpc_router(Arc::clone(&profile_grpc_captured));
        let server_identity = tonic::transport::Identity::from_pem(&cert_pem, &key_pem);
        let profile_grpc_srv = tokio::spawn(async move {
            tonic::transport::Server::builder()
                .tls_config(tonic::transport::ServerTlsConfig::new().identity(server_identity))
                .expect("configure test gRPC TLS server")
                .add_routes(tonic::service::Routes::from(profile_grpc_router))
                .serve_with_incoming_shutdown(
                    tokio_stream::wrappers::TcpListenerStream::new(profile_grpc_listener),
                    async {
                        let _ = profile_grpc_stop_rx.await;
                    },
                )
                .await
                .expect("run test gRPC TLS server");
        });

        let profile_grpc_opts = TestPublicClientOptions {
            dns_override: Some(Arc::new(move |host, _port| {
                assert_eq!(host, "collector.otel.example.test");
                Ok(vec![profile_grpc_addr])
            })),
            allowed_fixture: Some(("collector.otel.example.test".to_string(), profile_grpc_addr)),
            extra_root_pem: Some(cert_pem),
            ..Default::default()
        };
        let profile_grpc_cfg = ObservabilityConfig {
            tracing_enabled: true,
            logs_enabled: true,
            tracing_endpoint: format!(
                "https://collector.otel.example.test:{}",
                profile_grpc_addr.port()
            ),
            enforce_public_destination: true,
            ..cfg()
        };
        export_all_three_signals(&profile_grpc_cfg, Some(&profile_grpc_opts));
        let _ = profile_grpc_stop_tx.send(());
        let _ = profile_grpc_srv.await;
        {
            let captured = profile_grpc_captured.lock().unwrap();
            assert_no_host_headers_leaked(
                &captured,
                &[
                    "/opentelemetry.proto.collector.logs.v1.LogsService/Export",
                    "/opentelemetry.proto.collector.trace.v1.TraceService/Export",
                    "/opentelemetry.proto.collector.metrics.v1.MetricsService/Export",
                ],
                "gRPC",
            );
        }

        // 3. Standalone operator OTLP/HTTP (`enforce_public_destination = false`)
        // preserves global / signal-specific host headers.
        let operator_http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let operator_http_addr = operator_http_listener.local_addr().unwrap();
        let operator_http_captured: CapturedRequests = Arc::new(Mutex::new(Vec::new()));
        let operator_http_captured_srv = Arc::clone(&operator_http_captured);
        let operator_http_srv = tokio::spawn(async move {
            loop {
                let Ok((mut tcp, _)) = operator_http_listener.accept().await else {
                    break;
                };
                let captured = Arc::clone(&operator_http_captured_srv);
                tokio::spawn(async move {
                    let mut raw = Vec::with_capacity(4096);
                    let mut chunk = [0u8; 2048];
                    let header_end = loop {
                        let Ok(n) = tcp.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]);
                    let mut path = String::new();
                    let mut headers = BTreeMap::new();
                    let mut content_len = 0usize;
                    for (idx, line) in head.lines().enumerate() {
                        if idx == 0 {
                            if let Some(p) = line.split_whitespace().nth(1) {
                                path = p.to_string();
                            }
                        } else if let Some((k, v)) = line.split_once(':') {
                            let key = k.trim().to_ascii_lowercase();
                            let val = v.trim().to_string();
                            if key == "content-length" {
                                content_len = val.parse().unwrap_or(0);
                            }
                            headers.insert(key, val);
                        }
                    }
                    while raw.len() < header_end + content_len {
                        let Ok(n) = tcp.read(&mut chunk).await else {
                            break;
                        };
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&chunk[..n]);
                    }
                    captured.lock().unwrap().push((path, headers));
                    let _ = tcp
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                });
            }
        });
        let operator_http_cfg = ObservabilityConfig {
            tracing_enabled: true,
            logs_enabled: true,
            tracing_endpoint: format!("otlp+http://127.0.0.1:{}", operator_http_addr.port()),
            enforce_public_destination: false,
            ..cfg()
        };
        export_all_three_signals(&operator_http_cfg, None);
        operator_http_srv.abort();
        {
            let captured = operator_http_captured.lock().unwrap();
            assert_operator_headers_preserved(
                &captured,
                &mode,
                "/v1/traces",
                "/v1/logs",
                "/v1/metrics",
                "HTTP",
            );
        }

        // 4. Standalone operator OTLP/gRPC (`enforce_public_destination = false`)
        // preserves global / signal-specific host metadata headers.
        let operator_grpc_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let operator_grpc_addr = operator_grpc_listener.local_addr().unwrap();
        let operator_grpc_captured: CapturedRequests = Arc::new(Mutex::new(Vec::new()));
        let (operator_grpc_stop_tx, operator_grpc_stop_rx) = tokio::sync::oneshot::channel::<()>();
        let operator_grpc_router = make_grpc_router(Arc::clone(&operator_grpc_captured));
        let operator_grpc_srv = tokio::spawn(async move {
            tonic::transport::Server::builder()
                .add_routes(tonic::service::Routes::from(operator_grpc_router))
                .serve_with_incoming_shutdown(
                    tokio_stream::wrappers::TcpListenerStream::new(operator_grpc_listener),
                    async {
                        let _ = operator_grpc_stop_rx.await;
                    },
                )
                .await
                .expect("run test operator gRPC server");
        });
        let operator_grpc_cfg = ObservabilityConfig {
            tracing_enabled: true,
            logs_enabled: true,
            tracing_endpoint: format!("http://127.0.0.1:{}", operator_grpc_addr.port()),
            enforce_public_destination: false,
            ..cfg()
        };
        export_all_three_signals(&operator_grpc_cfg, None);
        let _ = operator_grpc_stop_tx.send(());
        let _ = operator_grpc_srv.await;
        {
            let captured = operator_grpc_captured.lock().unwrap();
            assert_operator_headers_preserved(
                &captured,
                &mode,
                "/opentelemetry.proto.collector.trace.v1.TraceService/Export",
                "/opentelemetry.proto.collector.logs.v1.LogsService/Export",
                "/opentelemetry.proto.collector.metrics.v1.MetricsService/Export",
                "gRPC",
            );
        }
    });
}

#[cfg(feature = "opentelemetry")]
struct SharedLogBuffer(Arc<std::sync::Mutex<Vec<u8>>>);

#[cfg(feature = "opentelemetry")]
struct SharedLogWriter(Arc<std::sync::Mutex<Vec<u8>>>);

#[cfg(feature = "opentelemetry")]
impl std::io::Write for SharedLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(feature = "opentelemetry")]
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedLogBuffer {
    type Writer = SharedLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        SharedLogWriter(Arc::clone(&self.0))
    }
}

#[cfg(feature = "opentelemetry")]
struct TestBatchHttpSession {
    guard: OtelSessionGuard,
    tracer_provider: SdkTracerProvider,
    logger_provider: SdkLoggerProvider,
    meter_provider: SdkMeterProvider,
    weak_runtimes: [std::sync::Weak<BackgroundTokioRuntime>; 3],
    inflight_counters: [Arc<std::sync::atomic::AtomicUsize>; 3],
}

#[cfg(feature = "opentelemetry")]
fn build_test_batch_http_session(
    config: &ObservabilityConfig,
    test_options: &TestPublicClientOptions,
) -> TestBatchHttpSession {
    let cancel_signal = tokio_util::sync::CancellationToken::new();
    let base_url =
        resolve_otlp_endpoint(&config.tracing_endpoint, config.ca_cert_path.is_some()).base_url;
    let long_delay = std::time::Duration::from_secs(60);

    let trace_client =
        build_http_client_with_cancel(config, Some(cancel_signal.clone()), Some(test_options))
            .expect("build trace HTTP client");
    let trace_weak_rt = trace_client.weak_runtime();
    let trace_inflight = trace_client.inflight_exports();
    let span_exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_http_client(trace_client)
        .with_endpoint(http_signal_endpoint(&base_url, "/v1/traces"))
        .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
        .build()
        .expect("build HTTP span exporter");
    let span_processor = opentelemetry_sdk::trace::BatchSpanProcessor::builder(span_exporter)
        .with_batch_config(
            opentelemetry_sdk::trace::BatchConfigBuilder::default()
                .with_scheduled_delay(long_delay)
                .build(),
        )
        .build();
    let tracer_provider = SdkTracerProvider::builder()
        .with_span_processor(span_processor)
        .build();

    let log_client =
        build_http_client_with_cancel(config, Some(cancel_signal.clone()), Some(test_options))
            .expect("build log HTTP client");
    let log_weak_rt = log_client.weak_runtime();
    let log_inflight = log_client.inflight_exports();
    let log_exporter = opentelemetry_otlp::LogExporter::builder()
        .with_http()
        .with_http_client(log_client)
        .with_endpoint(http_signal_endpoint(&base_url, "/v1/logs"))
        .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
        .build()
        .expect("build HTTP log exporter");
    let log_processor = opentelemetry_sdk::logs::BatchLogProcessor::builder(log_exporter)
        .with_batch_config(
            opentelemetry_sdk::logs::BatchConfigBuilder::default()
                .with_scheduled_delay(long_delay)
                .build(),
        )
        .build();
    let logger_provider = SdkLoggerProvider::builder()
        .with_log_processor(log_processor)
        .build();

    let metric_client =
        build_http_client_with_cancel(config, Some(cancel_signal.clone()), Some(test_options))
            .expect("build metric HTTP client");
    let metric_weak_rt = metric_client.weak_runtime();
    let metric_inflight = metric_client.inflight_exports();
    let metric_exporter = opentelemetry_otlp::MetricExporter::builder()
        .with_http()
        .with_http_client(metric_client)
        .with_endpoint(http_signal_endpoint(&base_url, "/v1/metrics"))
        .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
        .build()
        .expect("build HTTP metric exporter");
    let metric_reader = opentelemetry_sdk::metrics::PeriodicReader::builder(metric_exporter)
        .with_interval(long_delay)
        .build();
    let meter_provider = SdkMeterProvider::builder()
        .with_reader(metric_reader)
        .build();

    let guard = register_otel_session_with_providers_and_cancel(
        config,
        Some(tracer_provider.clone()),
        Some(logger_provider.clone()),
        Some(meter_provider.clone()),
        cancel_signal,
    );

    TestBatchHttpSession {
        guard,
        tracer_provider,
        logger_provider,
        meter_provider,
        weak_runtimes: [trace_weak_rt, log_weak_rt, metric_weak_rt],
        inflight_counters: [trace_inflight, log_inflight, metric_inflight],
    }
}

#[cfg(feature = "opentelemetry")]
async fn wait_for_exporter_workers_cleaned_up(
    weak_runtimes: &[std::sync::Weak<BackgroundTokioRuntime>],
    inflight_counters: &[Arc<std::sync::atomic::AtomicUsize>],
) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let all_inflight_zero = inflight_counters
            .iter()
            .all(|c| c.load(std::sync::atomic::Ordering::SeqCst) == 0);
        let all_runtimes_dropped = weak_runtimes.iter().all(|w| w.upgrade().is_none());
        if all_inflight_zero && all_runtimes_dropped {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "export workers or background runtimes still alive after shutdown (inflight={:?}, alive_runtimes={})",
            inflight_counters
                .iter()
                .map(|c| c.load(std::sync::atomic::Ordering::SeqCst))
                .collect::<Vec<_>>(),
            weak_runtimes
                .iter()
                .filter(|w| w.upgrade().is_some())
                .count()
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[cfg(feature = "opentelemetry")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn profile_http_exporter_aborts_stalled_response_reports_shutdown_failure_and_cleans_up_workers()
 {
    use opentelemetry::logs::{LogRecord as _, Logger as _, LoggerProvider as _, Severity};
    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry::trace::{Tracer as _, TracerProvider as _};
    use opentelemetry_http::HttpClient as _;
    use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const STALL_MID_CHUNKED_BODY: u8 = 0;
    const STALL_BEFORE_HEADERS: u8 = 1;

    crate::wire::ensure_tls_provider();
    let certified =
        rcgen::generate_simple_self_signed(vec!["collector.otel.example.test".to_string()])
            .expect("generate self-signed test cert");
    let cert_pem = certified.cert.pem().into_bytes();
    let cert_der = rustls_pki_types::CertificateDer::from(certified.cert.der().to_vec());
    let key_der =
        rustls_pki_types::PrivateKeyDer::Pkcs8(certified.signing_key.serialize_der().into());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_tls_cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .unwrap();
    let tls_acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_tls_cfg));
    let tls_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tls_addr = tls_listener.local_addr().unwrap();

    let stall_mode = Arc::new(AtomicU8::new(STALL_MID_CHUNKED_BODY));
    let accepted_requests = Arc::new(AtomicUsize::new(0));
    let client_disconnects = Arc::new(AtomicUsize::new(0));
    let stall_mode_srv = Arc::clone(&stall_mode);
    let accepted_requests_srv = Arc::clone(&accepted_requests);
    let client_disconnects_srv = Arc::clone(&client_disconnects);
    let server_task = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = tls_listener.accept().await else {
                break;
            };
            let acceptor = tls_acceptor.clone();
            let mode = stall_mode_srv.load(Ordering::SeqCst);
            let accepted = Arc::clone(&accepted_requests_srv);
            let disconnects = Arc::clone(&client_disconnects_srv);
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut raw = Vec::with_capacity(4096);
                let mut chunk = [0u8; 2048];
                let header_end = loop {
                    let Ok(n) = tls.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&raw[..header_end]);
                let mut content_len = 0usize;
                for line in head.lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                while raw.len() < header_end + content_len {
                    let Ok(n) = tls.read(&mut chunk).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&chunk[..n]);
                }
                accepted.fetch_add(1, Ordering::SeqCst);
                if mode == STALL_MID_CHUNKED_BODY {
                    // Send `200 OK` headers + first chunk, then stall forever
                    // without sending the terminating `0\r\n\r\n` chunk.
                    let _ = tls
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n",
                        )
                        .await;
                    let _ = tls.flush().await;
                }
                // Hold the stream open until the client aborts the connection.
                let mut probe = [0u8; 64];
                loop {
                    match tls.read(&mut probe).await {
                        Ok(0) | Err(_) => {
                            disconnects.fetch_add(1, Ordering::SeqCst);
                            break;
                        }
                        Ok(_) => {}
                    }
                }
            });
        }
    });

    let profile_cfg = ObservabilityConfig {
        tracing_enabled: true,
        logs_enabled: true,
        tracing_endpoint: format!(
            "otlp+https://collector.otel.example.test:{}",
            tls_addr.port()
        ),
        enforce_public_destination: true,
        ..cfg()
    };
    let fast_deadline_opts = TestPublicClientOptions {
        dns_override: Some(Arc::new(move |host, _port| {
            assert_eq!(host, "collector.otel.example.test");
            Ok(vec![tls_addr])
        })),
        allowed_fixture: Some(("collector.otel.example.test".to_string(), tls_addr)),
        extra_root_pem: Some(cert_pem.clone()),
        request_timeout: Some(std::time::Duration::from_millis(200)),
        ..Default::default()
    };

    // 1. Mid-chunked-body stall across all 3 signals (traces, logs, metrics):
    // total deadline covers connection through body completion, reports shutdown
    // failures via `tracing::warn!` and `try_shutdown()`, and cleans up workers.
    let TestBatchHttpSession {
        guard: otel_guard,
        tracer_provider,
        logger_provider,
        meter_provider,
        weak_runtimes,
        inflight_counters,
    } = build_test_batch_http_session(&profile_cfg, &fast_deadline_opts);

    {
        let tracer = tracer_provider.tracer("stalled-test");
        let mut span = tracer.start("stalled-span");
        opentelemetry::trace::Span::end(&mut span);

        let logger = logger_provider.logger("stalled-test");
        let mut record = logger.create_log_record();
        record.set_severity_number(Severity::Info);
        record.set_body("stalled-log".into());
        logger.emit(record);

        let counter = meter_provider
            .meter("stalled-test")
            .u64_counter("stalled_counter")
            .build();
        counter.add(1, &[]);
    }
    // Drop local provider clones so only `otel_guard` owns the providers and exporters.
    drop(tracer_provider);
    drop(logger_provider);
    drop(meter_provider);

    let warn_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let warn_buf_for_shutdown = Arc::clone(&warn_buf);
    let guard_for_shutdown = otel_guard.clone();
    let started = tokio::time::Instant::now();
    let shutdown_res = tokio::task::spawn_blocking(move || {
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .without_time()
            .with_writer(SharedLogBuffer(warn_buf_for_shutdown))
            .finish();
        tracing::subscriber::with_default(subscriber, || guard_for_shutdown.try_shutdown())
    })
    .await
    .expect("join session shutdown");
    let elapsed = started.elapsed();

    assert!(
        elapsed < std::time::Duration::from_secs(4),
        "200ms total request deadline should abort stalled chunked responses well before SDK 5s timeout (took {elapsed:?})"
    );
    let err_msg = shutdown_res
        .expect_err("stalled collector during session shutdown must return an error")
        .to_string();
    assert!(
        err_msg.contains("tracer_provider")
            && err_msg.contains("logger_provider")
            && err_msg.contains("meter_provider"),
        "expected all three signal failures in shutdown error, got: {err_msg}"
    );
    let warn_output = String::from_utf8_lossy(&warn_buf.lock().unwrap()).into_owned();
    for expected_warn in [
        "Failed to flush OpenTelemetry tracer provider during shutdown",
        "Failed to flush OpenTelemetry logger provider during shutdown",
        "Failed to shutdown OpenTelemetry meter provider",
    ] {
        assert!(
            warn_output.contains(expected_warn),
            "missing expected warning '{expected_warn}' in logs:\n{warn_output}"
        );
    }

    drop(otel_guard);
    wait_for_exporter_workers_cleaned_up(&weak_runtimes, &inflight_counters).await;
    assert!(
        accepted_requests.load(Ordering::SeqCst) >= 3,
        "collector should have observed all 3 signal export attempts"
    );
    let disconnect_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    while client_disconnects.load(Ordering::SeqCst) < 3 {
        assert!(
            tokio::time::Instant::now() < disconnect_deadline,
            "stalled collector sockets were not closed after worker cleanup"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    // 2. Session shutdown cancellation (`export_cancel`): even if an in-flight
    // export has a long remaining deadline when shutdown cancels exports, the
    // blocked worker aborts immediately and drops its runtime.
    stall_mode.store(STALL_BEFORE_HEADERS, Ordering::SeqCst);
    let cancel_signal = tokio_util::sync::CancellationToken::new();
    let long_deadline_opts = TestPublicClientOptions {
        dns_override: Some(Arc::new(move |host, _port| {
            assert_eq!(host, "collector.otel.example.test");
            Ok(vec![tls_addr])
        })),
        allowed_fixture: Some(("collector.otel.example.test".to_string(), tls_addr)),
        extra_root_pem: Some(cert_pem),
        request_timeout: Some(std::time::Duration::from_secs(30)),
        ..Default::default()
    };
    let stalled_client = build_http_client_with_cancel(
        &profile_cfg,
        Some(cancel_signal.clone()),
        Some(&long_deadline_opts),
    )
    .expect("build cancellable HTTP client");
    let cancel_weak_rt = stalled_client.weak_runtime();
    let cancel_inflight = stalled_client.inflight_exports();
    let req = opentelemetry_http::Request::builder()
        .method("POST")
        .uri(format!(
            "https://collector.otel.example.test:{}/v1/traces",
            tls_addr.port()
        ))
        .header("content-type", "application/x-protobuf")
        .body(opentelemetry_http::Bytes::from_static(b"stalled-otlp"))
        .unwrap();
    let export_join = tokio::spawn(async move { stalled_client.send_bytes(req).await });
    let inflight_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    while cancel_inflight.load(Ordering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < inflight_deadline,
            "export never entered in-flight state"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }

    let cancel_started = tokio::time::Instant::now();
    cancel_signal.cancel();
    let cancelled_res = export_join.await.expect("join cancelled export");
    assert!(
        cancelled_res.is_err(),
        "cancelled in-flight export must return Err"
    );
    assert!(
        cancel_started.elapsed() < std::time::Duration::from_secs(1),
        "cancellation should abort blocked HTTP export immediately"
    );
    wait_for_exporter_workers_cleaned_up(&[cancel_weak_rt], &[cancel_inflight]).await;

    server_task.abort();
}

#[cfg(feature = "opentelemetry")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn profile_http_exporter_rejects_oversized_chunked_response_while_preserving_operator_config()
{
    use opentelemetry::logs::{LogRecord as _, Logger as _, LoggerProvider as _, Severity};
    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry::trace::{Tracer as _, TracerProvider as _};
    use opentelemetry_http::HttpClient as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn write_chunked_body<W: tokio::io::AsyncWrite + Unpin>(
        writer: &mut W,
        total_bytes: usize,
        chunk_size: usize,
    ) {
        let _ = writer
            .write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            )
            .await;
        let payload = vec![b'x'; chunk_size];
        let mut remaining = total_bytes;
        while remaining > 0 {
            let n = remaining.min(chunk_size);
            let header = format!("{n:X}\r\n");
            if writer.write_all(header.as_bytes()).await.is_err() {
                return;
            }
            if writer.write_all(&payload[..n]).await.is_err() {
                return;
            }
            if writer.write_all(b"\r\n").await.is_err() {
                return;
            }
            remaining -= n;
        }
        let _ = writer.write_all(b"0\r\n\r\n").await;
        let _ = writer.flush().await;
    }

    crate::wire::ensure_tls_provider();
    let certified =
        rcgen::generate_simple_self_signed(vec!["collector.otel.example.test".to_string()])
            .expect("generate self-signed test cert");
    let cert_pem = certified.cert.pem().into_bytes();
    let cert_der = rustls_pki_types::CertificateDer::from(certified.cert.der().to_vec());
    let key_der =
        rustls_pki_types::PrivateKeyDer::Pkcs8(certified.signing_key.serialize_der().into());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_tls_cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .unwrap();
    let tls_acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_tls_cfg));
    let tls_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tls_addr = tls_listener.local_addr().unwrap();

    let oversized_len = PROFILE_OTLP_HTTP_MAX_RESPONSE_BYTES * 2; // 128 KiB > 64 KiB cap
    let response_len = Arc::new(AtomicUsize::new(oversized_len));
    let response_len_srv = Arc::clone(&response_len);
    let tls_server_task = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = tls_listener.accept().await else {
                break;
            };
            let acceptor = tls_acceptor.clone();
            let total_bytes = response_len_srv.load(Ordering::SeqCst);
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut raw = Vec::with_capacity(4096);
                let mut buf = [0u8; 2048];
                let header_end = loop {
                    let Ok(n) = tls.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&raw[..header_end]);
                let mut content_len = 0usize;
                for line in head.lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                while raw.len() < header_end + content_len {
                    let Ok(n) = tls.read(&mut buf).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                }
                write_chunked_body(&mut tls, total_bytes, 8 * 1024).await;
                let _ = tls.shutdown().await;
            });
        }
    });

    let profile_cfg = ObservabilityConfig {
        tracing_enabled: true,
        logs_enabled: true,
        tracing_endpoint: format!(
            "otlp+https://collector.otel.example.test:{}",
            tls_addr.port()
        ),
        enforce_public_destination: true,
        ..cfg()
    };
    let profile_opts = TestPublicClientOptions {
        dns_override: Some(Arc::new(move |host, _port| {
            assert_eq!(host, "collector.otel.example.test");
            Ok(vec![tls_addr])
        })),
        allowed_fixture: Some(("collector.otel.example.test".to_string(), tls_addr)),
        extra_root_pem: Some(cert_pem),
        ..Default::default()
    };

    // 1. Oversized chunked `200 OK` response (128 KiB > 64 KiB cap, no Content-Length):
    // rejected across all 3 batch signal exporters, reported on shutdown, and
    // export workers + runtimes are cleaned up after shutdown.
    let TestBatchHttpSession {
        guard: otel_guard,
        tracer_provider,
        logger_provider,
        meter_provider,
        weak_runtimes,
        inflight_counters,
    } = build_test_batch_http_session(&profile_cfg, &profile_opts);

    {
        let tracer = tracer_provider.tracer("oversized-test");
        let mut span = tracer.start("oversized-span");
        opentelemetry::trace::Span::end(&mut span);

        let logger = logger_provider.logger("oversized-test");
        let mut record = logger.create_log_record();
        record.set_severity_number(Severity::Info);
        record.set_body("oversized-log".into());
        logger.emit(record);

        let counter = meter_provider
            .meter("oversized-test")
            .u64_counter("oversized_counter")
            .build();
        counter.add(1, &[]);
    }
    drop(tracer_provider);
    drop(logger_provider);
    drop(meter_provider);

    let warn_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let warn_buf_for_shutdown = Arc::clone(&warn_buf);
    let guard_for_shutdown = otel_guard.clone();
    let shutdown_res = tokio::task::spawn_blocking(move || {
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .without_time()
            .with_writer(SharedLogBuffer(warn_buf_for_shutdown))
            .finish();
        tracing::subscriber::with_default(subscriber, || guard_for_shutdown.try_shutdown())
    })
    .await
    .expect("join oversized session shutdown");

    let err_msg = shutdown_res
        .expect_err("oversized chunked collector response must fail session shutdown")
        .to_string();
    assert!(
        err_msg.contains("tracer_provider")
            && err_msg.contains("logger_provider")
            && err_msg.contains("meter_provider"),
        "expected all three signal providers to report shutdown failure, got: {err_msg}"
    );
    let warn_output = String::from_utf8_lossy(&warn_buf.lock().unwrap()).into_owned();
    assert!(
        warn_output.contains("Failed to flush OpenTelemetry tracer provider during shutdown")
            && warn_output
                .contains("Failed to flush OpenTelemetry logger provider during shutdown")
            && warn_output.contains("Failed to shutdown OpenTelemetry meter provider"),
        "expected warnings for all three failed signal providers, got:\n{warn_output}"
    );

    drop(otel_guard);
    wait_for_exporter_workers_cleaned_up(&weak_runtimes, &inflight_counters).await;

    // Verify the direct `OtlpHttpClient::send_bytes` error explicitly reports the 64 KiB cap
    // (`opentelemetry-otlp` collapses `HttpError` messages into `"network error"` at the SDK boundary).
    let profile_client =
        build_http_client_inner(&profile_cfg, Some(&profile_opts)).expect("build Profile client");
    let oversized_req = opentelemetry_http::Request::builder()
        .method("POST")
        .uri(format!(
            "https://collector.otel.example.test:{}/v1/traces",
            tls_addr.port()
        ))
        .header("content-type", "application/x-protobuf")
        .body(opentelemetry_http::Bytes::from_static(b"otlp"))
        .unwrap();
    let direct_err = profile_client
        .send_bytes(oversized_req)
        .await
        .expect_err("oversized chunked response must be rejected by OtlpHttpClient");
    assert!(
        direct_err.to_string().contains("exceeds 65536-byte limit"),
        "expected 64 KiB cap error from OtlpHttpClient, got: {direct_err}"
    );

    // 2. Bounded chunked response within the 64 KiB cap (4 KiB) still succeeds on Profile HTTP.
    response_len.store(4 * 1024, Ordering::SeqCst);
    let bounded_req = opentelemetry_http::Request::builder()
        .method("POST")
        .uri(format!(
            "https://collector.otel.example.test:{}/v1/traces",
            tls_addr.port()
        ))
        .header("content-type", "application/x-protobuf")
        .body(opentelemetry_http::Bytes::from_static(b"otlp"))
        .unwrap();
    let bounded_resp = profile_client
        .send_bytes(bounded_req)
        .await
        .expect("chunked response within 64 KiB limit must succeed");
    assert_eq!(bounded_resp.body().len(), 4 * 1024);

    tls_server_task.abort();

    // 3. Standalone operator mode (`enforce_public_destination = false`) remains unchanged:
    // no Profile 64 KiB response cap or Profile deadline override is imposed.
    let operator_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let operator_addr = operator_listener.local_addr().unwrap();
    let operator_srv = tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = operator_listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut raw = Vec::with_capacity(4096);
                let mut buf = [0u8; 2048];
                let header_end = loop {
                    let Ok(n) = tcp.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&raw[..header_end]);
                let mut content_len = 0usize;
                for line in head.lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                while raw.len() < header_end + content_len {
                    let Ok(n) = tcp.read(&mut buf).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                }
                write_chunked_body(&mut tcp, oversized_len, 8 * 1024).await;
                let _ = tcp.shutdown().await;
            });
        }
    });

    let operator_cfg = ObservabilityConfig {
        tracing_enabled: true,
        logs_enabled: true,
        tracing_endpoint: format!("otlp+http://127.0.0.1:{}", operator_addr.port()),
        enforce_public_destination: false,
        ..cfg()
    };
    let operator_client =
        build_http_client_inner(&operator_cfg, None).expect("build operator HTTP client");
    assert!(
        operator_client.request_timeout.is_none() && operator_client.max_response_bytes.is_none(),
        "standalone operator HTTP client must not enable Profile deadline or body cap"
    );
    let operator_req = opentelemetry_http::Request::builder()
        .method("POST")
        .uri(format!(
            "http://127.0.0.1:{}/v1/traces",
            operator_addr.port()
        ))
        .header("content-type", "application/x-protobuf")
        .body(opentelemetry_http::Bytes::from_static(b"operator-otlp"))
        .unwrap();
    let operator_resp = operator_client
        .send_bytes(operator_req)
        .await
        .expect("standalone operator HTTP client must accept 128 KiB chunked response");
    assert_eq!(operator_resp.body().len(), oversized_len);

    operator_srv.abort();
}
