//! Observability module for logging and tracing initialization.
//!
//! This module provides unified initialization for logging (via `tracing`) and
//! optional distributed tracing (via OpenTelemetry). It supports injecting
//! custom platform-specific layers (e.g., Android Logcat, iOS os_log) while
//! providing a sensible default (stderr fmt layer) when none is provided.

use actr_config::ObservabilityConfig;
use actr_protocol::ActrResult;
#[cfg(feature = "opentelemetry")]
use opentelemetry::{KeyValue, trace::TracerProvider as _};
#[cfg(feature = "opentelemetry")]
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
#[cfg(feature = "opentelemetry")]
use opentelemetry_http::{Bytes, HttpClient, HttpError, Request, Response};
#[cfg(feature = "opentelemetry")]
use opentelemetry_otlp::tonic_types::transport::{Certificate, ClientTlsConfig};
#[cfg(feature = "opentelemetry")]
use opentelemetry_otlp::{WithExportConfig, WithHttpConfig, WithTonicConfig};
#[cfg(feature = "opentelemetry")]
use opentelemetry_sdk::{
    logs::SdkLoggerProvider,
    metrics::{PeriodicReader, SdkMeterProvider},
    propagation::TraceContextPropagator,
    resource::Resource,
    trace::SdkTracerProvider,
};
#[cfg(feature = "opentelemetry")]
use tracing_subscriber::filter::Targets;
use tracing_subscriber::{
    Layer, filter::EnvFilter, fmt, layer::SubscriberExt, prelude::*, registry::LookupSpan,
};

/// Type alias for a boxed tracing layer that can be dynamically composed.
///
/// Platform-specific bindings (e.g., `libactr` for Swift/Kotlin) can create
/// layers using `tracing-android` or `tracing-oslog` and pass them here.
type BoxedLayer<S> = Box<dyn Layer<S> + Send + Sync + 'static>;

/// Guard for observability resources. Shuts down tracing exporter on drop.
#[derive(Default)]
pub struct ObservabilityGuard {
    #[cfg(feature = "opentelemetry")]
    tracer_provider: Option<SdkTracerProvider>,
    #[cfg(feature = "opentelemetry")]
    logger_provider: Option<SdkLoggerProvider>,
    #[cfg(feature = "opentelemetry")]
    meter_provider: Option<SdkMeterProvider>,
}

impl Drop for ObservabilityGuard {
    fn drop(&mut self) {
        #[cfg(feature = "opentelemetry")]
        {
            if let Some(provider) = self.tracer_provider.take() {
                if let Err(err) = provider.shutdown() {
                    tracing::warn!("Failed to shutdown tracer provider: {err:?}");
                }
            }
            if let Some(provider) = self.logger_provider.take() {
                if let Err(err) = provider.shutdown() {
                    tracing::warn!("Failed to shutdown logger provider: {err:?}");
                }
            }
            if let Some(provider) = self.meter_provider.take() {
                if let Err(err) = provider.shutdown() {
                    tracing::warn!("Failed to shutdown meter provider: {err:?}");
                }
            }
        }
    }
}

/// Initialize logging + (optional) tracing subscriber with default fmt layer.
///
/// This is the original API for backward compatibility. It uses a stderr-based
/// fmt layer for local logging output.
///
/// - `RUST_LOG` wins over configured level; fallback to `info` if unset.
/// - Tracing exporter only activates when both the `opentelemetry` feature is enabled and
///   `cfg.tracing_enabled` is true.
/// - Invalid endpoints fail fast; runtime delivery errors log but do not abort.
pub fn init_observability(
    cfg: &actr_config::ObservabilityConfig,
) -> ActrResult<ObservabilityGuard> {
    init_observability_with_layer(cfg, None::<BoxedLayer<tracing_subscriber::Registry>>)
}

