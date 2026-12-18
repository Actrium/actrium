use platform::config::{LoranConfig, RecordingConfig};
use platform::recording::{
    self, AuditFilter, ChannelFilters, ObservabilityFilter, OperationsFilter, SecurityFilter,
    parse_audit_filter, parse_observability_filter, parse_operations_filter, parse_security_filter,
};
use std::fs;
use std::path::PathBuf;
use tracing_appender::non_blocking::{NonBlocking, WorkerGuard};
use tracing_subscriber::{
    filter::EnvFilter,
    fmt::{self, writer::BoxMakeWriter},
    prelude::*,
};
use url::Url;

use crate::error::{Error, Result};
#[cfg(feature = "opentelemetry")]
use opentelemetry::KeyValue;
#[cfg(feature = "opentelemetry")]
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
#[cfg(feature = "opentelemetry")]
use opentelemetry_http::{Bytes, HttpClient, HttpError, Request, Response};
#[cfg(feature = "opentelemetry")]
use opentelemetry_otlp::tonic_types::transport::{Certificate, ClientTlsConfig};
#[cfg(feature = "opentelemetry")]
use opentelemetry_otlp::{WithExportConfig, WithHttpConfig, WithTonicConfig};
#[cfg(feature = "opentelemetry")]
use opentelemetry_sdk::logs::SdkLoggerProvider;
#[cfg(feature = "opentelemetry")]
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider};
#[cfg(feature = "opentelemetry")]
use opentelemetry_sdk::propagation::TraceContextPropagator;
#[cfg(feature = "opentelemetry")]
use opentelemetry_sdk::{Resource, trace::SdkTracerProvider};
#[cfg(feature = "opentelemetry")]
use tracing_subscriber::filter::filter_fn;

const TARGET_OBSERVABILITY: &str = "loran::observability";
const TARGET_AUDIT: &str = "loran::audit";
const TARGET_SECURITY: &str = "loran::security";
const TARGET_OPERATIONS: &str = "loran::operations";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordingChannel {
    Observability,
    Audit,
    Security,
    Operations,
}

impl RecordingChannel {
    #[cfg(feature = "opentelemetry")]
    fn service_suffix(self) -> &'static str {
        match self {
            Self::Observability => "observability",
            Self::Audit => "audit",
            Self::Security => "security",
            Self::Operations => "operations",
        }
    }
}

fn recording_channel_from_target(target: &str) -> Option<RecordingChannel> {
    match target {
        TARGET_OBSERVABILITY => Some(RecordingChannel::Observability),
        TARGET_AUDIT => Some(RecordingChannel::Audit),
        TARGET_SECURITY => Some(RecordingChannel::Security),
        TARGET_OPERATIONS => Some(RecordingChannel::Operations),
        _ => None,
    }
}

fn normalize_optional_string(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToString::to_string)
}

#[cfg(feature = "opentelemetry")]
fn effective_channel_sink_uri(
    config: &RecordingConfig,
    channel: RecordingChannel,
) -> Option<String> {
    let global = normalize_optional_string(&config.sink);
    match channel {
        RecordingChannel::Observability => {
            normalize_optional_string(&config.observability.sink).or(global)
        }
        RecordingChannel::Audit => normalize_optional_string(&config.audit.sink).or(global),
        RecordingChannel::Security => normalize_optional_string(&config.security.sink).or(global),
        RecordingChannel::Operations => {
            normalize_optional_string(&config.operations.sink).or(global)
        }
    }
}

#[derive(Debug, Clone)]
enum RecordingSink {
    File(PathBuf),
    OtlpHttp,
    OtlpGrpc,
}

#[cfg(not(feature = "opentelemetry"))]
fn has_any_otlp_sink(config: &RecordingConfig) -> bool {
    [
        &config.sink,
        &config.observability.sink,
        &config.audit.sink,
        &config.security.sink,
        &config.operations.sink,
    ]
    .into_iter()
    .filter_map(normalize_optional_string)
    .any(|sink| {
        sink.starts_with("otlp+http://")
            || sink.starts_with("otlp+https://")
            || sink.starts_with("otlp+grpc://")
            || sink.starts_with("otlp+grpcs://")
    })
}

