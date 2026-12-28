//! Observability module for logging and tracing initialization.
//!
//! This module provides unified initialization for logging (via `tracing`) and
//! optional distributed tracing (via OpenTelemetry). It supports injecting
//! custom platform-specific layers (e.g., Android Logcat, iOS os_log) while
//! providing a sensible default (stderr fmt layer) when none is provided.

use actr_config::ObservabilityConfig;
use actr_protocol::ActrResult;
#[cfg(feature = "opentelemetry")]
use opentelemetry::{
    KeyValue,
    metrics::MeterProvider as _,
    trace::{Span as OtelSpanTrait, SpanBuilder, SpanContext, Status, Tracer, TracerProvider as _},
};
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
    logs::{SdkLogger, SdkLoggerProvider},
    metrics::{PeriodicReader, SdkMeterProvider},
    propagation::TraceContextPropagator,
    resource::Resource,
    trace::SdkTracerProvider,
};
#[cfg(not(feature = "opentelemetry"))]
use std::cell::Cell;
#[cfg(feature = "opentelemetry")]
use std::cell::{Cell, RefCell};
#[cfg(feature = "opentelemetry")]
use std::collections::HashMap;
use std::future::Future;
#[cfg(feature = "opentelemetry")]
use std::sync::{
    Arc, LazyLock, Once, RwLock,
    atomic::{AtomicU64, AtomicUsize, Ordering},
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
// Multi-session scoped OpenTelemetry (for multi-tab FFI client hosts)
// ============================================================================

tokio::task_local! {
    static TASK_OTEL_SCOPE_INDEX: u64;
}

thread_local! {
    static SYNC_OTEL_SCOPE_INDEX: Cell<Option<u64>> = const { Cell::new(None) };
    #[cfg(feature = "opentelemetry")]
    static ENTERED_SPAN_SESSIONS: RefCell<Vec<Option<u64>>> = const { RefCell::new(Vec::new()) };
    #[cfg(feature = "opentelemetry")]
    static IN_OTEL_DISPATCH: Cell<bool> = const { Cell::new(false) };
}

#[cfg(feature = "opentelemetry")]
fn with_otel_reentrancy_guard<R>(f: impl FnOnce() -> R) -> Option<R> {
    IN_OTEL_DISPATCH.with(|flag| {
        if flag.replace(true) {
            return None;
        }
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                IN_OTEL_DISPATCH.with(|flag| flag.set(false));
            }
        }
        let _reset = Reset;
        Some(f())
    })
}

#[cfg(feature = "opentelemetry")]
#[derive(Clone, Copy, Debug)]
struct ScopedOtelIndex(u64);

#[cfg(feature = "opentelemetry")]
struct ScopedOtelEntry {
    tracer: Option<opentelemetry_sdk::trace::Tracer>,
    targets_filter: Targets,
    logs_bridge: Option<OpenTelemetryTracingBridge<SdkLoggerProvider, SdkLogger>>,
    meter_provider: Option<SdkMeterProvider>,
}

#[cfg(feature = "opentelemetry")]
static NEXT_OTEL_SCOPE_INDEX: AtomicU64 = AtomicU64::new(1);
#[cfg(feature = "opentelemetry")]
static ACTIVE_OTEL_SESSIONS: AtomicUsize = AtomicUsize::new(0);
#[cfg(feature = "opentelemetry")]
static SCOPED_OTEL_SESSIONS: LazyLock<RwLock<HashMap<u64, Arc<ScopedOtelEntry>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
#[cfg(feature = "opentelemetry")]
static PROPAGATOR_INIT: Once = Once::new();

#[cfg(feature = "opentelemetry")]
fn ensure_text_map_propagator() {
    PROPAGATOR_INIT.call_once(|| {
        opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    });
}

fn explicit_otel_scope_index() -> Option<u64> {
    TASK_OTEL_SCOPE_INDEX
        .try_with(|idx| *idx)
        .ok()
        .or_else(|| SYNC_OTEL_SCOPE_INDEX.with(Cell::get))
}

fn current_otel_scope_index() -> Option<u64> {
    #[cfg(feature = "opentelemetry")]
    {
        explicit_otel_scope_index().or_else(|| {
            ENTERED_SPAN_SESSIONS
                .with(|stack| stack.borrow().iter().rev().flatten().copied().next())
        })
    }
    #[cfg(not(feature = "opentelemetry"))]
    {
        explicit_otel_scope_index()
    }
}

/// Future returned by [`scope_otel_session`] and [`OtelSessionGuard::scope`].
///
/// Using [`futures_util::future::Either`] instead of an `async fn` / `async move`
/// avoids duplicating large inner future state machines across unoptimized
/// coroutine variants on 2 MiB test/worker thread stacks.
pub type OtelScopedFuture<F> =
    futures_util::future::Either<tokio::task::futures::TaskLocalFuture<u64, F>, F>;

#[inline(always)]
pub(crate) fn with_otel_scope_index<F>(scope_idx: u64, future: F) -> OtelScopedFuture<F>
where
    F: Future,
{
    if scope_idx != 0 {
        futures_util::future::Either::Left(TASK_OTEL_SCOPE_INDEX.scope(scope_idx, future))
    } else {
        futures_util::future::Either::Right(future)
    }
}

/// Wrap a future so that when polled on a spawned background task or `JoinSet`,
/// it inherits the caller's active per-node OpenTelemetry session scope.
#[inline(always)]
pub(crate) fn inherit_current_otel_scope<F>(future: F) -> OtelScopedFuture<F>
where
    F: Future,
{
    with_otel_scope_index(current_otel_scope_index().unwrap_or(0), future)
}

/// Spawn a Tokio background task carrying the caller's active per-node
/// OpenTelemetry session scope.
///
/// Heap-pins `future` before wrapping in `TASK_OTEL_SCOPE_INDEX.scope` when an
/// OTel session is active so callers with many spawned loops (such as
/// `Inner::start_inner`) do not duplicate large task state machines in their
/// unoptimized stack frames.
pub(crate) fn spawn_otel_scoped<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match current_otel_scope_index() {
        Some(idx) if idx != 0 => tokio::spawn(TASK_OTEL_SCOPE_INDEX.scope(idx, Box::pin(future))),
        _ => tokio::spawn(future),
    }
}

#[cfg(feature = "opentelemetry")]
fn current_scoped_entry() -> Option<Arc<ScopedOtelEntry>> {
    if ACTIVE_OTEL_SESSIONS.load(Ordering::Relaxed) == 0 {
        return None;
    }
    let idx = current_otel_scope_index()?;
    let guard = SCOPED_OTEL_SESSIONS
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.get(&idx).cloned()
}

/// Per-node OpenTelemetry session handle.
///
/// Cloning shares ownership of the underlying OTLP providers. Node shutdown
/// explicitly calls [`OtelSessionGuard::shutdown`] to unregister and flush
/// providers deterministically even if cloned handles are still retained;
/// dropping the last clone also invokes [`OtelSessionGuard::shutdown`] as a
/// fallback.
#[derive(Clone, Default)]
pub struct OtelSessionGuard {
    #[cfg(feature = "opentelemetry")]
    inner: Option<Arc<OtelSessionInner>>,
    #[cfg(not(feature = "opentelemetry"))]
    id: u64,
    #[cfg(not(feature = "opentelemetry"))]
    active: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl std::fmt::Debug for OtelSessionGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OtelSessionGuard")
            .field("id", &self.id())
            .field("active", &self.is_active())
            .finish()
    }
}

#[cfg(feature = "opentelemetry")]
struct OtelSessionProviders {
    tracer_provider: Option<SdkTracerProvider>,
    logger_provider: Option<SdkLoggerProvider>,
    meter_provider: Option<SdkMeterProvider>,
}

