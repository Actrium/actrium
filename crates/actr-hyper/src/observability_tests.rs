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