fn parse_recording_sink(uri: &str) -> Result<RecordingSink> {
    let parsed = Url::parse(uri)
        .map_err(|error| Error::custom(format!("Invalid recording sink URI '{uri}': {error}")))?;

    match parsed.scheme() {
        "file" => parsed
            .to_file_path()
            .map(RecordingSink::File)
            .map_err(|_| Error::custom(format!("Invalid file URI path '{uri}'"))),
        "otlp+http" | "otlp+https" => Ok(RecordingSink::OtlpHttp),
        "otlp+grpc" | "otlp+grpcs" => Ok(RecordingSink::OtlpGrpc),
        other => Err(Error::custom(format!(
            "Unsupported recording sink scheme '{other}', expected file://, otlp+http(s):// or otlp+grpc(s)://"
        ))),
    }
}

fn parse_optional_sink(uri: Option<&str>) -> Result<Option<RecordingSink>> {
    match uri {
        Some(uri) => parse_recording_sink(uri).map(Some),
        None => Ok(None),
    }
}

#[cfg(feature = "opentelemetry")]
fn build_sink_writer(guard: &mut RecordingPipelineGuard) -> NonBlocking {
    let (writer, worker_guard) = tracing_appender::non_blocking(std::io::sink());
    guard.log_guards.push(worker_guard);
    writer
}

fn build_stdout_writer(guard: &mut RecordingPipelineGuard) -> NonBlocking {
    let (writer, worker_guard) = tracing_appender::non_blocking(std::io::stdout());
    guard.log_guards.push(worker_guard);
    writer
}

fn build_file_writer(path: &PathBuf, guard: &mut RecordingPipelineGuard) -> Result<NonBlocking> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    let (writer, worker_guard) = tracing_appender::non_blocking(file);
    guard.log_guards.push(worker_guard);
    Ok(writer)
}

fn build_writer_from_sink(
    sink: &RecordingSink,
    guard: &mut RecordingPipelineGuard,
) -> Result<NonBlocking> {
    match sink {
        RecordingSink::File(path) => build_file_writer(path, guard),
        RecordingSink::OtlpHttp | RecordingSink::OtlpGrpc => {
            #[cfg(feature = "opentelemetry")]
            {
                Ok(build_sink_writer(guard))
            }
            #[cfg(not(feature = "opentelemetry"))]
            {
                Ok(build_stdout_writer(guard))
            }
        }
    }
}

#[cfg(feature = "opentelemetry")]
fn otlp_endpoint_from_sink_uri(uri: &str) -> Result<String> {
    if let Some(rest) = uri.strip_prefix("otlp+https://") {
        return Ok(format!("https://{rest}"));
    }
    if let Some(rest) = uri.strip_prefix("otlp+http://") {
        return Ok(format!("http://{rest}"));
    }
    if let Some(rest) = uri.strip_prefix("otlp+grpcs://") {
        return Ok(format!("https://{rest}"));
    }
    if let Some(rest) = uri.strip_prefix("otlp+grpc://") {
        return Ok(format!("http://{rest}"));
    }

    Err(Error::custom(format!("Invalid OTLP sink URI '{uri}'")))
}

#[cfg(feature = "opentelemetry")]
fn otlp_http_signal_endpoint(endpoint: &str, signal_path: &str) -> String {
    let trimmed = endpoint.trim_end_matches('/');
    let base = trimmed
        .strip_suffix("/v1/traces")
        .or_else(|| trimmed.strip_suffix("/v1/logs"))
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    let suffix = signal_path.trim_start_matches('/');
    format!("{base}/{suffix}")
}

#[cfg(feature = "opentelemetry")]
#[derive(Debug, Clone, Copy)]
enum OtlpTransport {
    Http,
    Grpc,
}

#[cfg(feature = "opentelemetry")]
#[derive(Debug, Clone)]
struct OtlpEndpoint {
    endpoint: String,
    transport: OtlpTransport,
}

#[cfg(feature = "opentelemetry")]
fn effective_channel_otlp_endpoint(
    config: &RecordingConfig,
    channel: RecordingChannel,
) -> Result<Option<OtlpEndpoint>> {
    let Some(uri) = effective_channel_sink_uri(config, channel) else {
        return Ok(None);
    };

    match parse_recording_sink(&uri)? {
        RecordingSink::File(_) => Ok(None),
        RecordingSink::OtlpHttp => Ok(Some(OtlpEndpoint {
            endpoint: otlp_endpoint_from_sink_uri(&uri)?,
            transport: OtlpTransport::Http,
        })),
        RecordingSink::OtlpGrpc => Ok(Some(OtlpEndpoint {
            endpoint: otlp_endpoint_from_sink_uri(&uri)?,
            transport: OtlpTransport::Grpc,
        })),
    }
}