#[cfg(feature = "opentelemetry")]
struct OtelSessionInner {
    id: u64,
    providers: std::sync::Mutex<Option<OtelSessionProviders>>,
    export_cancel: tokio_util::sync::CancellationToken,
    shutdown_error: std::sync::OnceLock<Option<String>>,
}

#[cfg(feature = "opentelemetry")]
impl OtelSessionInner {
    fn shutdown(&self) -> ActrResult<()> {
        // Hold `providers` lock across provider flush/shutdown so concurrent
        // callers of `OtelSessionGuard::shutdown()` also wait until flush completes.
        let mut providers_guard = self
            .providers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let providers = providers_guard.take();
        let removed = {
            let mut guard = SCOPED_OTEL_SESSIONS
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.remove(&self.id)
        };
        if removed.is_some() {
            ACTIVE_OTEL_SESSIONS.fetch_sub(1, Ordering::Relaxed);
        }
        drop(removed);
        if let Some(mut providers) = providers {
            let mut errors = Vec::new();
            let mut flush_timed_out = false;
            // `BatchSpanProcessor::shutdown` and `BatchLogProcessor::shutdown` in
            // `opentelemetry_sdk` discard the final export `Result` and only report
            // channel/timeout errors, whereas `force_flush()` returns the actual
            // export `Result` and drains the queue so `shutdown()` performs no
            // duplicate export.
            if let Some(ref provider) = providers.tracer_provider
                && let Err(err) = provider.force_flush()
            {
                flush_timed_out |=
                    matches!(err, opentelemetry_sdk::error::OTelSdkError::Timeout(_));
                tracing::warn!(
                    otel_scope = self.id,
                    error = ?err,
                    "Failed to flush OpenTelemetry tracer provider during shutdown"
                );
                errors.push(format!("tracer_provider flush: {err:?}"));
            }
            if let Some(ref provider) = providers.logger_provider
                && let Err(err) = provider.force_flush()
            {
                flush_timed_out |=
                    matches!(err, opentelemetry_sdk::error::OTelSdkError::Timeout(_));
                tracing::warn!(
                    otel_scope = self.id,
                    error = ?err,
                    "Failed to flush OpenTelemetry logger provider during shutdown"
                );
                errors.push(format!("logger_provider flush: {err:?}"));
            }
            if flush_timed_out {
                // Unblock any stalled in-flight HTTP export workers immediately so
                // subsequent `provider.shutdown()` calls can join worker threads cleanly.
                self.export_cancel.cancel();
            }
            if let Some(provider) = providers.tracer_provider.take()
                && let Err(err) = provider.shutdown()
            {
                tracing::warn!(
                    otel_scope = self.id,
                    error = ?err,
                    "Failed to shutdown OpenTelemetry tracer provider"
                );
                errors.push(format!("tracer_provider: {err:?}"));
            }
            if let Some(provider) = providers.logger_provider.take()
                && let Err(err) = provider.shutdown()
            {
                tracing::warn!(
                    otel_scope = self.id,
                    error = ?err,
                    "Failed to shutdown OpenTelemetry logger provider"
                );
                errors.push(format!("logger_provider: {err:?}"));
            }
            if let Some(provider) = providers.meter_provider.take()
                && let Err(err) = provider.shutdown()
            {
                tracing::warn!(
                    otel_scope = self.id,
                    error = ?err,
                    "Failed to shutdown OpenTelemetry meter provider"
                );
                errors.push(format!("meter_provider: {err:?}"));
            }
            // Cancel any remaining in-flight HTTP export workers in case an SDK
            // shutdown wait timed out while multiple batches were queued against
            // an unresponsive collector.
            self.export_cancel.cancel();
            let combined = (!errors.is_empty()).then(|| errors.join("; "));
            let _ = self.shutdown_error.set(combined);
        }
        match self.shutdown_error.get().and_then(Option::as_deref) {
            Some(msg) => Err(actr_protocol::ActrError::Internal(format!(
                "OpenTelemetry session shutdown failed: {msg}"
            ))),
            None => Ok(()),
        }
    }

    fn is_active(&self) -> bool {
        let guard = SCOPED_OTEL_SESSIONS
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.contains_key(&self.id)
    }
}

#[cfg(feature = "opentelemetry")]
impl Drop for OtelSessionInner {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

impl OtelSessionGuard {
    /// Unique non-zero identifier for an active session, or `0` for a no-op guard.
    pub fn id(&self) -> u64 {
        #[cfg(feature = "opentelemetry")]
        {
            self.inner.as_ref().map_or(0, |inner| inner.id)
        }
        #[cfg(not(feature = "opentelemetry"))]
        {
            self.id
        }
    }

    /// Whether this session is still registered and able to export telemetry.
    pub fn is_active(&self) -> bool {
        #[cfg(feature = "opentelemetry")]
        {
            self.inner.as_ref().is_some_and(|inner| inner.is_active())
        }
        #[cfg(not(feature = "opentelemetry"))]
        {
            self.active
                .as_ref()
                .is_some_and(|active| active.load(std::sync::atomic::Ordering::Acquire))
        }
    }

    /// Explicitly unregister this session, flush/shut down its OTLP providers,
    /// log any provider shutdown failures, and return an error if any failed.
    ///
    /// Idempotent: subsequent calls return the recorded outcome from the first
    /// shutdown without re-running provider shutdown.
    pub fn try_shutdown(&self) -> ActrResult<()> {
        #[cfg(feature = "opentelemetry")]
        if let Some(ref inner) = self.inner {
            return inner.shutdown();
        }
        #[cfg(not(feature = "opentelemetry"))]
        if let Some(ref active) = self.active {
            active.store(false, std::sync::atomic::Ordering::Release);
        }
        Ok(())
    }

    /// Explicitly unregister this session and flush/shut down its OTLP providers,
    /// reporting any provider shutdown failures via `tracing::warn!`.
    ///
    /// Idempotent: subsequent calls and later drops of remaining clones are no-ops.
    pub fn shutdown(&self) {
        let _ = self.try_shutdown();
    }

    /// Run an async future inside this node's OpenTelemetry session scope.
    #[inline(always)]
    pub fn scope<F: Future>(&self, future: F) -> OtelScopedFuture<F> {
        with_otel_scope_index(self.id(), future)
    }

    /// Run a synchronous closure inside this node's OpenTelemetry session scope.
    pub fn scope_sync<R>(&self, f: impl FnOnce() -> R) -> R {
        let idx = self.id();
        if idx == 0 {
            return f();
        }
        struct Reset(Option<u64>);
        impl Drop for Reset {
            fn drop(&mut self) {
                SYNC_OTEL_SCOPE_INDEX.with(|cell| cell.set(self.0));
            }
        }
        let prev = SYNC_OTEL_SCOPE_INDEX.with(|cell| cell.replace(Some(idx)));
        let _reset = Reset(prev);
        f()
    }
}

/// Run an async future inside an optional OpenTelemetry session scope.
#[inline(always)]
pub fn scope_otel_session<F: Future>(
    session: Option<&OtelSessionGuard>,
    future: F,
) -> OtelScopedFuture<F> {
    with_otel_scope_index(session.map_or(0, OtelSessionGuard::id), future)
}

/// Run a synchronous closure inside an optional OpenTelemetry session scope.
pub fn scope_otel_session_sync<R>(session: Option<&OtelSessionGuard>, f: impl FnOnce() -> R) -> R {
    match session {
        Some(guard) if guard.id() != 0 => guard.scope_sync(f),
        _ => f(),
    }
}

/// Initialize the process-global subscriber once with a platform logging layer
/// plus the dynamic multi-session OpenTelemetry router layers.
///
/// Subsequent per-node OTel exporters are attached and detached dynamically via
/// [`register_otel_session`].
pub fn init_scoped_observability_with_layer<L>(
    filter_level: &str,
    platform_layer: Option<L>,
) -> ActrResult<()>
where
    L: Layer<tracing_subscriber::Registry> + Send + Sync + 'static,
{
    let level_directive = std::env::var("RUST_LOG")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| filter_level.to_string());
    let env_filter = EnvFilter::try_new(level_directive).unwrap_or_else(|_| EnvFilter::new("info"));