/// Initialize logging + (optional) tracing subscriber with a custom platform layer.
///
/// This extended API allows platform-specific bindings to inject their own
/// logging layer (e.g., `tracing-android` for Logcat, `tracing-oslog` for Apple).
///
/// # Arguments
///
/// * `cfg` - Observability configuration (filter level, OTel settings)
/// * `platform_layer` - Optional custom layer for platform-specific logging.
///   If `None`, a default `fmt::layer()` outputting to stderr will be used.
///
/// # Example
///
/// ```rust,ignore
/// // In libactr for Android:
/// let android_layer = tracing_android::layer("actr")
///     .expect("Failed to create Android layer");
/// let guard = init_observability_with_layer(&cfg, Some(android_layer.boxed()))?;
/// ```
pub fn init_observability_with_layer<L>(
    cfg: &ObservabilityConfig,
    platform_layer: Option<L>,
) -> ActrResult<ObservabilityGuard>
where
    L: Layer<tracing_subscriber::Registry> + Send + Sync + 'static,
{
    let level_directive = std::env::var("RUST_LOG")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cfg.filter_level.clone());
    let env_filter =
        EnvFilter::try_new(level_directive.clone()).unwrap_or_else(|_| EnvFilter::new("info"));

    init_subscriber_internal(cfg, env_filter, platform_layer)
}

// ============================================================================
// Internal implementation
// ============================================================================

#[cfg(not(feature = "opentelemetry"))]
fn init_subscriber_internal<L>(
    _cfg: &ObservabilityConfig,
    env_filter: EnvFilter,
    platform_layer: Option<L>,
) -> ActrResult<ObservabilityGuard>
where
    L: Layer<tracing_subscriber::Registry> + Send + Sync + 'static,
{
    // Apply the filter to the output layer using with_filter()
    // This ensures the filter properly gates events before they reach the output layer
    let filtered_layer = if let Some(layer) = platform_layer {
        layer.with_filter(env_filter).boxed()
    } else {
        create_default_fmt_layer().with_filter(env_filter).boxed()
    };

    let _ = tracing_subscriber::registry()
        .with(filtered_layer)
        .try_init();

    Ok(ObservabilityGuard::default())
}

#[cfg(feature = "opentelemetry")]
fn init_subscriber_internal<L>(
    cfg: &ObservabilityConfig,
    env_filter: EnvFilter,
    platform_layer: Option<L>,
) -> ActrResult<ObservabilityGuard>
where
    L: Layer<tracing_subscriber::Registry> + Send + Sync + 'static,
{
    // Apply the filter to the output layer using with_filter()
    // This ensures the filter properly gates events before they reach the output layer
    // Note: OTel layers receive all events for distributed tracing/logging purposes
    let filtered_output_layer: BoxedLayer<tracing_subscriber::Registry> =
        if let Some(layer) = platform_layer {
            layer.with_filter(env_filter).boxed()
        } else {
            create_default_fmt_layer().with_filter(env_filter).boxed()
        };

    // Compose the output layer plus any OTel layers (traces/logs) into a single
    // subscriber, then init once. A global subscriber can only be initialized once.
    let mut layers: Vec<BoxedLayer<tracing_subscriber::Registry>> = vec![filtered_output_layer];

    let mut tracer_provider = None;
    let mut logger_provider = None;
    let mut meter_provider = None;

    if cfg.tracing_enabled {
        let provider = build_otel_provider(cfg)?;
        let tracer = provider.tracer("actr-runtime");
        let otel_layer = tracing_opentelemetry::layer()
            .with_tracer(tracer)
            .with_filter(otel_targets_filter(cfg))
            .boxed();
        layers.push(otel_layer);
        tracer_provider = Some(provider);

        let meter = build_meter_provider(cfg)?;
        opentelemetry::global::set_meter_provider(meter.clone());
        meter_provider = Some(meter);
    }

    if cfg.logs_enabled {
        let provider = build_logs_provider(cfg)?;
        let log_layer = OpenTelemetryTracingBridge::new(&provider)
            .with_filter(otel_targets_filter(cfg))
            .boxed();
        layers.push(log_layer);
        logger_provider = Some(provider);
    }

    let _ = tracing_subscriber::registry().with(layers).try_init();

    Ok(ObservabilityGuard {
        tracer_provider,
        logger_provider,
        meter_provider,
    })
}

/// Create the default fmt layer for stderr output.
fn create_default_fmt_layer<S>() -> impl Layer<S>
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    // Enable ANSI colors on Linux/Unix platforms for better terminal readability
    // Disable on mobile platforms (iOS/Android) where colors are not useful
    let enable_ansi = cfg!(all(
        unix,
        not(target_os = "ios"),
        not(target_os = "android")
    ));

    fmt::layer()
        .with_writer(std::io::stderr)
        .with_target(true)
        .with_level(true)
        .with_line_number(true)
        .with_file(true)
        .with_ansi(enable_ansi)
}

