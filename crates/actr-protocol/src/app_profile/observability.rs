//! Creation-time and signed App Profile OpenTelemetry settings.

use crate::uri::is_forbidden_address;
use fluent_uri::Uri;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv6Addr};

const MAX_OTLP_ENDPOINT_BYTES: usize = 512;

/// Validate an OTLP Collector endpoint before signing it into an App Profile
/// or writing it to a managed runtime configuration.
///
/// Signed App Profiles are public documents consumed by both managed ASP hosts
/// and end-user Actrium clients, so endpoints must use encrypted transport
/// (`https`, `otlp+https`, or `otlp+grpcs`), carry no embedded credentials,
/// query, or fragment, and target a public host rather than loopback, private,
/// or link-local addresses.
pub fn check_otlp_endpoint_url(value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > MAX_OTLP_ENDPOINT_BYTES {
        return Err(format!("must be 1..={MAX_OTLP_ENDPOINT_BYTES} characters"));
    }
    if value.trim() != value
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err("must not contain whitespace or control characters".into());
    }
    let uri = Uri::parse(value).map_err(|error| format!("invalid URI: {error}"))?;
    let scheme = uri.scheme().as_str();
    if !matches!(scheme, "https" | "otlp+https" | "otlp+grpcs") {
        return Err("must use https://, otlp+https://, or otlp+grpcs://".into());
    }
    let authority = uri
        .authority()
        .filter(|auth| !auth.host().is_empty())
        .ok_or_else(|| "must include a nonempty host".to_string())?;
    if authority.has_userinfo() || uri.has_query() || uri.has_fragment() {
        return Err("must not include user information, query parameters, or a fragment".into());
    }
    if let Some(port) = authority.port() {
        let parsed: u16 = port
            .as_str()
            .parse()
            .map_err(|_| "port must be a valid TCP port (1..=65535)".to_string())?;
        if parsed == 0 {
            return Err("port must be non-zero".into());
        }
    }
    let raw_host = authority.host();
    if let Some(bracketed) = raw_host.strip_prefix('[') {
        let ipv6_str = bracketed
            .strip_suffix(']')
            .ok_or_else(|| "invalid bracketed IPv6 literal".to_string())?;
        let ipv6: Ipv6Addr = ipv6_str
            .parse()
            .map_err(|_| "invalid IPv6 literal".to_string())?;
        if is_forbidden_address(IpAddr::V6(ipv6)) {
            return Err("must target a public IP address".into());
        }
        return Ok(());
    }
    if let Ok(ip) = raw_host.parse::<IpAddr>() {
        if is_forbidden_address(ip) {
            return Err("must target a public IP address".into());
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
        return Err("must target a public DNS host".into());
    }
    Ok(())
}

/// Effective OpenTelemetry settings signed into an `actr.app/v1` App Profile.
///
/// Presence of `observability` in an active App Profile enables OpenTelemetry
/// export for both the managed Service runtime and connecting Actrium Fronts.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AppObservability {
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub logs_enabled: bool,
}

impl AppObservability {
    pub fn validate(&self) -> Result<(), String> {
        check_otlp_endpoint_url(&self.endpoint)
            .map_err(|error| format!("observability.endpoint: {error}"))
    }
}

/// Operator-configured default OpenTelemetry settings advertised by an AFP.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObservabilityDefaults {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub logs_enabled: bool,
}

impl ObservabilityDefaults {
    pub fn is_empty(&self) -> bool {
        !self.enabled && self.endpoint.is_none() && !self.logs_enabled
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Some(endpoint) = &self.endpoint {
            check_otlp_endpoint_url(endpoint)
                .map_err(|error| format!("observability.endpoint: {error}"))?;
        }
        if self.enabled && self.endpoint.is_none() {
            return Err("enabled observability requires an OTLP endpoint".into());
        }
        Ok(())
    }
}

/// Creation-time OpenTelemetry overrides submitted when creating an App.
///
/// Omitted fields inherit from the AFP's [`ObservabilityDefaults`]. An empty
/// override object omits serialization so pre-existing request fingerprints
/// remain byte-for-byte stable.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObservabilityOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logs_enabled: Option<bool>,
}

impl ObservabilityOverrides {
    pub fn is_empty(&self) -> bool {
        self.enabled.is_none() && self.endpoint.is_none() && self.logs_enabled.is_none()
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.enabled == Some(false)
            && (self.endpoint.is_some() || self.logs_enabled == Some(true))
        {
            return Err("Observability endpoint and logs_enabled require enabled: true".into());
        }
        if let Some(endpoint) = &self.endpoint {
            check_otlp_endpoint_url(endpoint)
                .map_err(|error| format!("Observability endpoint: {error}"))?;
        }
        Ok(())
    }