    let filtered_output_layer: BoxedLayer<tracing_subscriber::Registry> =
        if let Some(layer) = platform_layer {
            layer.with_filter(env_filter).boxed()
        } else {
            create_default_fmt_layer().with_filter(env_filter).boxed()
        };

    #[cfg(not(feature = "opentelemetry"))]
    {
        let _ = tracing_subscriber::registry()
            .with(filtered_output_layer)
            .try_init();
    }

    #[cfg(feature = "opentelemetry")]
    {
        ensure_text_map_propagator();
        let otel_trace_layer = tracing_opentelemetry::layer()
            .with_tracer(ScopedDispatchTracer)
            .with_filter(ScopedActiveFilter);
        let _ = tracing_subscriber::registry()
            .with(filtered_output_layer)
            .with(ScopedSessionInheritanceLayer)
            .with(otel_trace_layer)
            .with(ScopedLogsRouterLayer)
            .try_init();
    }

    Ok(())
}

/// Register an isolated per-node OpenTelemetry session when `cfg.tracing_enabled`
/// or `cfg.logs_enabled` is true. Returns `Ok(None)` when both are disabled.
pub fn register_otel_session(cfg: &ObservabilityConfig) -> ActrResult<Option<OtelSessionGuard>> {
    if !cfg.tracing_enabled && !cfg.logs_enabled {
        return Ok(None);
    }

    #[cfg(not(feature = "opentelemetry"))]
    {
        let _ = cfg;
        Ok(None)
    }

    #[cfg(feature = "opentelemetry")]
    {
        ensure_text_map_propagator();
        let export_cancel = tokio_util::sync::CancellationToken::new();
        let mut tracer_provider = None;
        let mut tracer = None;
        let mut meter_provider = None;
        let mut logger_provider = None;
        let mut logs_bridge = None;

        if cfg.tracing_enabled {
            let provider =
                build_otel_provider_isolated_with_cancel(cfg, Some(export_cancel.clone()))?;
            tracer = Some(provider.tracer("actr-runtime"));
            tracer_provider = Some(provider);
            meter_provider = Some(build_meter_provider_with_cancel(
                cfg,
                Some(export_cancel.clone()),
            )?);
        }
        if cfg.logs_enabled {
            let provider = build_logs_provider_with_cancel(cfg, Some(export_cancel.clone()))?;
            logs_bridge = Some(OpenTelemetryTracingBridge::new(&provider));
            logger_provider = Some(provider);
        }

        let entry = Arc::new(ScopedOtelEntry {
            tracer,
            targets_filter: otel_targets_filter(cfg),
            logs_bridge,
            meter_provider: meter_provider.clone(),
        });
        let id = NEXT_OTEL_SCOPE_INDEX.fetch_add(1, Ordering::Relaxed);
        {
            let mut guard = SCOPED_OTEL_SESSIONS
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.insert(id, entry);
            ACTIVE_OTEL_SESSIONS.fetch_add(1, Ordering::Relaxed);
        }

        Ok(Some(OtelSessionGuard {
            inner: Some(Arc::new(OtelSessionInner {
                id,
                providers: std::sync::Mutex::new(Some(OtelSessionProviders {
                    tracer_provider,
                    logger_provider,
                    meter_provider,
                })),
                export_cancel,
                shutdown_error: std::sync::OnceLock::new(),
            })),
        }))
    }
}

#[cfg(feature = "opentelemetry")]
#[doc(hidden)]
pub fn register_otel_session_with_providers(
    cfg: &ObservabilityConfig,
    tracer_provider: Option<SdkTracerProvider>,
    logger_provider: Option<SdkLoggerProvider>,
    meter_provider: Option<SdkMeterProvider>,
) -> OtelSessionGuard {
    register_otel_session_with_providers_and_cancel(
        cfg,
        tracer_provider,
        logger_provider,
        meter_provider,
        tokio_util::sync::CancellationToken::new(),
    )
}

#[cfg(feature = "opentelemetry")]
fn register_otel_session_with_providers_and_cancel(
    cfg: &ObservabilityConfig,
    tracer_provider: Option<SdkTracerProvider>,
    logger_provider: Option<SdkLoggerProvider>,
    meter_provider: Option<SdkMeterProvider>,
    export_cancel: tokio_util::sync::CancellationToken,
) -> OtelSessionGuard {
    ensure_text_map_propagator();
    let tracer = tracer_provider
        .as_ref()
        .map(|provider| provider.tracer("actr-runtime"));
    let logs_bridge = logger_provider
        .as_ref()
        .map(OpenTelemetryTracingBridge::new);
    let entry = Arc::new(ScopedOtelEntry {
        tracer,
        targets_filter: otel_targets_filter(cfg),
        logs_bridge,
        meter_provider: meter_provider.clone(),
    });
    let id = NEXT_OTEL_SCOPE_INDEX.fetch_add(1, Ordering::Relaxed);
    {
        let mut guard = SCOPED_OTEL_SESSIONS
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.insert(id, entry);
        ACTIVE_OTEL_SESSIONS.fetch_add(1, Ordering::Relaxed);
    }
    OtelSessionGuard {
        inner: Some(Arc::new(OtelSessionInner {
            id,
            providers: std::sync::Mutex::new(Some(OtelSessionProviders {
                tracer_provider,
                logger_provider,
                meter_provider,
            })),
            export_cancel,
            shutdown_error: std::sync::OnceLock::new(),
        })),
    }
}

#[cfg(feature = "opentelemetry")]
struct ScopedSessionInheritanceLayer;

#[cfg(feature = "opentelemetry")]
impl<S> Layer<S> for ScopedSessionInheritanceLayer
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        id: &tracing::span::Id,
        ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if ACTIVE_OTEL_SESSIONS.load(Ordering::Relaxed) == 0 {
            return;
        }
        let inherited = explicit_otel_scope_index().or_else(|| {
            let parent = if attrs.is_root() {
                None
            } else if let Some(parent_id) = attrs.parent() {
                ctx.span(parent_id)
            } else {
                ctx.lookup_current()
            };
            parent.and_then(|span| span.extensions().get::<ScopedOtelIndex>().map(|s| s.0))
        });
        if let (Some(scope_idx), Some(span)) = (inherited, ctx.span(id)) {
            span.extensions_mut().insert(ScopedOtelIndex(scope_idx));
        }
    }

    fn on_enter(&self, id: &tracing::span::Id, ctx: tracing_subscriber::layer::Context<'_, S>) {
        let scope_idx = if ACTIVE_OTEL_SESSIONS.load(Ordering::Relaxed) == 0 {
            None
        } else {
            ctx.span(id)
                .and_then(|span| span.extensions().get::<ScopedOtelIndex>().map(|s| s.0))
        };
        ENTERED_SPAN_SESSIONS.with(|stack| stack.borrow_mut().push(scope_idx));
    }

    fn on_exit(&self, _id: &tracing::span::Id, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        ENTERED_SPAN_SESSIONS.with(|stack| {
            let _ = stack.borrow_mut().pop();
        });
    }
}