#[cfg(feature = "opentelemetry")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OtlpTransport {
    Grpc,
    Http,
}

#[cfg(feature = "opentelemetry")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedOtlpEndpoint {
    transport: OtlpTransport,
    /// Normalized `http://` or `https://` base URL (for HTTP, without a trailing
    /// `/v1/traces` or `/v1/logs` signal suffix).
    base_url: String,
}

/// Resolve an OTLP endpoint string into a transport (`Grpc` or `Http`) and base URL.
///
/// Supported forms:
/// - `otlp+https://host[:port][/prefix]` -> OTLP HTTP over HTTPS
/// - `otlp+http://host[:port][/prefix]`  -> OTLP HTTP (upgraded to HTTPS if `tls_enabled`)
/// - `otlp+grpcs://host[:port]`          -> OTLP gRPC over TLS
/// - `otlp+grpc://host[:port]`           -> OTLP gRPC (upgraded to HTTPS if `tls_enabled`)
/// - `http(s)://.../v1/traces` or `/v1/logs` -> OTLP HTTP (signal suffix stripped to base URL)
/// - `http(s)://host:4318[/...]`         -> OTLP HTTP (standard OTLP/HTTP port)
/// - other `http(s)://...`               -> OTLP gRPC (default, backward compatible)
#[cfg(feature = "opentelemetry")]
fn resolve_otlp_endpoint(endpoint: &str, tls_enabled: bool) -> ResolvedOtlpEndpoint {
    let trimmed = endpoint.trim();

    if let Some(rest) = trimmed.strip_prefix("otlp+https://") {
        return ResolvedOtlpEndpoint {
            transport: OtlpTransport::Http,
            base_url: strip_otlp_signal_suffix(&format!("https://{rest}")),
        };
    }
    if let Some(rest) = trimmed.strip_prefix("otlp+http://") {
        let url = apply_tls_scheme(&format!("http://{rest}"), tls_enabled);
        return ResolvedOtlpEndpoint {
            transport: OtlpTransport::Http,
            base_url: strip_otlp_signal_suffix(&url),
        };
    }
    if let Some(rest) = trimmed.strip_prefix("otlp+grpcs://") {
        return ResolvedOtlpEndpoint {
            transport: OtlpTransport::Grpc,
            base_url: format!("https://{rest}"),
        };
    }
    if let Some(rest) = trimmed.strip_prefix("otlp+grpc://") {
        return ResolvedOtlpEndpoint {
            transport: OtlpTransport::Grpc,
            base_url: apply_tls_scheme(&format!("http://{rest}"), tls_enabled),
        };
    }

    let normalized = apply_tls_scheme(trimmed, tls_enabled);
    if let Ok(parsed) = url::Url::parse(&normalized) {
        let path = parsed.path().trim_end_matches('/');
        if path.ends_with("/v1/traces") || path.ends_with("/v1/logs") {
            return ResolvedOtlpEndpoint {
                transport: OtlpTransport::Http,
                base_url: strip_otlp_signal_suffix(&normalized),
            };
        }
        if parsed.port() == Some(4318) {
            return ResolvedOtlpEndpoint {
                transport: OtlpTransport::Http,
                base_url: normalized.trim_end_matches('/').to_string(),
            };
        }
    }

    ResolvedOtlpEndpoint {
        transport: OtlpTransport::Grpc,
        base_url: normalized,
    }
}

#[cfg(feature = "opentelemetry")]
fn strip_otlp_signal_suffix(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    trimmed
        .strip_suffix("/v1/traces")
        .or_else(|| trimmed.strip_suffix("/v1/logs"))
        .unwrap_or(trimmed)
        .trim_end_matches('/')
        .to_string()
}

#[cfg(feature = "opentelemetry")]
fn http_signal_endpoint(base_url: &str, signal_path: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let suffix = signal_path.trim_start_matches('/');
    format!("{base}/{suffix}")
}

#[cfg(feature = "opentelemetry")]
#[derive(Debug)]
struct BackgroundTokioRuntime(Option<tokio::runtime::Runtime>);

#[cfg(feature = "opentelemetry")]
impl BackgroundTokioRuntime {
    fn new(thread_name: &str) -> ActrResult<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .thread_name(thread_name)
            .build()
            .map_err(|e| {
                actr_protocol::ActrError::Internal(format!(
                    "OTLP HTTP tokio runtime build failed: {e}"
                ))
            })?;
        Ok(Self(Some(rt)))
    }

    fn handle(&self) -> tokio::runtime::Handle {
        self.0
            .as_ref()
            .expect("background tokio runtime is alive until drop")
            .handle()
            .clone()
    }
}