/// Resolve the OTLP endpoint for Loran metrics.
///
/// Only uses the effective observability channel OTLP endpoint so audit,
/// security, or operations sinks never receive observability/HTTP metrics.
#[cfg(feature = "opentelemetry")]
fn resolve_metrics_otlp_endpoint(config: &RecordingConfig) -> Result<Option<OtlpEndpoint>> {
    effective_channel_otlp_endpoint(config, RecordingChannel::Observability)
}

/// Guard for recording pipeline resources (tracer provider and log writer).
#[derive(Default)]
pub struct RecordingPipelineGuard {
    #[cfg(feature = "opentelemetry")]
    tracer_providers: Vec<SdkTracerProvider>,
    #[cfg(feature = "opentelemetry")]
    logger_providers: Vec<SdkLoggerProvider>,
    #[cfg(feature = "opentelemetry")]
    meter_providers: Vec<SdkMeterProvider>,
    log_guards: Vec<WorkerGuard>,
}

impl Drop for RecordingPipelineGuard {
    fn drop(&mut self) {
        #[cfg(feature = "opentelemetry")]
        for provider in self.tracer_providers.drain(..) {
            if let Err(error) = provider.shutdown() {
                eprintln!("Failed to shutdown tracer provider: {error:?}");
            }
        }
        #[cfg(feature = "opentelemetry")]
        for provider in self.logger_providers.drain(..) {
            if let Err(error) = provider.shutdown() {
                eprintln!("Failed to shutdown logger provider: {error:?}");
            }
        }
        #[cfg(feature = "opentelemetry")]
        for provider in self.meter_providers.drain(..) {
            if let Err(error) = provider.shutdown() {
                eprintln!("Failed to shutdown meter provider: {error:?}");
            }
        }
    }
}

#[derive(Clone)]
struct ChannelRoutingMakeWriter {
    default: NonBlocking,
    observability: Option<NonBlocking>,
    audit: Option<NonBlocking>,
    security: Option<NonBlocking>,
    operations: Option<NonBlocking>,
}

impl<'a> fmt::MakeWriter<'a> for ChannelRoutingMakeWriter {
    type Writer = NonBlocking;

    fn make_writer(&'a self) -> Self::Writer {
        self.default.clone()
    }

    fn make_writer_for(&'a self, metadata: &tracing::Metadata<'_>) -> Self::Writer {
        let writer = match recording_channel_from_target(metadata.target()) {
            Some(RecordingChannel::Observability) => self.observability.as_ref(),
            Some(RecordingChannel::Audit) => self.audit.as_ref(),
            Some(RecordingChannel::Security) => self.security.as_ref(),
            Some(RecordingChannel::Operations) => self.operations.as_ref(),
            None => None,
        };

        writer.cloned().unwrap_or_else(|| self.default.clone())
    }
}

/// Initialize unified recording pipeline (logging + tracing) based on configuration.
pub fn init_recording_pipeline(config: &LoranConfig) -> Result<RecordingPipelineGuard> {
    let mut guard = RecordingPipelineGuard::default();
    let recording_config = config.recording_config();

    // Parse and install semantic channel filters.
    // When RUST_LOG is set, use pass-all filters so EnvFilter handles everything.
    let rust_log_override = std::env::var("RUST_LOG")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .is_some();

    let filters = if rust_log_override {
        ChannelFilters {
            observability: ObservabilityFilter::Full,
            audit: AuditFilter::All,
            security: SecurityFilter::All,
            operations: OperationsFilter::Detailed,
        }
    } else {
        ChannelFilters {
            observability: parse_observability_filter(&recording_config.observability.filter),
            audit: parse_audit_filter(&recording_config.audit.filter),
            security: parse_security_filter(&recording_config.security.filter),
            operations: parse_operations_filter(&recording_config.operations.filter),
        }
    };
    recording::set_channel_filters(filters);

    let (writer, use_ansi) = build_log_writer(recording_config, &mut guard)?;
    init_subscriber(writer, use_ansi, &mut guard, config)?;

    Ok(guard)
}