#[cfg(feature = "opentelemetry")]
struct ScopedActiveFilter;

#[cfg(feature = "opentelemetry")]
impl<S> tracing_subscriber::layer::Filter<S> for ScopedActiveFilter {
    fn enabled(
        &self,
        meta: &tracing::Metadata<'_>,
        _ctx: &tracing_subscriber::layer::Context<'_, S>,
    ) -> bool {
        if ACTIVE_OTEL_SESSIONS.load(Ordering::Relaxed) == 0 || IN_OTEL_DISPATCH.with(Cell::get) {
            return false;
        }
        let Some(entry) = current_scoped_entry() else {
            return false;
        };
        entry.tracer.is_some()
            && entry
                .targets_filter
                .would_enable(meta.target(), meta.level())
    }
}

#[cfg(feature = "opentelemetry")]
struct ScopedDispatchTracer;

#[cfg(feature = "opentelemetry")]
enum ScopedSpan {
    Exported(Box<opentelemetry_sdk::trace::Span>),
    Noop(opentelemetry::trace::noop::NoopSpan),
}

#[cfg(feature = "opentelemetry")]
impl OtelSpanTrait for ScopedSpan {
    fn add_event_with_timestamp<T>(
        &mut self,
        name: T,
        timestamp: std::time::SystemTime,
        attributes: Vec<KeyValue>,
    ) where
        T: Into<std::borrow::Cow<'static, str>>,
    {
        match self {
            Self::Exported(span) => span.add_event_with_timestamp(name, timestamp, attributes),
            Self::Noop(span) => span.add_event_with_timestamp(name, timestamp, attributes),
        }
    }

    fn span_context(&self) -> &SpanContext {
        match self {
            Self::Exported(span) => span.span_context(),
            Self::Noop(span) => span.span_context(),
        }
    }

    fn is_recording(&self) -> bool {
        match self {
            Self::Exported(span) => span.is_recording(),
            Self::Noop(span) => span.is_recording(),
        }
    }

    fn set_attribute(&mut self, attribute: KeyValue) {
        match self {
            Self::Exported(span) => span.set_attribute(attribute),
            Self::Noop(span) => span.set_attribute(attribute),
        }
    }

    fn set_status(&mut self, status: Status) {
        match self {
            Self::Exported(span) => span.set_status(status),
            Self::Noop(span) => span.set_status(status),
        }
    }

    fn update_name<T>(&mut self, new_name: T)
    where
        T: Into<std::borrow::Cow<'static, str>>,
    {
        match self {
            Self::Exported(span) => span.update_name(new_name),
            Self::Noop(span) => span.update_name(new_name),
        }
    }

    fn add_link(&mut self, span_context: SpanContext, attributes: Vec<KeyValue>) {
        match self {
            Self::Exported(span) => span.add_link(span_context, attributes),
            Self::Noop(span) => span.add_link(span_context, attributes),
        }
    }

    fn end_with_timestamp(&mut self, timestamp: std::time::SystemTime) {
        match self {
            Self::Exported(span) => span.end_with_timestamp(timestamp),
            Self::Noop(span) => span.end_with_timestamp(timestamp),
        }
    }
}

#[cfg(feature = "opentelemetry")]
impl Tracer for ScopedDispatchTracer {
    type Span = ScopedSpan;

    fn build_with_context(
        &self,
        builder: SpanBuilder,
        parent_cx: &opentelemetry::Context,
    ) -> Self::Span {
        if let Some(Some(span)) = with_otel_reentrancy_guard(|| {
            current_scoped_entry().and_then(|entry| {
                entry.tracer.as_ref().map(|tracer| {
                    ScopedSpan::Exported(Box::new(tracer.build_with_context(builder, parent_cx)))
                })
            })
        }) {
            return span;
        }
        ScopedSpan::Noop(opentelemetry::trace::noop::NoopSpan::DEFAULT)
    }
}

#[cfg(feature = "opentelemetry")]
struct ScopedLogsRouterLayer;

#[cfg(feature = "opentelemetry")]
impl<S> Layer<S> for ScopedLogsRouterLayer
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        id: &tracing::span::Id,
        ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let _ = with_otel_reentrancy_guard(|| {
            let Some(entry) = current_scoped_entry() else {
                return;
            };
            if let Some(ref bridge) = entry.logs_bridge
                && entry
                    .targets_filter
                    .would_enable(attrs.metadata().target(), attrs.metadata().level())
            {
                bridge.on_new_span(attrs, id, ctx);
            }
        });
    }

    fn on_record(
        &self,
        id: &tracing::span::Id,
        values: &tracing::span::Record<'_>,
        ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let _ = with_otel_reentrancy_guard(|| {
            let Some(entry) = current_scoped_entry() else {
                return;
            };
            if let Some(ref bridge) = entry.logs_bridge {
                bridge.on_record(id, values, ctx);
            }
        });
    }

    fn on_event(&self, event: &tracing::Event<'_>, ctx: tracing_subscriber::layer::Context<'_, S>) {
        let _ = with_otel_reentrancy_guard(|| {
            let Some(entry) = current_scoped_entry() else {
                return;
            };
            if let Some(ref bridge) = entry.logs_bridge
                && entry
                    .targets_filter
                    .would_enable(event.metadata().target(), event.metadata().level())
            {
                bridge.on_event(event, ctx);
            }
        });
    }
}

#[cfg(feature = "opentelemetry")]
fn active_meter(name: &'static str) -> opentelemetry::metrics::Meter {
    if let Some(entry) = current_scoped_entry() {
        return match entry.meter_provider {
            Some(ref provider) => provider.meter(name),
            None => opentelemetry::metrics::noop::NoopMeterProvider::new().meter(name),
        };
    }
    if ACTIVE_OTEL_SESSIONS.load(Ordering::Relaxed) > 0 {
        return opentelemetry::metrics::noop::NoopMeterProvider::new().meter(name);
    }
    opentelemetry::global::meter(name)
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

#[cfg(all(feature = "opentelemetry", test))]
type DnsLookupOverride =
    Arc<dyn Fn(&str, u16) -> std::io::Result<Vec<std::net::SocketAddr>> + Send + Sync>;

#[cfg(all(feature = "opentelemetry", test))]
#[derive(Clone, Default)]
struct TestPublicClientOptions {
    dns_override: Option<DnsLookupOverride>,
    allowed_fixture: Option<(String, std::net::SocketAddr)>,
    extra_root_pem: Option<Vec<u8>>,
    request_timeout: Option<std::time::Duration>,
    max_response_bytes: Option<usize>,
    export_cancel: Option<tokio_util::sync::CancellationToken>,
}

#[cfg(feature = "opentelemetry")]
fn validate_exporter_config(config: &ObservabilityConfig) -> ActrResult<()> {
    if !config.enforce_public_destination {
        return Ok(());
    }
    if config.ca_cert_path.is_some() {
        return Err(actr_protocol::ActrError::InvalidArgument(
            "Profile-provided OTLP exporters cannot specify ca_cert_path".into(),
        ));
    }
    actr_protocol::app_profile::check_otlp_endpoint_url(&config.tracing_endpoint).map_err(|err| {
        actr_protocol::ActrError::InvalidArgument(format!(
            "Profile-provided OTLP endpoint violates public HTTPS policy: {err}"
        ))
    })
}

#[cfg(feature = "opentelemetry")]
async fn lookup_otlp_host_addrs(
    host: &str,
    port: u16,
    #[cfg(test)] dns_override: Option<&DnsLookupOverride>,
) -> std::io::Result<Vec<std::net::SocketAddr>> {
    #[cfg(test)]
    if let Some(override_fn) = dns_override {
        return override_fn(host, port);
    }
    Ok(tokio::net::lookup_host((host, port)).await?.collect())
}

#[cfg(feature = "opentelemetry")]
fn validate_public_otlp_addrs(
    host: &str,
    addrs: Vec<std::net::SocketAddr>,
) -> std::io::Result<Vec<std::net::SocketAddr>> {
    if addrs.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            format!("OTLP host '{host}' returned no DNS address records"),
        ));
    }
    if let Some(forbidden) = addrs
        .iter()
        .find(|addr| actr_protocol::uri::is_forbidden_address(addr.ip()))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "OTLP host '{host}' resolved to non-public address {}",
                forbidden.ip()
            ),
        ));
    }
    Ok(addrs)
}

