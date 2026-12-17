//! Read-only status for the HTTPS Verifier and its configured Realm policies.

use super::AdminApiState;
use actr_protocol::{
    app_profile::AppStatus,
    verifier::{APPLICATION_PATH, ASSURANCE_PATH, CONTENT_TYPE, STATE_PATH},
};
use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use issuer::{AIdIssuer, app_profile::AppProfiles};
use platform::{
    config::verifier::{RealmPolicyLookup, VerifierConfig},
    realm::{AppProfileRecord, RealmDomain, RealmError, VerifierPolicyBinding},
    storage::db::get_database,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

#[derive(Clone)]
pub(in crate::service::http) struct VerifierAdmin {
    configured: bool,
    default_version: Option<String>,
    profiles: Option<Arc<AppProfiles>>,
    issuer: Option<Arc<AIdIssuer>>,
}

impl VerifierAdmin {
    pub(in crate::service::http) fn new(
        config: Option<&VerifierConfig>,
        profiles: Option<Arc<AppProfiles>>,
        issuer: Option<Arc<AIdIssuer>>,
    ) -> Self {
        Self {
            configured: config.is_some(),
            default_version: config.and_then(|config| config.default_policy.clone()),
            profiles,
            issuer,
        }
    }

    async fn read(&self) -> Result<ServiceStatus<'_>, RealmError> {
        let mut status = ServiceStatus {
            configured: self.configured,
            ready: false,
            url: None,
            content_type: CONTENT_TYPE,
            endpoints: Vec::new(),
            default_policy: self
                .default_version
                .as_deref()
                .map(|version| DefaultPolicyStatus {
                    version,
                    digest: None,
                }),
            enabled_realm_count: 0,
            realms: Vec::new(),
        };
        let Some((profiles, policies)) = self
            .profiles
            .as_ref()
            .and_then(|profiles| profiles.verifier().map(|policies| (profiles, policies)))
        else {
            return Ok(status);
        };

        // The HTTP worker serves this admin route after the authority router,
        // including the Verifier database and nonce storage, has initialized.
        status.url = Some(&policies.url);
        if let Some((_, Some(policy))) = policies.default_policy()
            && let Some(default) = &mut status.default_policy
        {
            default.digest = Some(hex::encode(policy.digest));
        }
        status.endpoints = [
            (Operation::SubmitActrState, STATE_PATH),
            (Operation::QueryActrAssurance, ASSURANCE_PATH),
            (Operation::QueryApplicationAssurance, APPLICATION_PATH),
        ]
        .into_iter()
        .map(|(operation, path)| Endpoint {
            operation,
            method: "POST",
            url: format!("{}{path}", policies.url),
        })
        .collect();

        if let Some(issuer) = &self.issuer
            && profiles.signing_keys().is_some()
        {
            status.ready = tokio::time::timeout(Duration::from_secs(2), async {
                tokio::try_join!(issuer.check_database_health(), issuer.check_signer_health())
            })
            .await
            .is_ok_and(|checks| checks.is_ok());
        }

        let db = get_database().get_pool();
        let bindings = VerifierPolicyBinding::list(db).await?;
        let active = sqlx::query_scalar::<_, String>(
            "SELECT name FROM realm WHERE enabled AND status = 'active'",
        )
        .fetch_all(db)
        .await?
        .into_iter()
        .collect::<BTreeSet<_>>();
        let realms = policies
            .realms
            .keys()
            .chain(bindings.keys())
            .collect::<BTreeSet<_>>();
        // Bound the whole lookup, including retries, independently of Realm count.
        // An unavailable or older Signer cannot attest to any current key.
        let names: Vec<_> = realms.iter().map(|realm| realm.as_str()).collect();
        let current_keys = tokio::time::timeout(
            Duration::from_secs(2),
            profiles.current_verifier_keys(&names),
        )
        .await
        .ok()
        .and_then(Result::ok);
        for realm in realms {
            let binding = bindings.get(realm);
            let loaded = match policies.for_realm(realm, binding) {
                RealmPolicyLookup::Loaded(policy) => Some(policy),
                _ => None,
            };
            let expected_digest = binding
                .map(|binding| binding.policy_digest.as_slice())
                .or_else(|| loaded.map(|policy| policy.digest.as_slice()));
            let (profile_status, profile_sequence) = profile_status(
                profiles,
                realm,
                &policies.url,
                expected_digest,
                current_keys.as_ref(),
            )
            .await?;
            let enabled = loaded.is_some()
                && active.contains(realm)
                && profile_status == ProfileStatus::Published;
            status.enabled_realm_count += usize::from(enabled);
            status.realms.push(RealmStatus {
                realm: realm.clone(),
                enabled,
                policy_loaded: loaded.is_some(),
                policy_version: binding.map(|binding| binding.policy_version.clone()),
                policy_digest: expected_digest.map(hex::encode),
                profile_status,
                profile_sequence,
            });
        }
        Ok(status)
    }
}

