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