#[cfg(feature = "opentelemetry")]
struct PublicOtlpDnsResolver {
    #[cfg(test)]
    dns_override: Option<DnsLookupOverride>,
    #[cfg(test)]
    allowed_fixture: Option<(String, std::net::SocketAddr)>,
}

#[cfg(feature = "opentelemetry")]
fn validate_public_otlp_host(raw_host: &str) -> Result<(), &'static str> {
    if raw_host.is_empty()
        || raw_host.trim() != raw_host
        || raw_host
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err("host must be nonempty without whitespace or control characters");
    }
    if let Some(bracketed) = raw_host.strip_prefix('[') {
        let ipv6_str = bracketed
            .strip_suffix(']')
            .ok_or("invalid bracketed IPv6 literal")?;
        let ipv6: std::net::Ipv6Addr = ipv6_str.parse().map_err(|_| "invalid IPv6 literal")?;
        if actr_protocol::uri::is_forbidden_address(std::net::IpAddr::V6(ipv6)) {
            return Err("must target a public IP address");
        }
        return Ok(());
    }
    if raw_host.contains(['[', ']']) {
        return Err("invalid bracket character in host");
    }
    if let Ok(ip) = raw_host.parse::<std::net::IpAddr>() {
        if actr_protocol::uri::is_forbidden_address(ip) {
            return Err("must target a public IP address");
        }
        return Ok(());
    }
    let normalized = raw_host.trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty()
        || normalized == "localhost"
        || normalized.ends_with(".localhost")
        || normalized == "local"
        || normalized.ends_with(".local")
        || normalized == "alt"
        || normalized.ends_with(".alt")
    {
        return Err("must target a public DNS host");
    }
    Ok(())
}

#[cfg(feature = "opentelemetry")]
impl reqwest::dns::Resolve for PublicOtlpDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        #[cfg(test)]
        let dns_override = self.dns_override.clone();
        #[cfg(test)]
        let allowed_fixture = self.allowed_fixture.clone();
        Box::pin(async move {
            let url_host = if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host.clone()
            };
            if let Err(reason) = validate_public_otlp_host(&url_host) {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("OTLP host '{host}' violates public destination policy: {reason}"),
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            let lookup_host = host
                .strip_prefix('[')
                .and_then(|h| h.strip_suffix(']'))
                .unwrap_or(&host);
            let addrs = lookup_otlp_host_addrs(
                lookup_host,
                0,
                #[cfg(test)]
                dns_override.as_ref(),
            )
            .await?;
            #[cfg(test)]
            if let Some((ref allowed_domain, allowed_addr)) = allowed_fixture
                && lookup_host.eq_ignore_ascii_case(allowed_domain)
                && addrs == vec![allowed_addr]
            {
                let iter: reqwest::dns::Addrs = Box::new(addrs.into_iter());
                return Ok(iter);
            }
            let validated = validate_public_otlp_addrs(lookup_host, addrs)?;
            let iter: reqwest::dns::Addrs = Box::new(validated.into_iter());
            Ok(iter)
        })
    }
}

#[cfg(feature = "opentelemetry")]
fn validate_public_reqwest_url(url: &reqwest::Url) -> std::io::Result<()> {
    if url.as_str().is_empty()
        || url
            .as_str()
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Profile-provided OTLP HTTP URL must not contain whitespace or control characters",
        ));
    }
    if url.scheme() != "https" {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Profile-provided OTLP HTTP exporter requires an https:// URL",
        ));
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Profile-provided OTLP HTTP URL must not contain credentials, query, or fragment",
        ));
    }
    if url.port() == Some(0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Profile-provided OTLP HTTP URL port must be non-zero",
        ));
    }
    let host_str = url.host_str().filter(|h| !h.is_empty()).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Profile-provided OTLP HTTP URL has no host",
        )
    })?;
    if let Err(reason) = validate_public_otlp_host(host_str) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "Profile-provided OTLP HTTP destination '{url}' violates public destination policy: {reason}"
            ),
        ));
    }
    Ok(())
}

/// End-to-end deadline for a single Profile-selected OTLP HTTP export (covering
/// DNS, TCP, TLS handshake, response headers, and bounded response body read).
/// Kept below `opentelemetry_sdk`'s 5-second `shutdown()` wait so a stalled
/// collector fails cleanly before SDK shutdown gives up.
#[cfg(feature = "opentelemetry")]
const PROFILE_OTLP_HTTP_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

/// Maximum response body size buffered from a Profile-selected OTLP HTTP
/// collector (64 KiB, enforced even for `Transfer-Encoding: chunked`).
#[cfg(feature = "opentelemetry")]
const PROFILE_OTLP_HTTP_MAX_RESPONSE_BYTES: usize = 64 * 1024;

#[cfg(feature = "opentelemetry")]
#[derive(Debug, Clone)]
struct OtlpHttpClient {
    client: reqwest::Client,
    runtime: std::sync::Arc<BackgroundTokioRuntime>,
    enforce_public_destination: bool,
    request_timeout: Option<std::time::Duration>,
    max_response_bytes: Option<usize>,
    export_cancel: tokio_util::sync::CancellationToken,
    #[cfg(test)]
    inflight_exports: std::sync::Arc<AtomicUsize>,
}

#[cfg(all(feature = "opentelemetry", test))]
impl OtlpHttpClient {
    fn weak_runtime(&self) -> std::sync::Weak<BackgroundTokioRuntime> {
        std::sync::Arc::downgrade(&self.runtime)
    }

    fn inflight_exports(&self) -> std::sync::Arc<AtomicUsize> {
        std::sync::Arc::clone(&self.inflight_exports)
    }
}

#[cfg(feature = "opentelemetry")]
async fn read_otlp_http_response_body(
    mut response: reqwest::Response,
    max_response_bytes: Option<usize>,
) -> std::result::Result<Bytes, HttpError> {
    let Some(limit) = max_response_bytes else {
        return Ok(response.bytes().await?);
    };
    if let Some(content_len) = response.content_length()
        && content_len > limit as u64
    {
        return Err(Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "Profile-provided OTLP HTTP response Content-Length ({content_len}) exceeds {limit}-byte limit"
            ),
        )) as HttpError);
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if buf.len().saturating_add(chunk.len()) > limit {
            return Err(Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("Profile-provided OTLP HTTP response body exceeds {limit}-byte limit"),
            )) as HttpError);
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(buf))
}