/// Create an EnvFilter from config, with RUST_LOG taking precedence.
///
/// With semantic per-channel filters, all channel targets are set to TRACE
/// so events always reach the recording layer (which applies its own gate).
/// The base level stays `info` to suppress third-party noise.
fn create_env_filter(config: &RecordingConfig) -> EnvFilter {
    if let Ok(rust_log) = std::env::var("RUST_LOG") {
        let trimmed = rust_log.trim().to_string();
        if !trimmed.is_empty() {
            return EnvFilter::try_new(&trimmed).unwrap_or_else(|_| {
                println!("Failed to parse RUST_LOG: {trimmed}. Falling back to default: info");
                EnvFilter::new("info")
            });
        }
    }

    // All channel targets at TRACE — semantic filter does the real gating
    let directive = format!(
        "info,{TARGET_OBSERVABILITY}=trace,{TARGET_AUDIT}=trace,{TARGET_SECURITY}=trace,{TARGET_OPERATIONS}=trace",
    );

    println!(
        "Semantic filters: observability={}, audit={}, security={}, operations={}",
        config.observability.filter,
        config.audit.filter,
        config.security.filter,
        config.operations.filter,
    );

    EnvFilter::try_new(&directive).unwrap_or_else(|_| {
        println!("Failed to parse filter directive: {directive}. Falling back to default: info");
        EnvFilter::new("info")
    })
}

fn build_log_writer(
    recording_config: &RecordingConfig,
    guard: &mut RecordingPipelineGuard,
) -> Result<(BoxMakeWriter, bool)> {
    let global_sink_uri = normalize_optional_string(&recording_config.sink);
    let observability_override_uri =
        normalize_optional_string(&recording_config.observability.sink);
    let audit_override_uri = normalize_optional_string(&recording_config.audit.sink);
    let security_override_uri = normalize_optional_string(&recording_config.security.sink);
    let operations_override_uri = normalize_optional_string(&recording_config.operations.sink);

    println!("Log write mode: sink");
    if let Some(uri) = &global_sink_uri {
        println!("  - recording.sink: {uri}");
    }
    if let Some(uri) = &observability_override_uri {
        println!("  - recording.observability.sink: {uri}");
    }
    if let Some(uri) = &audit_override_uri {
        println!("  - recording.audit.sink: {uri}");
    }
    if let Some(uri) = &security_override_uri {
        println!("  - recording.security.sink: {uri}");
    }
    if let Some(uri) = &operations_override_uri {
        println!("  - recording.operations.sink: {uri}");
    }

    let global_sink = parse_optional_sink(global_sink_uri.as_deref())?;
    let observability_override_sink = parse_optional_sink(observability_override_uri.as_deref())?;
    let audit_override_sink = parse_optional_sink(audit_override_uri.as_deref())?;
    let security_override_sink = parse_optional_sink(security_override_uri.as_deref())?;
    let operations_override_sink = parse_optional_sink(operations_override_uri.as_deref())?;

    let default_writer = match &global_sink {
        Some(sink) => build_writer_from_sink(sink, guard)?,
        None => build_stdout_writer(guard),
    };

    let observability_writer = match &observability_override_sink {
        Some(sink) => Some(build_writer_from_sink(sink, guard)?),
        None => None,
    };

    let audit_writer = match &audit_override_sink {
        Some(sink) => Some(build_writer_from_sink(sink, guard)?),
        None => None,
    };

    let security_writer = match &security_override_sink {
        Some(sink) => Some(build_writer_from_sink(sink, guard)?),
        None => None,
    };

    let operations_writer = match &operations_override_sink {
        Some(sink) => Some(build_writer_from_sink(sink, guard)?),
        None => None,
    };

    let writer = ChannelRoutingMakeWriter {
        default: default_writer,
        observability: observability_writer,
        audit: audit_writer,
        security: security_writer,
        operations: operations_writer,
    };

    let use_ansi = match &global_sink {
        Some(RecordingSink::File(_)) => false,
        Some(RecordingSink::OtlpHttp | RecordingSink::OtlpGrpc) => {
            #[cfg(feature = "opentelemetry")]
            {
                false
            }
            #[cfg(not(feature = "opentelemetry"))]
            {
                true
            }
        }
        None => true,
    };
    Ok((BoxMakeWriter::new(writer), use_ansi))
}