#[derive(Serialize)]
struct ServiceStatus<'a> {
    configured: bool,
    ready: bool,
    url: Option<&'a str>,
    content_type: &'static str,
    endpoints: Vec<Endpoint>,
    default_policy: Option<DefaultPolicyStatus<'a>>,
    enabled_realm_count: usize,
    realms: Vec<RealmStatus>,
}

#[derive(Serialize)]
struct DefaultPolicyStatus<'a> {
    version: &'a str,
    digest: Option<String>,
}

#[derive(Serialize)]
struct Endpoint {
    operation: Operation,
    method: &'static str,
    url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    SubmitActrState,
    QueryActrAssurance,
    QueryApplicationAssurance,
}

#[derive(Serialize)]
struct RealmStatus {
    realm: String,
    enabled: bool,
    policy_loaded: bool,
    policy_version: Option<String>,
    policy_digest: Option<String>,
    profile_status: ProfileStatus,
    profile_sequence: Option<u64>,
}

#[derive(PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ProfileStatus {
    MissingProfile,
    Unverified,
    Inactive,
    MissingVerifier,
    OutOfDate,
    KeyMissing,
    KeyUnverified,
    Published,
}

async fn profile_status(
    profiles: &AppProfiles,
    realm: &str,
    endpoint: &str,
    expected_digest: Option<&[u8]>,
    current_keys: Option<&BTreeMap<String, [u8; 32]>>,
) -> Result<(ProfileStatus, Option<u64>), RealmError> {
    let Some(record) = AppProfileRecord::get(realm).await? else {
        return Ok((ProfileStatus::MissingProfile, None));
    };
    let keys = if profiles.holds_key_for(realm) {
        profiles.signing_keys().cloned()
    } else if let Some((_, domain)) = realm.rsplit_once('@') {
        RealmDomain::get(domain).await?.map(|domain| domain.keys)
    } else {
        None
    };
    let Some(profile) = keys.as_ref().and_then(|keys| record.verify(keys).ok()) else {
        return Ok((ProfileStatus::Unverified, None));
    };
    let status = match profile.verifier {
        _ if profile.app.status != AppStatus::Active => ProfileStatus::Inactive,
        None => ProfileStatus::MissingVerifier,
        Some(verifier)
            if verifier.url != endpoint
                || profile.provider.id != profiles.provider_id()
                || expected_digest.is_some_and(|expected| {
                    !verifier
                        .policy_bytes()
                        .is_ok_and(|digest| digest == expected)
                }) =>
        {
            ProfileStatus::OutOfDate
        }
        Some(verifier) => match current_keys {
            None => ProfileStatus::KeyUnverified,
            Some(keys) => match keys.get(realm) {
                None => ProfileStatus::KeyMissing,
                Some(key)
                    if verifier
                        .key()
                        .is_ok_and(|published| published.as_bytes() == key) =>
                {
                    ProfileStatus::Published
                }
                Some(_) => ProfileStatus::OutOfDate,
            },
        },
    };
    Ok((status, Some(profile.sequence)))
}

pub(super) async fn status(State(state): State<Arc<AdminApiState>>) -> Response {
    let response = match state.verifier.read().await {
        Ok(status) => Json(status).into_response(),
        Err(error) => {
            platform::recording::warn!("Could not read Verifier status: {error}");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({"error": "Verifier status is unavailable"})),
            )
                .into_response()
        }
    };
    ([(header::CACHE_CONTROL, "no-store")], response).into_response()
}