/// Strip all host/environment headers from Profile-selected OTLP HTTP exports.
///
/// `opentelemetry-otlp` merges `OTEL_EXPORTER_OTLP_HEADERS` and signal-specific
/// `OTEL_EXPORTER_OTLP_*_HEADERS` into outgoing requests even when a custom
/// `HttpClient` is supplied. Profile-selected collectors must not receive the
/// host's collector credentials, so retain only static transport framing
/// headers (`content-type` and optional `content-encoding`).
#[cfg(feature = "opentelemetry")]
fn sanitize_profile_http_headers(headers: &mut reqwest::header::HeaderMap) {
    let content_type = headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| match v {
            "application/x-protobuf" => Some(reqwest::header::HeaderValue::from_static(
                "application/x-protobuf",
            )),
            "application/json" => Some(reqwest::header::HeaderValue::from_static(
                "application/json",
            )),
            _ => None,
        })
        .unwrap_or_else(|| reqwest::header::HeaderValue::from_static("application/x-protobuf"));
    let content_encoding = headers
        .get(reqwest::header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| match v {
            "gzip" => Some(reqwest::header::HeaderValue::from_static("gzip")),
            "zstd" => Some(reqwest::header::HeaderValue::from_static("zstd")),
            _ => None,
        });
    headers.clear();
    headers.insert(reqwest::header::CONTENT_TYPE, content_type);
    if let Some(encoding) = content_encoding {
        headers.insert(reqwest::header::CONTENT_ENCODING, encoding);
    }
}

/// Strip all host/environment gRPC metadata from Profile-selected OTLP gRPC exports.
///
/// `opentelemetry-otlp`'s `TonicExporterBuilder` invokes custom interceptors as
/// `interceptor.call(add_metadata(req)?)`, so clearing `req.metadata_mut()` here
/// runs *after* `add_metadata` has merged `OTEL_EXPORTER_OTLP_HEADERS` /
/// `OTEL_EXPORTER_OTLP_*_HEADERS` and removes all host metadata before dispatch.
#[cfg(feature = "opentelemetry")]
fn strip_profile_tonic_metadata(
    mut req: tonic::Request<()>,
) -> std::result::Result<tonic::Request<()>, tonic::Status> {
    *req.metadata_mut() = tonic::metadata::MetadataMap::new();
    Ok(req)
}

#[cfg(feature = "opentelemetry")]
#[async_trait::async_trait]
impl HttpClient for OtlpHttpClient {
    async fn send_bytes(
        &self,
        request: Request<Bytes>,
    ) -> std::result::Result<Response<Bytes>, HttpError> {
        if self.enforce_public_destination && request.uri().scheme_str() != Some("https") {
            return Err(Box::new(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Profile-provided OTLP HTTP exporter requires an https:// URI",
            )));
        }
        let client = self.client.clone();
        let enforce_public_destination = self.enforce_public_destination;
        let request_timeout = self.request_timeout;
        let max_response_bytes = self.max_response_bytes;
        let export_cancel = self.export_cancel.clone();
        #[cfg(test)]
        let inflight_exports = std::sync::Arc::clone(&self.inflight_exports);
        // `opentelemetry_sdk`'s BatchProcessor polls exporters on a dedicated std::thread
        // without a Tokio reactor; run reqwest on our background Tokio runtime so DNS/TLS
        // I/O always has a reactor regardless of caller context.
        self.runtime
            .handle()
            .spawn(async move {
                #[cfg(test)]
                struct InflightGuard(std::sync::Arc<AtomicUsize>);
                #[cfg(test)]
                impl Drop for InflightGuard {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                #[cfg(test)]
                let _inflight = {
                    inflight_exports.fetch_add(1, Ordering::SeqCst);
                    InflightGuard(inflight_exports)
                };

                let execute_fut = async move {
                    let mut request: reqwest::Request = request.try_into()?;
                    if enforce_public_destination {
                        validate_public_reqwest_url(request.url())?;
                        sanitize_profile_http_headers(request.headers_mut());
                    }
                    let response = client.execute(request).await?;
                    if enforce_public_destination && response.status().is_redirection() {
                        return Err(Box::new(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            format!(
                                "OTLP HTTP redirect ({}) is not permitted for Profile-provided exporters",
                                response.status()
                            ),
                        )) as HttpError);
                    }
                    let mut response = response.error_for_status()?;
                    let status = response.status();
                    let headers = std::mem::take(response.headers_mut());
                    let body = read_otlp_http_response_body(response, max_response_bytes).await?;
                    let mut response = Response::builder().status(status).body(body)?;
                    *response.headers_mut() = headers;
                    Ok::<_, HttpError>(response)
                };

                if let Some(timeout_dur) = request_timeout {
                    tokio::select! {
                        biased;
                        () = export_cancel.cancelled() => Err(Box::new(std::io::Error::new(
                            std::io::ErrorKind::Interrupted,
                            "Profile-provided OTLP HTTP export cancelled by session shutdown",
                        )) as HttpError),
                        timed = crate::timer::timeout(
                            crate::timer::ids::OTLP_HTTP_EXPORT_DEADLINE,
                            timeout_dur,
                            execute_fut,
                        ) => match timed {
                            Ok(res) => res,
                            Err(_) => Err(Box::new(std::io::Error::new(
                                std::io::ErrorKind::TimedOut,
                                format!(
                                    "Profile-provided OTLP HTTP export exceeded {timeout_dur:?} total deadline"
                                ),
                            )) as HttpError),
                        },
                    }
                } else {
                    execute_fut.await
                }
            })
            .await
            .map_err(|e| Box::new(e) as HttpError)?
    }
}

/// Build an OTLP HTTP client using `actr-hyper`'s `reqwest::Client` (which ships
/// with both native and webpki roots) plus an optional custom CA certificate.
#[cfg(all(feature = "opentelemetry", test))]
fn build_http_client_inner(
    config: &ObservabilityConfig,
    test_options: Option<&TestPublicClientOptions>,
) -> ActrResult<OtlpHttpClient> {
    build_http_client_with_cancel(config, None, test_options)
}

#[cfg(feature = "opentelemetry")]
fn build_http_client_with_cancel(
    config: &ObservabilityConfig,
    export_cancel: Option<tokio_util::sync::CancellationToken>,
    #[cfg(test)] test_options: Option<&TestPublicClientOptions>,
) -> ActrResult<OtlpHttpClient> {
    crate::wire::ensure_tls_provider();
    validate_exporter_config(config)?;
    let mut builder = reqwest::Client::builder();
    let (request_timeout, max_response_bytes) = if config.enforce_public_destination {
        #[cfg(test)]
        let timeout = test_options
            .and_then(|o| o.request_timeout)
            .unwrap_or(PROFILE_OTLP_HTTP_REQUEST_TIMEOUT);
        #[cfg(not(test))]
        let timeout = PROFILE_OTLP_HTTP_REQUEST_TIMEOUT;

        #[cfg(test)]
        let max_bytes = test_options
            .and_then(|o| o.max_response_bytes)
            .unwrap_or(PROFILE_OTLP_HTTP_MAX_RESPONSE_BYTES);
        #[cfg(not(test))]
        let max_bytes = PROFILE_OTLP_HTTP_MAX_RESPONSE_BYTES;

        builder = builder
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(timeout)
            .timeout(timeout)
            .dns_resolver(Arc::new(PublicOtlpDnsResolver {
                #[cfg(test)]
                dns_override: test_options.and_then(|o| o.dns_override.clone()),
                #[cfg(test)]
                allowed_fixture: test_options.and_then(|o| o.allowed_fixture.clone()),
            }));
        (Some(timeout), Some(max_bytes))
    } else {
        (None, None)
    };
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
    #[cfg(test)]
    if let Some(pem) = test_options.and_then(|o| o.extra_root_pem.as_deref()) {
        let cert = reqwest::Certificate::from_pem(pem).map_err(|e| {
            actr_protocol::ActrError::Internal(format!("failed to parse test OTLP CA cert: {e}"))
        })?;
        builder = builder.add_root_certificate(cert);
    }
    let client = builder.build().map_err(|e| {
        actr_protocol::ActrError::Internal(format!("OTLP HTTP client build failed: {e}"))
    })?;
    let runtime = std::sync::Arc::new(BackgroundTokioRuntime::new("actr-otlp-http")?);
    #[cfg(test)]
    let export_cancel = export_cancel
        .or_else(|| test_options.and_then(|o| o.export_cancel.clone()))
        .unwrap_or_default();
    #[cfg(not(test))]
    let export_cancel = export_cancel.unwrap_or_default();
    Ok(OtlpHttpClient {
        client,
        runtime,
        enforce_public_destination: config.enforce_public_destination,
        request_timeout,
        max_response_bytes,
        export_cancel,
        #[cfg(test)]
        inflight_exports: std::sync::Arc::new(AtomicUsize::new(0)),
    })
}