fn init_subscriber(
    writer: BoxMakeWriter,
    use_ansi: bool,
    #[cfg_attr(not(feature = "opentelemetry"), allow(unused_variables))]
    guard: &mut RecordingPipelineGuard,
    config: &LoranConfig,
) -> Result<()> {
    let fmt_layer = fmt::layer()
        .with_target(true)
        .with_level(true)
        .with_line_number(true)
        .with_file(true)
        .with_ansi(use_ansi)
        .with_writer(writer);

    let recording_config = config.recording_config();

    #[cfg(feature = "opentelemetry")]
    {
        let observability_otlp =
            effective_channel_otlp_endpoint(recording_config, RecordingChannel::Observability)?;
        let audit_otlp =
            effective_channel_otlp_endpoint(recording_config, RecordingChannel::Audit)?;
        let security_otlp =
            effective_channel_otlp_endpoint(recording_config, RecordingChannel::Security)?;
        let operations_otlp =
            effective_channel_otlp_endpoint(recording_config, RecordingChannel::Operations)?;

        if observability_otlp.is_none()
            && audit_otlp.is_none()
            && security_otlp.is_none()
            && operations_otlp.is_none()
        {
            println!("📊 OpenTelemetry tracing is disabled (no otlp+* sink configured)");
            tracing_subscriber::registry()
                .with(create_env_filter(recording_config))
                .with(fmt_layer)
                .try_init()
                .ok();
            return Ok(());
        }

        println!(
            "📊 Initializing OpenTelemetry tracing: service_name={}",
            config.recording_service_name()
        );

        opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
        use opentelemetry::trace::TracerProvider as _;

        let mut observability_layer = None;
        let mut audit_layer = None;
        let mut security_layer = None;
        let mut operations_layer = None;

        // OTel EnvFilter: suppress noisy third-party spans from OTLP export.
        // Uses OTEL_SPAN_FILTER env var for overrides.
        let otel_env_filter = EnvFilter::try_new(
            std::env::var("OTEL_SPAN_FILTER")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    "info,tokio_tungstenite=error,\
                     rtc_mdns::conn=warn,rtc_ice=warn,rtc_sctp=warn"
                        .to_string()
                }),
        )
        .unwrap_or_else(|_| EnvFilter::new("info"));

        if let Some(otlp) = &observability_otlp {
            let provider =
                build_tracing_provider(config, otlp, Some(RecordingChannel::Observability))?;
            let tracer = provider.tracer(format!(
                "{}.{}",
                config.recording_service_name(),
                RecordingChannel::Observability.service_suffix()
            ));

            if guard.tracer_providers.is_empty() {
                opentelemetry::global::set_tracer_provider(provider.clone());
            }

            guard.tracer_providers.push(provider);
            observability_layer = Some(
                tracing_opentelemetry::layer()
                    .with_tracer(tracer)
                    .with_filter(filter_fn(otlp_observability_filter))
                    .with_filter(otel_env_filter.clone()),
            );
        }

        if let Some(otlp) = &audit_otlp {
            let provider = build_tracing_provider(config, otlp, Some(RecordingChannel::Audit))?;
            let tracer = provider.tracer(format!(
                "{}.{}",
                config.recording_service_name(),
                RecordingChannel::Audit.service_suffix()
            ));

            if guard.tracer_providers.is_empty() {
                opentelemetry::global::set_tracer_provider(provider.clone());
            }

            guard.tracer_providers.push(provider);
            audit_layer = Some(
                tracing_opentelemetry::layer()
                    .with_tracer(tracer)
                    .with_filter(filter_fn(otlp_audit_filter)),
            );
        }

        if let Some(otlp) = &security_otlp {
            let provider = build_tracing_provider(config, otlp, Some(RecordingChannel::Security))?;
            let tracer = provider.tracer(format!(
                "{}.{}",
                config.recording_service_name(),
                RecordingChannel::Security.service_suffix()
            ));

            if guard.tracer_providers.is_empty() {
                opentelemetry::global::set_tracer_provider(provider.clone());
            }

            guard.tracer_providers.push(provider);
            security_layer = Some(
                tracing_opentelemetry::layer()
                    .with_tracer(tracer)
                    .with_filter(filter_fn(otlp_security_filter)),
            );
        }

        if let Some(otlp) = &operations_otlp {
            let provider =
                build_tracing_provider(config, otlp, Some(RecordingChannel::Operations))?;
            let tracer = provider.tracer(format!(
                "{}.{}",
                config.recording_service_name(),
                RecordingChannel::Operations.service_suffix()
            ));

            if guard.tracer_providers.is_empty() {
                opentelemetry::global::set_tracer_provider(provider.clone());
            }

            guard.tracer_providers.push(provider);
            operations_layer = Some(
                tracing_opentelemetry::layer()
                    .with_tracer(tracer)
                    .with_filter(filter_fn(otlp_operations_filter)),
            );
        }

        // OTLP logs bridge: forward tracing events as OTel logs to the same
        // endpoint (collector routes them to the logs backend). Uses the
        // observability channel's endpoint as the logs destination.
        let mut logs_layer = None;
        if recording_config.logs_enabled.unwrap_or(false) {
            if let Some(otlp) = &observability_otlp {
                let provider = build_logs_provider(config, otlp)?;
                logs_layer = Some(
                    OpenTelemetryTracingBridge::new(&provider).with_filter(otel_env_filter.clone()),
                );
                guard.logger_providers.push(provider);
            }
        }

        // OTLP metrics provider: export Loran metrics strictly to the
        // observability channel's OTLP endpoint (never falling back to audit,
        // security, or operations sinks).
        if let Some(otlp) = resolve_metrics_otlp_endpoint(recording_config)? {
            let provider = build_meter_provider(config, &otlp)?;
            opentelemetry::global::set_meter_provider(provider.clone());
            let meter = opentelemetry::global::meter("loran-server");
            meter.u64_counter("loran_startup_total").build().add(
                1,
                &[
                    KeyValue::new("service.instance.id", config.name.clone()),
                    KeyValue::new("service.environment", config.env.clone()),
                ],
            );
            guard.meter_providers.push(provider);
        }

        tracing_subscriber::registry()
            .with(create_env_filter(recording_config))
            .with(fmt_layer)
            .with(observability_layer)
            .with(audit_layer)
            .with(security_layer)
            .with(operations_layer)
            .with(logs_layer)
            .try_init()
            .ok();

        println!("✅ OpenTelemetry tracing initialized successfully");
    }

    #[cfg(not(feature = "opentelemetry"))]
    {
        if has_any_otlp_sink(recording_config) {
            println!("⚠️ otlp+* sink is configured but this build does not enable `opentelemetry`");
        }

        tracing_subscriber::registry()
            .with(create_env_filter(recording_config))
            .with(fmt_layer)
            .try_init()
            .ok();
    }

    Ok(())
}