#[cfg(feature = "opentelemetry")]
impl Drop for BackgroundTokioRuntime {
    fn drop(&mut self) {
        if let Some(rt) = self.0.take() {
            rt.shutdown_background();
        }
    }
}

#[cfg(feature = "opentelemetry")]
#[derive(Debug, Clone)]
struct OtlpHttpClient {
    client: reqwest::Client,
    runtime: std::sync::Arc<BackgroundTokioRuntime>,
}

#[cfg(feature = "opentelemetry")]
#[async_trait::async_trait]
impl HttpClient for OtlpHttpClient {
    async fn send_bytes(
        &self,
        request: Request<Bytes>,
    ) -> std::result::Result<Response<Bytes>, HttpError> {
        let client = self.client.clone();
        // `opentelemetry_sdk`'s BatchProcessor polls exporters on a dedicated std::thread
        // without a Tokio reactor; run reqwest on our background Tokio runtime so DNS/TLS
        // I/O always has a reactor regardless of caller context.
        self.runtime
            .handle()
            .spawn(async move {
                let request = request.try_into()?;
                let mut response = client.execute(request).await?.error_for_status()?;
                let headers = std::mem::take(response.headers_mut());
                let mut response = Response::builder()
                    .status(response.status())
                    .body(response.bytes().await?)?;
                *response.headers_mut() = headers;
                Ok::<_, HttpError>(response)
            })
            .await
            .map_err(|e| Box::new(e) as HttpError)?
    }
}

/// Build an OTLP HTTP client using `actr-hyper`'s `reqwest::Client` (which ships
/// with both native and webpki roots) plus an optional custom CA certificate.
#[cfg(feature = "opentelemetry")]
fn build_http_client(config: &ObservabilityConfig) -> ActrResult<OtlpHttpClient> {
    let mut builder = reqwest::Client::builder();
    if let Some(path) = &config.ca_cert_path {
        let pem = std::fs::read(path).map_err(|e| {
            actr_protocol::ActrError::Internal(format!(
                "failed to read OTLP CA cert '{}': {e}",
                path.display()
            ))
        })?;
        let cert = reqwest::Certificate::from_pem(&pem).map_err(|e| {
            actr_protocol::ActrError::Internal(format!(
                "failed to parse OTLP CA cert '{}': {e}",
                path.display()
            ))
        })?;
        builder = builder.add_root_certificate(cert);
    }
    let client = builder.build().map_err(|e| {
        actr_protocol::ActrError::Internal(format!("OTLP HTTP client build failed: {e}"))
    })?;
    let runtime = std::sync::Arc::new(BackgroundTokioRuntime::new("actr-otlp-http")?);
    Ok(OtlpHttpClient { client, runtime })
}

#[cfg(feature = "opentelemetry")]
fn build_otel_provider(config: &ObservabilityConfig) -> ActrResult<SdkTracerProvider> {
    let resolved = resolve_otlp_endpoint(&config.tracing_endpoint, config.ca_cert_path.is_some());
    let exporter = match resolved.transport {
        OtlpTransport::Grpc => {
            let tls = build_tls_config(config, &resolved.base_url)?;
            let builder = opentelemetry_otlp::SpanExporter::builder()
                .with_tonic()
                .with_endpoint(&resolved.base_url);
            let builder = match tls {
                Some(tls) => builder.with_tls_config(tls),
                None => builder,
            };
            builder.build()
        }
        OtlpTransport::Http => {
            let client = build_http_client(config)?;
            let endpoint = http_signal_endpoint(&resolved.base_url, "/v1/traces");
            opentelemetry_otlp::SpanExporter::builder()
                .with_http()
                .with_http_client(client)
                .with_endpoint(endpoint)
                .build()
        }
    }
    .map_err(|e| actr_protocol::ActrError::Internal(format!("OTLP exporter build failed: {e}")))?;

    let resource = Resource::builder()
        .with_service_name(config.tracing_service_name.clone())
        .with_attributes([KeyValue::new("telemetry.sdk.language", "rust")])
        .build();

    let tracer_provider = opentelemetry_sdk::trace::SdkTracerProvider::builder()
        .with_resource(resource)
        .with_batch_exporter(exporter)
        .build();

    opentelemetry::global::set_tracer_provider(tracer_provider.clone());
    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());

    Ok(tracer_provider)
}