#[cfg(feature = "opentelemetry")]
fn build_public_tonic_channel(
    base_url: &str,
    #[cfg(test)] test_options: Option<&TestPublicClientOptions>,
) -> ActrResult<tonic::transport::Channel> {
    crate::wire::ensure_tls_provider();
    if !base_url.starts_with("https://") {
        return Err(actr_protocol::ActrError::InvalidArgument(format!(
            "Profile-provided OTLP gRPC endpoint '{base_url}' must use https://"
        )));
    }
    let endpoint = tonic::transport::Endpoint::from_shared(base_url.to_owned()).map_err(|err| {
        actr_protocol::ActrError::InvalidArgument(format!(
            "invalid OTLP gRPC endpoint '{base_url}': {err}"
        ))
    })?;
    if endpoint.uri().scheme_str() != Some("https") {
        return Err(actr_protocol::ActrError::InvalidArgument(format!(
            "Profile-provided OTLP gRPC endpoint '{base_url}' must use https://"
        )));
    }
    #[cfg_attr(not(test), allow(unused_mut))]
    let mut tls = tonic::transport::ClientTlsConfig::new().with_enabled_roots();
    #[cfg(test)]
    if let Some(pem) = test_options.and_then(|o| o.extra_root_pem.as_deref()) {
        tls = tls.ca_certificate(tonic::transport::Certificate::from_pem(pem));
    }
    let endpoint = endpoint
        .tls_config(tls)
        .map_err(|err| {
            actr_protocol::ActrError::Internal(format!("OTLP gRPC TLS config failed: {err}"))
        })?
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(10));

    let runtime = Arc::new(BackgroundTokioRuntime::new("actr-otlp-grpc")?);
    #[cfg(test)]
    let dns_override = test_options.and_then(|o| o.dns_override.clone());
    #[cfg(test)]
    let allowed_fixture = test_options.and_then(|o| o.allowed_fixture.clone());

    let channel = {
        let _enter = runtime.handle().enter();
        endpoint.connect_with_connector_lazy(tower::service_fn({
            let runtime = Arc::clone(&runtime);
            move |uri: tonic::transport::Uri| {
                let _keep_runtime = Arc::clone(&runtime);
                #[cfg(test)]
                let dns_override = dns_override.clone();
                #[cfg(test)]
                let allowed_fixture = allowed_fixture.clone();
                async move {
                    if uri.scheme_str() != Some("https") {
                        return Err(Box::new(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "Profile-provided OTLP gRPC exporter requires https://",
                        ))
                            as Box<dyn std::error::Error + Send + Sync>);
                    }
                    let raw_host = uri.host().ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "OTLP gRPC endpoint URI has no host",
                        )
                    })?;
                    let url_host = if raw_host.contains(':') && !raw_host.starts_with('[') {
                        format!("[{raw_host}]")
                    } else {
                        raw_host.to_owned()
                    };
                    if let Err(reason) = validate_public_otlp_host(&url_host) {
                        return Err(Box::new(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            format!(
                                "OTLP gRPC host '{raw_host}' violates public destination policy: {reason}"
                            ),
                        ))
                            as Box<dyn std::error::Error + Send + Sync>);
                    }
                    let lookup_host = raw_host
                        .strip_prefix('[')
                        .and_then(|h| h.strip_suffix(']'))
                        .unwrap_or(raw_host);
                    let port = uri.port_u16().unwrap_or(443);
                    let addrs = lookup_otlp_host_addrs(
                        lookup_host,
                        port,
                        #[cfg(test)]
                        dns_override.as_ref(),
                    )
                    .await?;
                    #[cfg(test)]
                    let validated = if let Some((ref allowed_domain, allowed_addr)) =
                        allowed_fixture
                        && lookup_host.eq_ignore_ascii_case(allowed_domain)
                        && addrs == vec![allowed_addr]
                    {
                        addrs
                    } else {
                        validate_public_otlp_addrs(lookup_host, addrs)?
                    };
                    #[cfg(not(test))]
                    let validated = validate_public_otlp_addrs(lookup_host, addrs)?;

                    let stream = tokio::net::TcpStream::connect(&validated[..]).await?;
                    let _ = stream.set_nodelay(true);
                    Ok(hyper_util::rt::TokioIo::new(stream))
                }
            }
        }))
    };
    Ok(channel)
}

#[cfg(all(feature = "opentelemetry", test))]
fn build_span_exporter_inner(
    config: &ObservabilityConfig,
    test_options: Option<&TestPublicClientOptions>,
) -> ActrResult<opentelemetry_otlp::SpanExporter> {
    build_span_exporter_with_cancel(config, None, test_options)
}

#[cfg(feature = "opentelemetry")]
fn build_span_exporter_with_cancel(
    config: &ObservabilityConfig,
    export_cancel: Option<tokio_util::sync::CancellationToken>,
    #[cfg(test)] test_options: Option<&TestPublicClientOptions>,
) -> ActrResult<opentelemetry_otlp::SpanExporter> {
    validate_exporter_config(config)?;
    let resolved = resolve_otlp_endpoint(&config.tracing_endpoint, config.ca_cert_path.is_some());
    match resolved.transport {
        OtlpTransport::Grpc if config.enforce_public_destination => {
            let channel = build_public_tonic_channel(
                &resolved.base_url,
                #[cfg(test)]
                test_options,
            )?;
            opentelemetry_otlp::SpanExporter::builder()
                .with_tonic()
                .with_channel(channel)
                .with_interceptor(strip_profile_tonic_metadata)
                .build()
        }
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
            let client = build_http_client_with_cancel(
                config,
                export_cancel,
                #[cfg(test)]
                test_options,
            )?;
            let endpoint = http_signal_endpoint(&resolved.base_url, "/v1/traces");
            let builder = opentelemetry_otlp::SpanExporter::builder()
                .with_http()
                .with_http_client(client)
                .with_endpoint(endpoint);
            let builder = if config.enforce_public_destination {
                // Note: `opentelemetry-otlp` ignores `with_timeout` when a custom
                // `HttpClient` is supplied; `OtlpHttpClient` enforces the actual
                // connection-through-body deadline directly.
                builder
                    .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
                    .with_timeout(PROFILE_OTLP_HTTP_REQUEST_TIMEOUT)
            } else {
                builder
            };
            builder.build()
        }
    }
    .map_err(|e| actr_protocol::ActrError::Internal(format!("OTLP exporter build failed: {e}")))
}

#[cfg(all(feature = "opentelemetry", test))]
fn build_log_exporter_inner(
    config: &ObservabilityConfig,
    test_options: Option<&TestPublicClientOptions>,
) -> ActrResult<opentelemetry_otlp::LogExporter> {
    build_log_exporter_with_cancel(config, None, test_options)
}