    pub fn resolve(
        &self,
        defaults: &ObservabilityDefaults,
    ) -> Result<Option<AppObservability>, String> {
        self.validate()?;
        defaults.validate()?;
        let enabled = self.enabled.unwrap_or(defaults.enabled);
        if !enabled {
            if self.enabled.is_none()
                && (self.endpoint.is_some() || self.logs_enabled == Some(true))
            {
                return Err("Observability endpoint and logs_enabled require enabled: true".into());
            }
            return Ok(None);
        }
        let endpoint = self
            .endpoint
            .as_ref()
            .or(defaults.endpoint.as_ref())
            .ok_or_else(|| "Observability requires an OTLP endpoint when enabled".to_string())?
            .clone();
        let logs_enabled = self.logs_enabled.unwrap_or(defaults.logs_enabled);
        let resolved = AppObservability {
            endpoint,
            logs_enabled,
        };
        resolved.validate()?;
        Ok(Some(resolved))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_secure_public_otlp_endpoints() {
        for valid in [
            "https://otel.example.com",
            "https://otel.example.com:4317",
            "https://otel.example.com:4318/v1/traces",
            "otlp+https://otel.example.com",
            "otlp+https://otel.example.com:4318/collector",
            "otlp+grpcs://otel.example.com:4317",
            "https://203.0.113.10:4317",
        ] {
            check_otlp_endpoint_url(valid).unwrap_or_else(|err| panic!("{valid}: {err}"));
        }

        for invalid in [
            "",
            "http://otel.example.com:4317",
            "otlp+http://otel.example.com:4318",
            "otlp+grpc://otel.example.com:4317",
            "file:///tmp/otel.json",
            "https://user:secret@otel.example.com:4317",
            "https://otel.example.com:4318?token=secret",
            "https://otel.example.com:4318#frag",
            "https://localhost:4317",
            "https://collector.localhost:4317",
            "https://collector.local:4317",
            "https://abc.actr.alt:4317",
            "https://127.0.0.1:4317",
            "https://10.0.0.5:4317",
            "https://192.168.1.20:4317",
            "https://169.254.169.254/latest/meta-data",
            "https://[::1]:4317",
            "https://otel.example.com:0",
            " https://otel.example.com",
        ] {
            assert!(
                check_otlp_endpoint_url(invalid).is_err(),
                "expected {invalid:?} to fail validation"
            );
        }
    }

    #[test]
    fn overrides_resolve_against_defaults_and_reject_contradictions() {
        let empty_defaults = ObservabilityDefaults::default();
        assert_eq!(
            ObservabilityOverrides::default()
                .resolve(&empty_defaults)
                .unwrap(),
            None
        );

        let missing_endpoint = ObservabilityOverrides {
            enabled: Some(true),
            endpoint: None,
            logs_enabled: None,
        };
        assert!(missing_endpoint.resolve(&empty_defaults).is_err());

        let implicit_enable = ObservabilityOverrides {
            enabled: None,
            endpoint: Some("otlp+https://otel.example.com".into()),
            logs_enabled: None,
        };
        assert!(implicit_enable.resolve(&empty_defaults).is_err());

        let contradictory: ObservabilityOverrides = serde_json::from_value(json!({
            "enabled": false,
            "logs_enabled": true
        }))
        .unwrap();
        assert!(contradictory.validate().is_err());

        let prefilled_defaults = ObservabilityDefaults {
            enabled: false,
            endpoint: Some("otlp+https://default-otel.example.com".into()),
            logs_enabled: false,
        };
        assert_eq!(
            ObservabilityOverrides::default()
                .resolve(&prefilled_defaults)
                .unwrap(),
            None
        );
        assert_eq!(
            missing_endpoint.resolve(&prefilled_defaults).unwrap(),
            Some(AppObservability {
                endpoint: "otlp+https://default-otel.example.com".into(),
                logs_enabled: false,
            })
        );

        let enabled_defaults = ObservabilityDefaults {
            enabled: true,
            endpoint: Some("otlp+https://default-otel.example.com".into()),
            logs_enabled: true,
        };
        let explicit_disable = ObservabilityOverrides {
            enabled: Some(false),
            endpoint: None,
            logs_enabled: None,
        };
        assert_eq!(explicit_disable.resolve(&enabled_defaults).unwrap(), None);

        assert!(
            serde_json::from_value::<ObservabilityOverrides>(json!({
                "unknown": true
            }))
            .is_err()
        );
    }
}
