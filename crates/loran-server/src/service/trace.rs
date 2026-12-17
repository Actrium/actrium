use axum::http::Request;
use tower_http::{
    classify::{ServerErrorsAsFailures, SharedClassifier},
    trace::{MakeSpan, TraceLayer},
};
use tracing::{Span, info_span};

#[cfg(feature = "opentelemetry")]
use opentelemetry::{Context, propagation::Extractor, trace::TraceContextExt};
#[cfg(feature = "opentelemetry")]
use tracing_opentelemetry::OpenTelemetrySpanExt;

pub type HttpTraceLayer = TraceLayer<SharedClassifier<ServerErrorsAsFailures>, HttpMakeSpan>;

pub fn http_trace_layer() -> HttpTraceLayer {
    TraceLayer::new_for_http().make_span_with(HttpMakeSpan)
}

#[derive(Clone, Debug, Default)]
pub struct HttpMakeSpan;

impl<B> MakeSpan<B> for HttpMakeSpan {
    fn make_span(&mut self, request: &Request<B>) -> Span {
        let span = info_span!(
            "http.request",
            method = %request.method(),
            path = %request.uri().path(),
            version = ?request.version()
        );

        #[cfg(feature = "opentelemetry")]
        {
            if let Some(context) = extract_remote_context(request.headers()) {
                let _ = span.set_parent(context);
            }
            let route = request
                .extensions()
                .get::<axum::extract::MatchedPath>()
                .map(axum::extract::MatchedPath::as_str)
                .unwrap_or("UNMATCHED");
            let meter = opentelemetry::global::meter("loran-server");
            meter.u64_counter("loran_http_requests_total").build().add(
                1,
                &[
                    opentelemetry::KeyValue::new("method", request.method().as_str().to_owned()),
                    opentelemetry::KeyValue::new("path", route.to_owned()),
                ],
            );
        }

        span
    }
}

#[cfg(feature = "opentelemetry")]
fn extract_remote_context(headers: &axum::http::HeaderMap) -> Option<Context> {
    struct HeaderExtractor<'a>(&'a axum::http::HeaderMap);

    impl<'a> Extractor for HeaderExtractor<'a> {
        fn get(&self, key: &str) -> Option<&str> {
            self.0.get(key).and_then(|value| value.to_str().ok())
        }

        fn keys(&self) -> Vec<&str> {
            self.0.keys().map(|name| name.as_str()).collect()
        }
    }

    let context = opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.extract(&HeaderExtractor(headers))
    });
    let span_ref = context.span();
    let span_context = span_ref.span_context();
    if span_context.is_valid() {
        Some(context)
    } else {
        None
    }
}

#[cfg(all(test, feature = "opentelemetry"))]
mod tests {
    use super::*;
    use axum::{Router, body::Body, routing::get};
    use opentelemetry_sdk::error::OTelSdkResult;
    use opentelemetry_sdk::metrics::{
        PeriodicReader, SdkMeterProvider, Temporality,
        data::{AggregatedMetrics, MetricData, ResourceMetrics},
        exporter::PushMetricExporter,
    };
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tower::ServiceExt;

    #[derive(Clone, Default)]
    struct CapturingExporter(Arc<Mutex<BTreeMap<String, u64>>>);

    impl PushMetricExporter for CapturingExporter {
        async fn export(&self, metrics: &ResourceMetrics) -> OTelSdkResult {
            let mut series = self.0.lock().expect("lock poisoned");
            for scope_metrics in metrics.scope_metrics() {
                for metric in scope_metrics.metrics() {
                    if metric.name() != "loran_http_requests_total" {
                        continue;
                    }
                    if let AggregatedMetrics::U64(MetricData::Sum(sum)) = metric.data() {
                        for dp in sum.data_points() {
                            let path_attr = dp
                                .attributes()
                                .find(|kv| kv.key.as_str() == "path")
                                .map(|kv| kv.value.as_str().into_owned())
                                .unwrap_or_default();
                            series.insert(path_attr, dp.value());
                        }
                    }
                }
            }
            Ok(())
        }

        fn force_flush(&self) -> OTelSdkResult {
            Ok(())
        }

        fn shutdown_with_timeout(&self, _timeout: Duration) -> OTelSdkResult {
            Ok(())
        }

        fn temporality(&self) -> Temporality {
            Temporality::Cumulative
        }
    }

    #[tokio::test]
    async fn http_metric_uses_matched_route_template_for_distinct_app_ids() {
        let exporter = CapturingExporter::default();
        let reader = PeriodicReader::builder(exporter.clone())
            .with_interval(Duration::from_secs(60))
            .build();
        let provider = SdkMeterProvider::builder().with_reader(reader).build();
        opentelemetry::global::set_meter_provider(provider.clone());

        let app = Router::new()
            .route("/admin/api/apps/{app_id}", get(|| async { "ok" }))
            .layer(http_trace_layer());

        for path in [
            "/admin/api/apps/app-one",
            "/admin/api/apps/app-two",
            "/does-not-exist/abc",
        ] {
            let req = Request::builder()
                .method("GET")
                .uri(path)
                .body(Body::empty())
                .expect("request should build");
            let _ = app
                .clone()
                .oneshot(req)
                .await
                .expect("router should handle request");
        }

        provider
            .force_flush()
            .expect("meter provider flush should succeed");
        let _ = provider.shutdown();

        let series = exporter.0.lock().expect("lock poisoned");
        assert_eq!(series.get("/admin/api/apps/{app_id}"), Some(&2));
        assert_eq!(series.get("UNMATCHED"), Some(&1));
        assert!(!series.contains_key("/admin/api/apps/app-one"));
        assert!(!series.contains_key("/admin/api/apps/app-two"));
    }
}