#[cfg(feature = "opentelemetry")]
fn build_log_exporter_with_cancel(
    config: &ObservabilityConfig,
    export_cancel: Option<tokio_util::sync::CancellationToken>,
    #[cfg(test)] test_options: Option<&TestPublicClientOptions>,
) -> ActrResult<opentelemetry_otlp::LogExporter> {
    validate_exporter_config(config)?;
    let resolved = resolve_otlp_endpoint(&config.tracing_endpoint, config.ca_cert_path.is_some());
    match resolved.transport {
        OtlpTransport::Grpc if config.enforce_public_destination => {
            let channel = build_public_tonic_channel(
                &resolved.base_url,
                #[cfg(test)]
                test_options,
            )?;
            opentelemetry_otlp::LogExporter::builder()
                .with_tonic()
                .with_channel(channel)
                .with_interceptor(strip_profile_tonic_metadata)
                .build()
        }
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
            let client = build_http_client_with_cancel(
                config,
                export_cancel,
                #[cfg(test)]
                test_options,
            )?;
            let endpoint = http_signal_endpoint(&resolved.base_url, "/v1/logs");
            let builder = opentelemetry_otlp::LogExporter::builder()
                .with_http()
                .with_http_client(client)
                .with_endpoint(endpoint);
            let builder = if config.enforce_public_destination {
                builder
                    .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
                    .with_timeout(PROFILE_OTLP_HTTP_REQUEST_TIMEOUT)
            } else {
                builder
            };
            builder.build()
        }
    }
    .map_err(|e| {
        actr_protocol::ActrError::Internal(format!("OTLP logs exporter build failed: {e}"))
    })
}

#[cfg(all(feature = "opentelemetry", test))]
fn build_metric_exporter_inner(
    config: &ObservabilityConfig,
    test_options: Option<&TestPublicClientOptions>,
) -> ActrResult<opentelemetry_otlp::MetricExporter> {
    build_metric_exporter_with_cancel(config, None, test_options)
}

#[cfg(feature = "opentelemetry")]
fn build_metric_exporter_with_cancel(
    config: &ObservabilityConfig,
    export_cancel: Option<tokio_util::sync::CancellationToken>,
    #[cfg(test)] test_options: Option<&TestPublicClientOptions>,
) -> ActrResult<opentelemetry_otlp::MetricExporter> {
    validate_exporter_config(config)?;
    let resolved = resolve_otlp_endpoint(&config.tracing_endpoint, config.ca_cert_path.is_some());
    match resolved.transport {
        OtlpTransport::Grpc if config.enforce_public_destination => {
            let channel = build_public_tonic_channel(
                &resolved.base_url,
                #[cfg(test)]
                test_options,
            )?;
            opentelemetry_otlp::MetricExporter::builder()
                .with_tonic()
                .with_channel(channel)
                .with_interceptor(strip_profile_tonic_metadata)
                .build()
        }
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
            let client = build_http_client_with_cancel(
                config,
                export_cancel,
                #[cfg(test)]
                test_options,
            )?;
            let endpoint = http_signal_endpoint(&resolved.base_url, "/v1/metrics");
            let builder = opentelemetry_otlp::MetricExporter::builder()
                .with_http()
                .with_http_client(client)
                .with_endpoint(endpoint);
            let builder = if config.enforce_public_destination {
                builder
                    .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
                    .with_timeout(PROFILE_OTLP_HTTP_REQUEST_TIMEOUT)
            } else {
                builder
            };
            builder.build()
        }
    }
    .map_err(|e| {
        actr_protocol::ActrError::Internal(format!("OTLP metrics exporter build failed: {e}"))
    })
}

#[cfg(feature = "opentelemetry")]
fn build_otel_provider_isolated_with_cancel(
    config: &ObservabilityConfig,
    export_cancel: Option<tokio_util::sync::CancellationToken>,
) -> ActrResult<SdkTracerProvider> {
    let exporter = build_span_exporter_with_cancel(
        config,
        export_cancel,
        #[cfg(test)]
        None,
    )?;

    let resource = Resource::builder()
        .with_service_name(config.tracing_service_name.clone())
        .with_attributes([KeyValue::new("telemetry.sdk.language", "rust")])
        .build();

    Ok(opentelemetry_sdk::trace::SdkTracerProvider::builder()
        .with_resource(resource)
        .with_batch_exporter(exporter)
        .build())
}

#[cfg(feature = "opentelemetry")]
fn build_otel_provider_isolated(config: &ObservabilityConfig) -> ActrResult<SdkTracerProvider> {
    build_otel_provider_isolated_with_cancel(config, None)
}

#[cfg(feature = "opentelemetry")]
fn build_otel_provider(config: &ObservabilityConfig) -> ActrResult<SdkTracerProvider> {
    let tracer_provider = build_otel_provider_isolated(config)?;
    opentelemetry::global::set_tracer_provider(tracer_provider.clone());
    ensure_text_map_propagator();
    Ok(tracer_provider)
}

/// Build the OTLP logs provider (`SdkLoggerProvider`) exporting to the same OTLP
/// endpoint as traces. Only called when `cfg.logs_enabled` is true. The emitted
/// log records carry the same resource (service.name) as traces, so the backend
/// can correlate logs with spans.
#[cfg(feature = "opentelemetry")]
fn build_logs_provider_with_cancel(
    config: &ObservabilityConfig,
    export_cancel: Option<tokio_util::sync::CancellationToken>,
) -> ActrResult<SdkLoggerProvider> {
    let exporter = build_log_exporter_with_cancel(
        config,
        export_cancel,
        #[cfg(test)]
        None,
    )?;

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

#[cfg(feature = "opentelemetry")]
fn build_logs_provider(config: &ObservabilityConfig) -> ActrResult<SdkLoggerProvider> {
    build_logs_provider_with_cancel(config, None)
}

/// Build the OTLP metrics provider (`SdkMeterProvider`) exporting to the same
/// OTLP endpoint (`/v1/metrics` for HTTP, or gRPC) with matching `service.name`.
#[cfg(feature = "opentelemetry")]
fn build_meter_provider_with_cancel(
    config: &ObservabilityConfig,
    export_cancel: Option<tokio_util::sync::CancellationToken>,
) -> ActrResult<SdkMeterProvider> {
    let exporter = build_metric_exporter_with_cancel(
        config,
        export_cancel,
        #[cfg(test)]
        None,
    )?;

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

#[cfg(feature = "opentelemetry")]
fn build_meter_provider(config: &ObservabilityConfig) -> ActrResult<SdkMeterProvider> {
    build_meter_provider_with_cancel(config, None)
}

/// Record workload attach latency and outcome.
pub(crate) fn record_attach_duration(duration_ms: f64, outcome: &'static str) {
    #[cfg(feature = "opentelemetry")]
    {
        let meter = active_meter("actr-hyper");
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
        let meter = active_meter("actr-hyper");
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
        let meter = active_meter("actr-hyper");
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
        let meter = active_meter("actr-hyper");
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
        .with_target(
            "opentelemetry",
            tracing_subscriber::filter::LevelFilter::OFF,
        )
        .with_target(
            "opentelemetry_sdk",
            tracing_subscriber::filter::LevelFilter::OFF,
        )
        .with_target(
            "opentelemetry_otlp",
            tracing_subscriber::filter::LevelFilter::OFF,
        )
        .with_target("h2", tracing::Level::WARN)
        .with_target("hyper", tracing::Level::WARN)
        .with_target("hyper_util", tracing::Level::WARN)
        .with_target("reqwest", tracing::Level::WARN)
        .with_target("tonic", tracing::Level::WARN)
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
