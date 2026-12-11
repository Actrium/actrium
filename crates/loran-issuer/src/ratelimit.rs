//! Per-IP rate limiting for Issuer and Realm management routes.

use axum::{body::Body, http::Request};
use governor::middleware::NoOpMiddleware;
use platform::config::issuer::IssuerRateLimitConfig;
use std::{net::IpAddr, time::Duration};
use tower_governor::{
    GovernorLayer,
    errors::GovernorError,
    governor::GovernorConfigBuilder,
    key_extractor::{KeyExtractor, PeerIpKeyExtractor},
};

/// Realm management retains the default transport-peer limit.
pub fn ip_rate_limiter() -> GovernorLayer<PeerIpKeyExtractor, NoOpMiddleware, Body> {
    rate_limiter(&IssuerRateLimitConfig::default(), PeerIpKeyExtractor)
}

pub(crate) fn issuer_rate_limiter(
    limits: &IssuerRateLimitConfig,
) -> GovernorLayer<ClientIpKeyExtractor, NoOpMiddleware, Body> {
    let extractor = ClientIpKeyExtractor {
        trusted_proxies: limits
            .trusted_proxies
            .iter()
            .map(IpAddr::to_canonical)
            .collect(),
    };
    rate_limiter(limits, extractor)
}

fn rate_limiter<K: KeyExtractor>(
    limits: &IssuerRateLimitConfig,
    extractor: K,
) -> GovernorLayer<K, NoOpMiddleware, Body> {
    let refill_interval = Duration::from_secs(60) / limits.requests_per_minute.get();
    let config = GovernorConfigBuilder::default()
        .period(refill_interval)
        .burst_size(limits.burst_size.get())
        .key_extractor(extractor)
        .finish()
        .expect("nonzero rate limits must produce a valid quota");
    GovernorLayer::new(config)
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
            .layer(issuer_rate_limiter(&limits));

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
}
