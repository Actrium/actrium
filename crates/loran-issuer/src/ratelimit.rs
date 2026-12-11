//! Per-IP rate limiting for Issuer and Realm management routes.

use axum::{body::Body, http::Request};
use governor::{
    RateLimiter, clock::DefaultClock, middleware::NoOpMiddleware,
    state::keyed::DefaultKeyedStateStore,
};
use platform::config::issuer::IssuerRateLimitConfig;
use std::{
    net::IpAddr,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::time::{Instant, MissedTickBehavior, interval_at};
use tokio_util::sync::CancellationToken;
use tower_governor::{
    GovernorLayer,
    errors::GovernorError,
    governor::{GovernorConfig, GovernorConfigBuilder},
    key_extractor::{KeyExtractor, PeerIpKeyExtractor},
};

const KEY_CLEANUP_INTERVAL: Duration = Duration::from_secs(60);
const KEY_SHRINK_INTERVAL: Duration = Duration::from_secs(300);

type IssuerLimiter =
    RateLimiter<IpAddr, DefaultKeyedStateStore<IpAddr>, DefaultClock, NoOpMiddleware>;

/// Realm management retains the default transport-peer limit.
pub fn ip_rate_limiter() -> GovernorLayer<PeerIpKeyExtractor, NoOpMiddleware, Body> {
    GovernorLayer::new(limiter_config(
        &IssuerRateLimitConfig::default(),
        PeerIpKeyExtractor,
    ))
}

pub(crate) fn issuer_rate_limiter(
    limits: &IssuerRateLimitConfig,
    cleanup_cancel: Option<&CancellationToken>,
) -> GovernorLayer<ClientIpKeyExtractor, NoOpMiddleware, Body> {
    let config = issuer_limiter_config(limits);
    if let Some(cancel) = cleanup_cancel {
        // The route services retain the limiter after the layer configuration is dropped.
        tokio::spawn(cleanup_idle_keys(
            Arc::downgrade(config.limiter()),
            cancel.clone(),
            KEY_CLEANUP_INTERVAL,
        ));
    }
    GovernorLayer::new(config)
}

fn issuer_limiter_config(
    limits: &IssuerRateLimitConfig,
) -> GovernorConfig<ClientIpKeyExtractor, NoOpMiddleware> {
    let extractor = ClientIpKeyExtractor {
        trusted_proxies: limits
            .trusted_proxies
            .iter()
            .map(IpAddr::to_canonical)
            .collect(),
    };
    limiter_config(limits, extractor)
}

fn limiter_config<K: KeyExtractor>(
    limits: &IssuerRateLimitConfig,
    extractor: K,
) -> GovernorConfig<K, NoOpMiddleware> {
    let refill_interval = Duration::from_secs(60) / limits.requests_per_minute.get();
    GovernorConfigBuilder::default()
        .period(refill_interval)
        .burst_size(limits.burst_size.get())
        .key_extractor(extractor)
        .finish()
        .expect("nonzero rate limits must produce a valid quota")
}

async fn cleanup_idle_keys(
    limiter: Weak<IssuerLimiter>,
    cancel: CancellationToken,
    interval: Duration,
) {
    let now = Instant::now();
    let mut ticker = interval_at(now + interval, interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut next_shrink = now + KEY_SHRINK_INTERVAL;

    loop {
        let tick = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            tick = ticker.tick() => tick,
        };
        let Some(limiter) = limiter.upgrade() else {
            return;
        };
        let shrink = tick >= next_shrink;
        if shrink {
            next_shrink = tick + KEY_SHRINK_INTERVAL;
        }

        // Scanning many client buckets can block a Tokio worker.
        let cleanup = tokio::task::spawn_blocking(move || {
            limiter.retain_recent();
            if shrink {
                limiter.shrink_to_fit();
            }
        });
        if cleanup.await.is_err() {
            return;
        }
    }
}

#[derive(Clone)]
pub(crate) struct ClientIpKeyExtractor {
    trusted_proxies: Vec<IpAddr>,
}

impl KeyExtractor for ClientIpKeyExtractor {
    type Key = IpAddr;

    fn extract<T>(&self, request: &Request<T>) -> Result<Self::Key, GovernorError> {
        let peer = PeerIpKeyExtractor.extract(request)?.to_canonical();
        if !self.trusted_proxies.contains(&peer) {
            return Ok(peer);
        }

        // A trusted proxy must replace this header. Fall back to the transport
        // peer when the header is missing, repeated, or not a single IP.
        let headers = request.headers().get_all("x-real-ip");
        let mut values = headers.iter();
        let client = match (values.next(), values.next()) {
            (Some(value), None) => value.to_str().ok().and_then(|ip| ip.parse::<IpAddr>().ok()),
            _ => None,
        };
        Ok(client.map(|ip| ip.to_canonical()).unwrap_or(peer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::ConnectInfo, http::StatusCode, routing::get};
    use std::{net::SocketAddr, num::NonZeroU32};
    use tower::ServiceExt;

    fn request(peer: &str, forwarded: &[&str]) -> Request<Body> {
        let mut builder =
            Request::builder().extension(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
        for value in forwarded {
            builder = builder.header("x-real-ip", *value);
        }
        builder.body(Body::empty()).unwrap()
    }

    #[test]
    fn ignores_forwarded_ip_from_untrusted_peer() {
        let extractor = ClientIpKeyExtractor {
            trusted_proxies: vec![IpAddr::from([127, 0, 0, 1])],
        };
        let mut request = request("192.0.2.10:443", &["198.51.100.1"]);
        request
            .headers_mut()
            .insert("x-forwarded-for", "198.51.100.2".parse().unwrap());
        assert_eq!(
            extractor.extract(&request).unwrap(),
            IpAddr::from([192, 0, 2, 10])
        );
    }

    #[test]
    fn trusted_proxy_requires_one_valid_ip() {
        let proxy = IpAddr::from([127, 0, 0, 1]);
        let extractor = ClientIpKeyExtractor {
            trusted_proxies: vec![proxy],
        };
        for headers in [
            &[][..],
            &["198.51.100.1", "198.51.100.2"],
            &["198.51.100.1, 198.51.100.2"],
            &["198.51.100.1:443"],
        ] {
            let request = request("127.0.0.1:443", headers);
            assert_eq!(extractor.extract(&request).unwrap(), proxy);
        }
        let request = request("[::ffff:127.0.0.1]:443", &["::ffff:198.51.100.1"]);
        assert_eq!(
            extractor.extract(&request).unwrap(),
            IpAddr::from([198, 51, 100, 1])
        );
    }

    #[tokio::test]
    async fn proxied_clients_have_independent_quotas() {
        let limits = IssuerRateLimitConfig {
            requests_per_minute: NonZeroU32::MIN,
            burst_size: NonZeroU32::MIN,
            trusted_proxies: vec![IpAddr::from([127, 0, 0, 1])],
        };
        let app = Router::new()
            .route("/", get(|| async { StatusCode::NO_CONTENT }))
            .layer(issuer_rate_limiter(&limits, None));

        for (client, expected) in [
            ("203.0.113.1", StatusCode::NO_CONTENT),
            ("203.0.113.1", StatusCode::TOO_MANY_REQUESTS),
            ("203.0.113.2", StatusCode::NO_CONTENT),
        ] {
            let response = app
                .clone()
                .oneshot(request("127.0.0.1:443", &[client]))
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
        }
    }

    #[tokio::test]
    async fn prunes_replenished_buckets_without_refilling_active_quotas() {
        let limits = IssuerRateLimitConfig {
            requests_per_minute: NonZeroU32::new(6_000).unwrap(),
            burst_size: NonZeroU32::new(1_000).unwrap(),
            ..IssuerRateLimitConfig::default()
        };
        let config = issuer_limiter_config(&limits);
        let limiter = config.limiter();
        let idle = IpAddr::from([203, 0, 113, 1]);
        let active = IpAddr::from([203, 0, 113, 2]);
        limiter.check_key(&idle).unwrap();
        limiter
            .check_key_n(&active, limits.burst_size)
            .unwrap()
            .unwrap();
        assert_eq!(limiter.len(), 2);
        let weak = Arc::downgrade(limiter);
        let app = Router::<()>::new()
            .route("/", get(|| async { StatusCode::NO_CONTENT }))
            .layer(GovernorLayer::new(config));

        let cancel = CancellationToken::new();
        let cleanup = tokio::spawn(cleanup_idle_keys(
            weak.clone(),
            cancel.clone(),
            Duration::from_millis(5),
        ));
        tokio::time::timeout(Duration::from_secs(2), async {
            while weak
                .upgrade()
                .expect("the router still owns the limiter")
                .len()
                > 1
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("cleanup did not remove the idle bucket");
        let limiter = weak.upgrade().expect("the router still owns the limiter");
        assert_eq!(limiter.len(), 1);
        assert!(
            limiter
                .check_key_n(&active, limits.burst_size)
                .unwrap()
                .is_err()
        );

        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(1), cleanup)
            .await
            .expect("cleanup did not stop after cancellation")
            .unwrap();
        drop(app);
    }

    #[tokio::test]
    async fn cleanup_stops_after_the_limiter_is_dropped() {
        let config = issuer_limiter_config(&IssuerRateLimitConfig::default());
        let weak = Arc::downgrade(config.limiter());
        let app = Router::<()>::new()
            .route("/", get(|| async { StatusCode::NO_CONTENT }))
            .layer(GovernorLayer::new(config));
        assert!(weak.upgrade().is_some());
        drop(app);

        let cleanup = tokio::spawn(cleanup_idle_keys(
            weak,
            CancellationToken::new(),
            Duration::from_millis(5),
        ));
        tokio::time::timeout(Duration::from_secs(1), cleanup)
            .await
            .expect("cleanup did not stop after the limiter was dropped")
            .unwrap();
    }
}
