use super::*;

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ViewStatus {
    VerifiedGreen,
    PrecheckGreen,
    PrecheckYellow,
    PrecheckRed,
    Unverified,
}

fn status(result: i32, native: bool) -> ViewStatus {
    match AssuranceResult::try_from(result) {
        Ok(AssuranceResult::Controlled) => ViewStatus::VerifiedGreen,
        Ok(AssuranceResult::PrecheckControlled) => ViewStatus::PrecheckGreen,
        Ok(AssuranceResult::Uncontrolled) => ViewStatus::PrecheckRed,
        Ok(AssuranceResult::Unknown) if native => ViewStatus::PrecheckYellow,
        _ => ViewStatus::Unverified,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FindingView {
    code: String,
    result: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    capability_id: Option<String>,
}

fn findings(claims: &AssuranceClaims) -> Vec<FindingView> {
    claims
        .findings
        .iter()
        .map(|finding| FindingView {
            code: finding.code.clone(),
            result: AssuranceResult::try_from(finding.result)
                .unwrap_or(AssuranceResult::Unknown)
                .as_str_name(),
            capability_id: finding.capability_id.clone(),
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Health {
    status: ViewStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    unavailable_code: Option<&'static str>,
    valid_until_ms: Option<u64>,
}

impl Health {
    fn unavailable(code: &'static str) -> Self {
        Self {
            status: ViewStatus::Unverified,
            unavailable_code: Some(code),
            valid_until_ms: None,
        }
    }

    fn signed(status: ViewStatus, now: u64, until: u64) -> Self {
        Self {
            status,
            unavailable_code: None,
            valid_until_ms: Some(until.min(now.saturating_add(PRESENTATION_TTL_MS))),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ActrRow {
    actr_id: String,
    state_digest_hex: Option<String>,
    findings: Vec<FindingView>,
    #[serde(flatten)]
    health: Health,
}

impl ActrRow {
    fn unavailable(id: String, code: &'static str) -> Self {
        Self {
            actr_id: id,
            state_digest_hex: None,
            findings: Vec::new(),
            health: Health::unavailable(code),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssuranceReview {
    application: Health,
    rows: Vec<ActrRow>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Requested {
    id: String,
    optional: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActrAssuranceDetail {
    actr_id: String,
    state_digest_hex: String,
    verifier_url: String,
    expires_at_ms: u64,
    findings: Vec<FindingView>,
    workload_profile: String,
    workload_version: Option<String>,
    requested_capabilities: Vec<Requested>,
    components: Vec<String>,
}

pub(super) fn wire_code(code: Option<&str>) -> &'static str {
    match code {
        Some("EVIDENCE_UNAVAILABLE") => "EVIDENCE_UNAVAILABLE",
        Some("EVIDENCE_INVALID") => "EVIDENCE_INVALID",
        Some("ASSURANCE_PENDING") => "ASSURANCE_PENDING",
        Some("ASSURANCE_EXPIRED") => "ASSURANCE_EXPIRED",
        Some("PERMISSION_DENIED") => "PERMISSION_DENIED",
        Some("UNAUTHENTICATED") => "UNAUTHENTICATED",
        Some("POLICY_UNSUPPORTED") => "POLICY_UNSUPPORTED",
        Some("MEMBERS_UNCONFIRMED") => "MEMBERS_UNCONFIRMED",
        Some("MEMBER_ASSURANCE_UNAVAILABLE") => "MEMBER_ASSURANCE_UNAVAILABLE",
        Some(NOT_CONFIGURED) => NOT_CONFIGURED,
        Some(TRUST_INVALID) => TRUST_INVALID,
        Some(CHANGED) => CHANGED,
        Some(INVALID) => INVALID,
        _ => UNAVAILABLE,
    }
}

impl ActrRef {
    /// Query the current Front, connected Service and discovered candidates using
    /// the running Front's credential. The response exposes only verified claims.
    pub async fn application_assurance(
        &self,
        expected_front: &str,
        service: Option<String>,
        dependencies: Vec<String>,
    ) -> Result<AssuranceReview, VerifierError> {
        let client = self
            .shared
            .verifier
            .get()
            .ok_or(VerifierError(NOT_CONFIGURED))?;
        let identity = identity(&self.shared).await?;
        if identity.id != expected_front {
            return Err(VerifierError(CHANGED));
        }
        let mut candidates: BTreeSet<_> = dependencies.into_iter().collect();
        candidates.remove(&identity.id);
        if let Some(id) = &service {
            candidates.remove(id);
        }
        let mut candidates = candidates.into_iter();
        let dependencies: Vec<_> = candidates.by_ref().take(MAX_TARGETS).collect();
        let ids: BTreeSet<_> = std::iter::once(identity.id.clone())
            .chain(service.clone())
            .chain(dependencies.iter().cloned())
            .collect();
        let mut response: GetApplicationAssuranceResponse = client
            .send(
                &self.shared,
                &identity,
                APPLICATION_PATH,
                GetApplicationAssuranceRequest {
                    policy_digest: client.policy()?,
                    service_actr_id: service.clone(),
                    dependency_actr_ids: dependencies,
                    profile_sequence: client.binding.profile_sequence,
                },
            )
            .await?;
        let now = now_ms();
        let mut seen = BTreeSet::new();
        let mut nodes = BTreeMap::new();
        let mut rows = BTreeMap::new();
        for row in response.actrs.drain(..) {
            let name = row.actr_id;
            if !ids.contains(&name) || !seen.insert(name.clone()) {
                return Err(VerifierError(INVALID));
            }
            match row.outcome {
                Some(actr_assurance_item::Outcome::Assurance(assurance)) => {
                    let verified =
                        verify_actr_assurance(&client.binding.config, &assurance, &name, now)
                            .ok()
                            .and_then(|claims| {
                                claims.subject.as_ref().map(|subject| (claims, subject))
                            });
                    let current = verified.filter(|(claims, subject)| {
                        client.check_current(subject, claims.issued_at_ms).is_ok()
                    });
                    if let Some((claims, subject)) = current {
                        let native = claims
                            .findings
                            .iter()
                            .any(|finding| finding.code == "NATIVE_RUNTIME");
                        rows.insert(
                            name.clone(),
                            ActrRow {
                                actr_id: name.clone(),
                                state_digest_hex: Some(hex::encode(&subject.actr_state_digest)),
                                findings: findings(claims),
                                health: Health::signed(
                                    status(claims.result, native),
                                    now,
                                    claims.not_after_ms,
                                ),
                            },
                        );
                        nodes.insert(name, assurance);
                    } else {
                        rows.insert(name.clone(), ActrRow::unavailable(name, INVALID));
                    }
                }
                Some(actr_assurance_item::Outcome::UnavailableCode(code)) => {
                    rows.insert(
                        name.clone(),
                        ActrRow::unavailable(name, wire_code(Some(&code))),
                    );
                }
                None => {
                    rows.insert(name.clone(), ActrRow::unavailable(name, INVALID));
                }
            }
        }
        use get_application_assurance_response::ApplicationOutcome;
        let application = match response.application_outcome {
            Some(ApplicationOutcome::Application(assurance)) => {
                let verified = service.as_ref().and_then(|service| {
                    let front_node = nodes.get(&identity.id)?;
                    let service_node = nodes.get(service)?;
                    let claims = verify_application_assurance(
                        &client.binding,
                        &assurance,
                        &identity.id,
                        service,
                        front_node,
                        service_node,
                        now,
                    )
                    .ok()?;
                    let display = if claims.result == AssuranceResult::Unknown as i32
                        && [&identity.id, service].iter().all(|id| {
                            rows.get(*id).is_some_and(|row| {
                                matches!(
                                    row.health.status,
                                    ViewStatus::VerifiedGreen
                                        | ViewStatus::PrecheckGreen
                                        | ViewStatus::PrecheckYellow
                                )
                            })
                        }) {
                        ViewStatus::PrecheckYellow
                    } else {
                        status(claims.result, false)
                    };
                    Some(Health::signed(display, now, claims.not_after_ms))
                });
                verified.unwrap_or_else(|| Health::unavailable(INVALID))
            }
            Some(ApplicationOutcome::ApplicationUnavailableCode(code)) => {
                Health::unavailable(wire_code(Some(&code)))
            }
            None => Health::unavailable(INVALID),
        };
        let rows = ids
            .into_iter()
            .map(|id| {
                rows.remove(&id)
                    .unwrap_or_else(|| ActrRow::unavailable(id, INVALID))
            })
            .chain(candidates.map(|id| ActrRow::unavailable(id, "ASSURANCE_QUERY_LIMIT")))
            .collect();
        Ok(AssuranceReview { application, rows })
    }

    /// Verify a current node's raw evidence against the previously verified digest.
    pub async fn actr_assurance_detail(
        &self,
        expected_front: &str,
        id: &str,
        digest_hex: &str,
    ) -> Result<ActrAssuranceDetail, VerifierError> {
        let client = self
            .shared
            .verifier
            .get()
            .ok_or(VerifierError(NOT_CONFIGURED))?;
        let identity = identity(&self.shared).await?;
        if identity.id != expected_front {
            return Err(VerifierError(CHANGED));
        }
        let digest = decode_digest(digest_hex).ok_or(VerifierError(INVALID))?;
        let response: GetActrAssuranceResponse = client
            .send(
                &self.shared,
                &identity,
                ASSURANCE_PATH,
                GetActrAssuranceRequest {
                    actr_id: id.into(),
                    policy_digest: client.policy()?,
                    expected_state_digest: Some(digest.to_vec().into()),
                    include_state_data: true,
                },
            )
            .await?;
        let assurance = response.assurance.ok_or(VerifierError(INVALID))?;
        let claims = verify_actr_assurance(&client.binding.config, &assurance, id, now_ms())
            .map_err(|_| VerifierError(INVALID))?;
        let subject = claims.subject.as_ref().ok_or(VerifierError(INVALID))?;
        let workload = response.workload.ok_or(VerifierError(INVALID))?;
        let capabilities = response.capabilities.ok_or(VerifierError(INVALID))?;
        let host = response.host.ok_or(VerifierError(INVALID))?;
        if subject.actr_state_digest.as_ref() != digest
            || state_digest(
                response.layout_version.unwrap_or_default(),
                subject,
                &workload,
                &capabilities,
                &host,
            )
            .map_err(|_| VerifierError(INVALID))?
                != digest
        {
            return Err(VerifierError(INVALID));
        }
        client.check_current(subject, claims.issued_at_ms)?;
        Ok(ActrAssuranceDetail {
            actr_id: id.into(),
            state_digest_hex: digest_hex.into(),
            verifier_url: client.binding.config.url.clone(),
            expires_at_ms: claims.not_after_ms,
            findings: findings(claims),
            workload_profile: workload.profile,
            workload_version: workload.version,
            requested_capabilities: capabilities
                .requested_capabilities
                .into_iter()
                .map(|cap| Requested {
                    id: cap.capability_id,
                    optional: cap.optional_request,
                })
                .collect(),
            components: capabilities.components,
        })
    }
}