/// Build the OTLP logs provider (`SdkLoggerProvider`) exporting to the same OTLP
/// endpoint as traces. Only called when `cfg.logs_enabled` is true. The emitted
/// log records carry the same resource (service.name) as traces, so the backend
/// can correlate logs with spans.
#[cfg(feature = "opentelemetry")]
fn build_logs_provider(config: &ObservabilityConfig) -> ActrResult<SdkLoggerProvider> {
    let resolved = resolve_otlp_endpoint(&config.tracing_endpoint, config.ca_cert_path.is_some());
    let exporter = match resolved.transport {
        OtlpTransport::Grpc => {
            let tls = build_tls_config(config, &resolved.base_url)?;
            let builder = opentelemetry_otlp::LogExporter::builder()
                .with_tonic()
                .with_endpoint(&resolved.base_url);
            let builder = match tls {
                Some(tls) => builder.with_tls_config(tls),
                None => builder,
            };
            builder.build()
        }
        OtlpTransport::Http => {
            let client = build_http_client(config)?;
            let endpoint = http_signal_endpoint(&resolved.base_url, "/v1/logs");
            opentelemetry_otlp::LogExporter::builder()
                .with_http()
                .with_http_client(client)
                .with_endpoint(endpoint)
                .build()
        }
    }
    .map_err(|e| {
        actr_protocol::ActrError::Internal(format!("OTLP logs exporter build failed: {e}"))
    })?;

    let resource = Resource::builder()
        .with_service_name(config.tracing_service_name.clone())
        .with_attributes([KeyValue::new("telemetry.sdk.language", "rust")])
        .build();

    let logger_provider = SdkLoggerProvider::builder()
        .with_resource(resource)
        .with_batch_exporter(exporter)
        .build();

    Ok(logger_provider)
}

/// Build the OTLP metrics provider (`SdkMeterProvider`) exporting to the same
/// OTLP endpoint (`/v1/metrics` for HTTP, or gRPC) with matching `service.name`.
#[cfg(feature = "opentelemetry")]
fn build_meter_provider(config: &ObservabilityConfig) -> ActrResult<SdkMeterProvider> {
    let resolved = resolve_otlp_endpoint(&config.tracing_endpoint, config.ca_cert_path.is_some());
    let exporter = match resolved.transport {
        OtlpTransport::Grpc => {
            let tls = build_tls_config(config, &resolved.base_url)?;
            let builder = opentelemetry_otlp::MetricExporter::builder()
                .with_tonic()
                .with_endpoint(&resolved.base_url);
            let builder = match tls {
                Some(tls) => builder.with_tls_config(tls),
                None => builder,
            };
            builder.build()
        }
        OtlpTransport::Http => {
            let client = build_http_client(config)?;
            let endpoint = http_signal_endpoint(&resolved.base_url, "/v1/metrics");
            opentelemetry_otlp::MetricExporter::builder()
                .with_http()
                .with_http_client(client)
                .with_endpoint(endpoint)
                .build()
        }
    }
    .map_err(|e| {
        actr_protocol::ActrError::Internal(format!("OTLP metrics exporter build failed: {e}"))
    })?;

    let resource = Resource::builder()
        .with_service_name(config.tracing_service_name.clone())
        .with_attributes([KeyValue::new("telemetry.sdk.language", "rust")])
        .build();

    let reader = PeriodicReader::builder(exporter)
        .with_interval(std::time::Duration::from_secs(15))
        .build();

    Ok(SdkMeterProvider::builder()
        .with_resource(resource)
        .with_reader(reader)
        .build())
}

/// Record workload attach latency and outcome.
pub(crate) fn record_attach_duration(duration_ms: f64, outcome: &'static str) {
    #[cfg(feature = "opentelemetry")]
    {
        let meter = opentelemetry::global::meter("actr-hyper");
        let hist = meter
            .f64_histogram("actr_attach_duration_ms")
            .with_unit("ms")
            .build();
        hist.record(duration_ms, &[KeyValue::new("outcome", outcome)]);
    }
    #[cfg(not(feature = "opentelemetry"))]
    {
        let _ = (duration_ms, outcome);
    }
}

