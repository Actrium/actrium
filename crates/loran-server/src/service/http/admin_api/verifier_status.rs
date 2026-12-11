//! Read-only status for the HTTPS Verifier and its configured Realm policies.

use super::AdminApiState;
use actr_protocol::{
    app_profile::AppStatus,
    verifier::{APPLICATION_PATH, ASSURANCE_PATH, CONTENT_TYPE, LoadedPolicy, STATE_PATH},
};
use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use issuer::{AIdIssuer, app_profile::AppProfiles};
use platform::realm::{AppProfileRecord, RealmDomain, RealmError};
use serde::Serialize;
use std::{sync::Arc, time::Duration};

#[derive(Clone)]
pub(in crate::service::http) struct VerifierAdmin {
    configured: bool,
    profiles: Option<Arc<AppProfiles>>,
    issuer: Option<Arc<AIdIssuer>>,
}

impl VerifierAdmin {
    pub(in crate::service::http) fn new(
        configured: bool,
        profiles: Option<Arc<AppProfiles>>,
        issuer: Option<Arc<AIdIssuer>>,
    ) -> Self {
        Self {
            configured,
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

        for (realm, policy) in &policies.realms {
            let (profile_status, profile_sequence) =
                profile_status(profiles, realm, &policies.url, policy.as_deref()).await?;
            status.enabled_realm_count += usize::from(policy.is_some());
            status.realms.push(RealmStatus {
                realm,
                policy_loaded: policy.is_some(),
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
    enabled_realm_count: usize,
    realms: Vec<RealmStatus<'a>>,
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
struct RealmStatus<'a> {
    realm: &'a str,
    policy_loaded: bool,
    profile_status: ProfileStatus,
    profile_sequence: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ProfileStatus {
    MissingProfile,
    Unverified,
    Inactive,
    MissingVerifier,
    OutOfDate,
    Published,
}

async fn profile_status(
    profiles: &AppProfiles,
    realm: &str,
    endpoint: &str,
    policy: Option<&LoadedPolicy>,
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
                || policy.is_some_and(|policy| verifier.policy_bytes() != Ok(policy.digest)) =>
        {
            ProfileStatus::OutOfDate
        }
        Some(_) => ProfileStatus::Published,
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
