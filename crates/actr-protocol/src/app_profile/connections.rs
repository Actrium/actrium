//! Creation-time connection input shared by Profile signing and managed hosting.

use super::{check_ice_uri, check_public_endpoint_url};
use serde::{Deserialize, Serialize};

/// Missing fields inherit. Empty signaling inherits; empty ICE lists clear.
/// Serialization omits no-ops so pre-overrides persisted request fingerprints
/// remain byte-for-byte stable (including `Some([])` signaling).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer_url: Option<String>,
    #[serde(default, skip_serializing_if = "empty_signaling")]
    pub signaling_urls: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stun_urls: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_urls: Option<Vec<String>>,
}

fn empty_signaling(urls: &Option<Vec<String>>) -> bool {
    urls.as_ref().is_none_or(Vec::is_empty)
}

impl ConnectionOverrides {
    pub fn is_empty(&self) -> bool {
        self.issuer_url.is_none()
            && empty_signaling(&self.signaling_urls)
            && self.stun_urls.is_none()
            && self.turn_urls.is_none()
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Some(url) = &self.issuer_url {
            check_public_endpoint_url(url, "https")
                .map_err(|error| format!("Issuer URL: {error}"))?;
        }
        if let Some(urls) = &self.signaling_urls {
            for (index, url) in urls.iter().enumerate() {
                check_public_endpoint_url(url, "wss")
                    .map_err(|error| format!("Signaling URL {}: {error}", index + 1))?;
            }
        }
        if let Some(urls) = &self.stun_urls {
            for (index, url) in urls.iter().enumerate() {
                if !is_stun(url) {
                    return Err(format!("STUN URL {} needs stun: or stuns:", index + 1));
                }
                check_ice_uri(url).map_err(|error| format!("STUN URL {}: {error}", index + 1))?;
            }
        }
        if let Some(urls) = &self.turn_urls {
            for (index, url) in urls.iter().enumerate() {
                if !is_turn(url) {
                    return Err(format!("TURN URL {} needs turn: or turns:", index + 1));
                }
                check_ice_uri(url).map_err(|error| format!("TURN URL {}: {error}", index + 1))?;
            }
        }
        Ok(())
    }
}

fn is_stun(url: &str) -> bool {
    url.starts_with("stun:") || url.starts_with("stuns:")
}

fn is_turn(url: &str) -> bool {
    url.starts_with("turn:") || url.starts_with("turns:")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_public_network_input_without_credentials_or_fragments() {
        for invalid in [
            json!({"issuer_url":"http://issuer.example/issuer"}),
            json!({"issuer_url":"https://user:password@issuer.example/issuer"}),
            json!({"issuer_url":"https://issuer.example/#fragment"}),
            json!({"signaling_urls":["https://signal.example/ws"]}),
            json!({"signaling_urls":["wss://user:password@signal.example/ws"]}),
            json!({"signaling_urls":["wss://signal.example/ws#fragment"]}),
            json!({"stun_urls":["turn:ice.example:3478"]}),
            json!({"stun_urls":["stun://ice.example:3478"]}),
            json!({"turn_urls":["stun:ice.example:3478"]}),
            json!({"turn_urls":["turn:user:password@ice.example:3478"]}),
            json!({"turn_urls":["turn:ice.example:3478?password=secret"]}),
        ] {
            let overrides: ConnectionOverrides = serde_json::from_value(invalid.clone()).unwrap();
            assert!(overrides.validate().is_err(), "{invalid}");
        }
        let valid: ConnectionOverrides = serde_json::from_value(json!({
            "issuer_url":"https://issuer.example/issuer",
            "signaling_urls":["wss://signal.example/ws"],
            "stun_urls":["stun:ice.example:3478", "stuns:[2001:db8::1]:5349"],
            "turn_urls":["turns:ice.example:5349?transport=tcp"]
        }))
        .unwrap();
        valid.validate().unwrap();
    }

    #[test]
    fn only_empty_signaling_is_an_inheritance_noop() {
        for value in [
            json!({}),
            json!({"signaling_urls":[]}),
            json!({"stun_urls":null}),
        ] {
            let overrides: ConnectionOverrides = serde_json::from_value(value).unwrap();
            assert!(overrides.is_empty());
            assert_eq!(serde_json::to_value(overrides).unwrap(), json!({}));
        }
        for value in [json!({"stun_urls":[]}), json!({"turn_urls":[]})] {
            let overrides: ConnectionOverrides = serde_json::from_value(value.clone()).unwrap();
            assert!(!overrides.is_empty());
            assert_eq!(serde_json::to_value(overrides).unwrap(), value);
        }
        assert!(
            serde_json::from_value::<ConnectionOverrides>(
                json!({"relay_url":"wss://relay.example"})
            )
            .is_err()
        );
    }
}