/// Record a signaling WebSocket connect attempt outcome.
pub(crate) fn record_signaling_connect(outcome: &'static str) {
    #[cfg(feature = "opentelemetry")]
    {
        let meter = opentelemetry::global::meter("actr-hyper");
        let counter = meter.u64_counter("actr_signaling_connect_total").build();
        counter.add(1, &[KeyValue::new("outcome", outcome)]);
    }
    #[cfg(not(feature = "opentelemetry"))]
    {
        let _ = outcome;
    }
}

/// Record an RPC call count and latency.
pub(crate) fn record_rpc_call(route_key: &str, duration_ms: f64, outcome: &'static str) {
    #[cfg(feature = "opentelemetry")]
    {
        let meter = opentelemetry::global::meter("actr-hyper");
        let attrs = [
            KeyValue::new("route_key", route_key.to_owned()),
            KeyValue::new("outcome", outcome),
        ];
        meter
            .u64_counter("actr_rpc_calls_total")
            .build()
            .add(1, &attrs);
        meter
            .f64_histogram("actr_rpc_duration_ms")
            .with_unit("ms")
            .build()
            .record(duration_ms, &attrs);
    }
    #[cfg(not(feature = "opentelemetry"))]
    {
        let _ = (route_key, duration_ms, outcome);
    }
}

/// Record an ActrNode startup event.
pub(crate) fn record_node_start(actr_type: &str) {
    #[cfg(feature = "opentelemetry")]
    {
        let meter = opentelemetry::global::meter("actr-hyper");
        meter
            .u64_counter("actr_node_starts_total")
            .build()
            .add(1, &[KeyValue::new("actr_type", actr_type.to_owned())]);
    }
    #[cfg(not(feature = "opentelemetry"))]
    {
        let _ = actr_type;
    }
}

/// Build a tonic `ClientTlsConfig` from the configured CA cert, or default root
/// certificates when targeting an `https://` endpoint without a custom CA.
#[cfg(feature = "opentelemetry")]
fn build_tls_config(
    config: &ObservabilityConfig,
    endpoint: &str,
) -> ActrResult<Option<ClientTlsConfig>> {
    match &config.ca_cert_path {
        Some(path) => {
            let pem = std::fs::read(path).map_err(|e| {
                actr_protocol::ActrError::Internal(format!(
                    "failed to read OTLP CA cert '{}': {e}",
                    path.display()
                ))
            })?;
            let ca = Certificate::from_pem(pem);
            Ok(Some(ClientTlsConfig::new().ca_certificate(ca)))
        }
        None if endpoint.starts_with("https://") => {
            Ok(Some(ClientTlsConfig::new().with_enabled_roots()))
        }
        None => Ok(None),
    }
}

/// When TLS is enabled, upgrade an `http://` OTLP endpoint to `https://`.
///
/// tonic only enables TLS for `https://` endpoints; an `http://` endpoint with a
/// TLS config silently falls back to plaintext and fails against a TLS-only
/// collector (broken pipe). This keeps `ca_cert_path`-style configs working
/// without requiring users to hand-write `https://` in the endpoint.
#[cfg(feature = "opentelemetry")]
fn apply_tls_scheme(endpoint: &str, tls_enabled: bool) -> String {
    match (tls_enabled, endpoint.strip_prefix("http://")) {
        (true, Some(rest)) => format!("https://{rest}"),
        _ => endpoint.to_string(),
    }
}

/// Target-level filter for OTel layers (traces + logs): use the configured
/// filter_level as default, and suppress noisy third-party crates.
#[cfg(feature = "opentelemetry")]
fn otel_targets_filter(cfg: &ObservabilityConfig) -> Targets {
    let default_level = cfg
        .filter_level
        .parse::<tracing::Level>()
        .unwrap_or(tracing::Level::INFO);
    Targets::new()
        .with_default(default_level)
        .with_target("tungstenite", tracing::Level::ERROR) // OFF equivalent
        .with_target("tokio_tungstenite", tracing::Level::ERROR) // OFF equivalent
        .with_target("wasmtime", tracing::Level::WARN)
        .with_target("rtc_mdns::conn", tracing::Level::WARN)
        .with_target("rtc_ice", tracing::Level::WARN)
        .with_target("rtc_sctp", tracing::Level::WARN)
}

#[cfg(test)]
#[path = "observability_tests.rs"]
mod tests;