#[cfg(feature = "opentelemetry")]
fn build_tracing_provider(
    config: &LoranConfig,
    otlp: &OtlpEndpoint,
    channel: Option<RecordingChannel>,
) -> Result<SdkTracerProvider> {
    let endpoint = apply_tls_scheme(
        &otlp.endpoint,
        config.recording_config().ca_cert_path.is_some(),
    );
    let exporter = match otlp.transport {
        OtlpTransport::Grpc => {
            let tls = build_tls_config(config, &endpoint)?;
            let builder = opentelemetry_otlp::SpanExporter::builder()
                .with_tonic()
                .with_endpoint(&endpoint);
            let builder = match tls {
                Some(tls) => builder.with_tls_config(tls),
                None => builder,
            };
            builder.build()
        }
        OtlpTransport::Http => {
            let client = build_http_client(config)?;
            let signal_endpoint = otlp_http_signal_endpoint(&endpoint, "/v1/traces");
            opentelemetry_otlp::SpanExporter::builder()
                .with_http()
                .with_http_client(client)
                .with_endpoint(&signal_endpoint)
                .build()
        }
    }
    .map_err(|error| Error::custom(format!("Failed to build OTLP exporter: {error}")))?;

    let resource = build_otel_resource(config, channel);

    Ok(SdkTracerProvider::builder()
        .with_resource(resource)
        .with_batch_exporter(exporter)
        .build())
}

#[cfg(feature = "opentelemetry")]
fn build_otel_resource(config: &LoranConfig, channel: Option<RecordingChannel>) -> Resource {
    let mut attributes = vec![
        KeyValue::new("service.instance.id", config.name.clone()),
        KeyValue::new("service.environment", config.env.clone()),
        KeyValue::new("service.location", config.location_tag.clone()),
    ];

    let service_name = if let Some(channel) = channel {
        attributes.push(KeyValue::new("recording.channel", channel.service_suffix()));
        format!(
            "{}.{}",
            config.recording_service_name(),
            channel.service_suffix()
        )
    } else {
        config.recording_service_name().to_string()
    };

    Resource::builder()
        .with_service_name(service_name)
        .with_attributes(attributes)
        .build()
}

