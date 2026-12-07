use actr_protocol::realm_profile::{
    IceEndpoint, RealmProfile, SignalingEndpoint, check_ice_uri, check_public_endpoint_url,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ProfileError, ProviderEndpoints};

// The signed Profile already contains the values. Keep their origin with the
// same revision so re-signing can still pick up defaults for inherited fields.
const OVERRIDES_MEMBER: &str = "x-loran-connection-overrides";

#[derive(Clone, Serialize)]
pub struct ConnectionDefaults {
    issuer_url: String,
    signaling_urls: Vec<String>,
    stun_urls: Vec<String>,
    turn: Vec<IceEndpoint>,
}

/// Omitted fields inherit the Provider's current settings. Empty URL lists
/// explicitly clear that kind of endpoint in this Realm Profile.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionOverrides {
    pub issuer_url: Option<String>,
    pub signaling_urls: Option<Vec<String>>,
    pub stun_urls: Option<Vec<String>>,
    pub turn: Option<Vec<IceEndpoint>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum ConnectionField {
    Issuer,
    Signaling,
    Stun,
    Turn,
}

pub fn provider_signaling_endpoint(
    provider_id: &str,
    url: String,
    priority: u32,
) -> SignalingEndpoint {
    SignalingEndpoint {
        url,
        priority,
        control_plane_id: format!("{provider_id}/v1"),
        ticket_audience: "actr.signaling".to_owned(),
    }
}

impl ProviderEndpoints {
    pub(super) fn connection_defaults(&self) -> ConnectionDefaults {
        ConnectionDefaults {
            issuer_url: self.issuer_url.clone(),
            signaling_urls: signaling_urls(&self.signaling),
            stun_urls: stun_urls(&self.ice),
            turn: turn_groups(&self.ice),
        }
    }
}

impl ConnectionOverrides {
    pub fn is_empty(&self) -> bool {
        self.issuer_url.is_none()
            && self.signaling_urls.is_none()
            && self.stun_urls.is_none()
            && self.turn.is_none()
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
        if let Some(groups) = &self.turn {
            for (index, group) in groups.iter().enumerate() {
                if group.urls.is_empty() {
                    return Err(format!("TURN group {} needs a URL", index + 1));
                }
                for url in &group.urls {
                    if !is_turn(url) {
                        return Err(format!("TURN group {} needs turn: or turns:", index + 1));
                    }
                    check_ice_uri(url)
                        .map_err(|error| format!("TURN group {}: {error}", index + 1))?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn from_profile(profile: &RealmProfile) -> Result<Self, ProfileError> {
        let signed_document: Value = serde_json::from_slice(profile.document())
            .map_err(|error| ProfileError::Invalid(format!("stored Realm Profile: {error}")))?;
        let Some(fields) = signed_document.get(OVERRIDES_MEMBER) else {
            return Ok(Self::default());
        };
        let fields = Vec::<ConnectionField>::deserialize(fields).map_err(|error| {
            ProfileError::Invalid(format!("stored connection overrides: {error}"))
        })?;
        Ok(Self {
            issuer_url: fields
                .contains(&ConnectionField::Issuer)
                .then(|| profile.issuer.url.clone()),
            signaling_urls: fields
                .contains(&ConnectionField::Signaling)
                .then(|| signaling_urls(&profile.provider.signaling)),
            stun_urls: fields
                .contains(&ConnectionField::Stun)
                .then(|| stun_urls(&profile.provider.ice)),
            turn: fields
                .contains(&ConnectionField::Turn)
                .then(|| turn_groups(&profile.provider.ice)),
        })
    }

    pub(super) fn apply(self, document: &mut Value, defaults: &ProviderEndpoints) {
        let mut fields = Vec::new();
        if let Some(url) = self.issuer_url {
            document["issuer"]["url"] = json!(url);
            fields.push(ConnectionField::Issuer);
        }
        if let Some(urls) = self.signaling_urls {
            let signaling: Vec<_> = urls
                .into_iter()
                .enumerate()
                .map(|(index, url)| {
                    provider_signaling_endpoint(&defaults.provider_id, url, index as u32)
                })
                .collect();
            document["provider"]["signaling"] = json!(signaling);
            fields.push(ConnectionField::Signaling);
        }
        if self.stun_urls.is_some() || self.turn.is_some() {
            if self.stun_urls.is_some() {
                fields.push(ConnectionField::Stun);
            }
            if self.turn.is_some() {
                fields.push(ConnectionField::Turn);
            }
            let stun = self.stun_urls.unwrap_or_else(|| stun_urls(&defaults.ice));
            let mut ice = self.turn.unwrap_or_else(|| turn_groups(&defaults.ice));
            if !stun.is_empty() {
                ice.insert(
                    0,
                    IceEndpoint {
                        urls: stun,
                        credential_audience: None,
                    },
                );
            }
            document["provider"]["ice"] = json!(ice);
        }
        if !fields.is_empty() {
            document[OVERRIDES_MEMBER] = json!(fields);
        }
    }
}

fn signaling_urls(endpoints: &[SignalingEndpoint]) -> Vec<String> {
    endpoints
        .iter()
        .map(|endpoint| endpoint.url.clone())
        .collect()
}

fn is_stun(url: &str) -> bool {
    url.starts_with("stun:") || url.starts_with("stuns:")
}

fn is_turn(url: &str) -> bool {
    url.starts_with("turn:") || url.starts_with("turns:")
}

fn stun_urls(ice: &[IceEndpoint]) -> Vec<String> {
    ice.iter()
        .flat_map(|endpoint| &endpoint.urls)
        .filter(|url| is_stun(url))
        .cloned()
        .collect()
}

fn turn_groups(ice: &[IceEndpoint]) -> Vec<IceEndpoint> {
    ice.iter()
        .filter_map(|endpoint| {
            let urls: Vec<_> = endpoint
                .urls
                .iter()
                .filter(|url| is_turn(url))
                .cloned()
                .collect();
            (!urls.is_empty()).then(|| IceEndpoint {
                urls,
                credential_audience: endpoint.credential_audience.clone(),
            })
        })
        .collect()
}