/// Build a tonic `ClientTlsConfig` from the configured CA cert, or default root
/// certificates when targeting an `https://` endpoint without a custom CA.
///
/// Returns `Ok(None)` when no `ca_cert_path` is configured and the endpoint is plaintext.
#[cfg(feature = "opentelemetry")]
fn build_tls_config(config: &LoranConfig, endpoint: &str) -> Result<Option<ClientTlsConfig>> {
    match &config.recording_config().ca_cert_path {
        Some(path) => {
            let pem = std::fs::read(path)
                .map_err(|e| Error::custom(format!("Failed to read OTLP CA cert '{path}': {e}")))?;
            let ca = Certificate::from_pem(pem);
            Ok(Some(ClientTlsConfig::new().ca_certificate(ca)))
        }
        None if endpoint.starts_with("https://") => {
            Ok(Some(ClientTlsConfig::new().with_enabled_roots()))
        }
        None => Ok(None),
    }
}

#[cfg(feature = "opentelemetry")]
#[derive(Debug)]
struct BackgroundTokioRuntime(Option<tokio::runtime::Runtime>);

#[cfg(feature = "opentelemetry")]
impl BackgroundTokioRuntime {
    fn new(thread_name: &str) -> Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .thread_name(thread_name)
            .build()
            .map_err(|e| Error::custom(format!("Failed to build OTLP HTTP tokio runtime: {e}")))?;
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

#[derive(Debug, Clone)]
#[cfg(feature = "opentelemetry")]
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

/// Build an HTTP client using reqwest's default root CAs plus the configured
/// OTLP CA certificate, if any.
#[cfg(feature = "opentelemetry")]
fn build_http_client(config: &LoranConfig) -> Result<OtlpHttpClient> {
    let mut builder = reqwest::Client::builder();
    if let Some(path) = &config.recording_config().ca_cert_path {
        let pem = std::fs::read(path)
            .map_err(|e| Error::custom(format!("Failed to read OTLP CA cert '{path}': {e}")))?;
        let certificate = reqwest::Certificate::from_pem(&pem)
            .map_err(|e| Error::custom(format!("Failed to parse OTLP CA cert '{path}': {e}")))?;
        builder = builder.add_root_certificate(certificate);
    }
    let client = builder
        .build()
        .map_err(|e| Error::custom(format!("Failed to build OTLP HTTP client: {e}")))?;
    let runtime = std::sync::Arc::new(BackgroundTokioRuntime::new("loran-otlp-http")?);
    Ok(OtlpHttpClient { client, runtime })
}

/// When TLS is enabled, upgrade an `http://` OTLP endpoint to `https://`.
///
/// tonic only enables TLS for `https://` endpoints; an `http://` endpoint with a
/// TLS config silently falls back to plaintext and fails against a TLS-only
/// collector (broken pipe).
#[cfg(feature = "opentelemetry")]
fn apply_tls_scheme(endpoint: &str, tls_enabled: bool) -> String {
    match (tls_enabled, endpoint.strip_prefix("http://")) {
        (true, Some(rest)) => format!("https://{rest}"),
        _ => endpoint.to_string(),
    }
}

/// Build the OTLP logs provider (`SdkLoggerProvider`) exporting to the same OTLP
/// endpoint as traces. Only used when `[recording].logs_enabled` is true; the
/// emitted log records carry the same service.name so logs correlate with spans.
#[cfg(feature = "opentelemetry")]
fn build_logs_provider(config: &LoranConfig, otlp: &OtlpEndpoint) -> Result<SdkLoggerProvider> {
    let endpoint = apply_tls_scheme(
        &otlp.endpoint,
        config.recording_config().ca_cert_path.is_some(),
    );
    let exporter = match otlp.transport {
        OtlpTransport::Grpc => {
            let tls = build_tls_config(config, &endpoint)?;
            let builder = opentelemetry_otlp::LogExporter::builder()
                .with_tonic()
                .with_endpoint(&endpoint);
            let builder = match tls {
                Some(tls) => builder.with_tls_config(tls),
                None => builder,
            };
            builder.build()
        }
        OtlpTransport::Http => {
            let client = build_http_client(config)?;
            let signal_endpoint = otlp_http_signal_endpoint(&endpoint, "/v1/logs");
            opentelemetry_otlp::LogExporter::builder()
                .with_http()
                .with_http_client(client)
                .with_endpoint(&signal_endpoint)
                .build()
        }
    }
    .map_err(|e| Error::custom(format!("Failed to build OTLP logs exporter: {e}")))?;

    let resource = build_otel_resource(config, Some(RecordingChannel::Observability));

    Ok(SdkLoggerProvider::builder()
        .with_resource(resource)
        .with_batch_exporter(exporter)
        .build())
}

/// Build the OTLP metrics provider (`SdkMeterProvider`) exporting to the same
/// OTLP endpoint (`/v1/metrics` for HTTP, or gRPC).
#[cfg(feature = "opentelemetry")]
fn build_meter_provider(config: &LoranConfig, otlp: &OtlpEndpoint) -> Result<SdkMeterProvider> {
    let endpoint = apply_tls_scheme(
        &otlp.endpoint,
        config.recording_config().ca_cert_path.is_some(),
    );
    let exporter = match otlp.transport {
        OtlpTransport::Grpc => {
            let tls = build_tls_config(config, &endpoint)?;
            let builder = opentelemetry_otlp::MetricExporter::builder()
                .with_tonic()
                .with_endpoint(&endpoint);
            let builder = match tls {
                Some(tls) => builder.with_tls_config(tls),
                None => builder,
            };
            builder.build()
        }
        OtlpTransport::Http => {
            let client = build_http_client(config)?;
            let signal_endpoint = otlp_http_signal_endpoint(&endpoint, "/v1/metrics");
            opentelemetry_otlp::MetricExporter::builder()
                .with_http()
                .with_http_client(client)
                .with_endpoint(&signal_endpoint)
                .build()
        }
    }
    .map_err(|e| Error::custom(format!("Failed to build OTLP metrics exporter: {e}")))?;

    let resource = build_otel_resource(config, None);
    let reader = PeriodicReader::builder(exporter)
        .with_interval(std::time::Duration::from_secs(15))
        .build();

    Ok(SdkMeterProvider::builder()
        .with_resource(resource)
        .with_reader(reader)
        .build())
}

#[cfg(feature = "opentelemetry")]
fn otlp_observability_filter(metadata: &tracing::Metadata<'_>) -> bool {
    if metadata.is_span() {
        return true;
    }

    match recording_channel_from_target(metadata.target()) {
        Some(RecordingChannel::Audit)
        | Some(RecordingChannel::Security)
        | Some(RecordingChannel::Operations) => false,
        Some(RecordingChannel::Observability) | None => true,
    }
}

#[cfg(feature = "opentelemetry")]
fn otlp_audit_filter(metadata: &tracing::Metadata<'_>) -> bool {
    metadata.is_event()
        && matches!(
            recording_channel_from_target(metadata.target()),
            Some(RecordingChannel::Audit)
        )
}

#[cfg(feature = "opentelemetry")]
fn otlp_security_filter(metadata: &tracing::Metadata<'_>) -> bool {
    metadata.is_event()
        && matches!(
            recording_channel_from_target(metadata.target()),
            Some(RecordingChannel::Security)
        )
}

#[cfg(feature = "opentelemetry")]
fn otlp_operations_filter(metadata: &tracing::Metadata<'_>) -> bool {
    metadata.is_event()
        && matches!(
            recording_channel_from_target(metadata.target()),
            Some(RecordingChannel::Operations)
        )
}

#[cfg(all(test, feature = "opentelemetry"))]
mod tests {
    use super::*;

    #[test]
    fn build_tls_config_uses_default_roots_for_https_without_custom_ca() {
        let config = LoranConfig::default();
        assert!(
            build_tls_config(&config, "http://127.0.0.1:4317")
                .expect("plaintext config should succeed")
                .is_none()
        );
        assert!(
            build_tls_config(&config, "https://obs-otlp.example.com:4317")
                .expect("https config should enable default roots")
                .is_some()
        );
    }

    #[test]
    fn audit_only_otlp_config_creates_no_metrics_endpoint() {
        let mut recording = RecordingConfig {
            sink: None,
            ..Default::default()
        };
        recording.observability.sink = Some("file:///tmp/loran-obs.log".to_string());
        recording.audit.sink = Some("otlp+https://audit-collector.example.com".to_string());
        assert!(
            resolve_metrics_otlp_endpoint(&recording)
                .expect("resolution should succeed")
                .is_none()
        );

        recording.observability.sink = Some("otlp+https://obs-collector.example.com".to_string());
        let otlp = resolve_metrics_otlp_endpoint(&recording)
            .expect("resolution should succeed")
            .expect("observability OTLP sink should enable metrics");
        assert_eq!(otlp.endpoint, "https://obs-collector.example.com");
    }
}
