use super::*;

fn result_name(result: i32) -> &'static str {
    match AssuranceResult::try_from(result) {
        Ok(AssuranceResult::Unspecified) | Err(_) => AssuranceResult::Unknown.as_str_name(),
        Ok(result) => result.as_str_name(),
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
            result: result_name(finding.result),
            capability_id: finding.capability_id.clone(),
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Health {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    unavailable_code: Option<&'static str>,
    valid_until_ms: Option<u64>,
}

impl Health {
    fn unavailable(code: &'static str) -> Self {
        Self {
            status: AssuranceResult::Unknown.as_str_name(),
            unavailable_code: Some(code),
            valid_until_ms: None,
        }
    }

    fn signed(result: i32, now: u64, until: u64) -> Self {
        Self {
            status: result_name(result),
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
        Some(actr_protocol::verifier::BINDING_UNSUPPORTED) => BINDING_UNSUPPORTED,
        Some(NOT_CONFIGURED) => NOT_CONFIGURED,
        Some(TRUST_INVALID) => TRUST_INVALID,
        Some(CHANGED) => CHANGED,
        Some(INVALID) => INVALID,
        _ => UNAVAILABLE,
    }
}

impl ActrRef {
    /// Inspect one managed dependency of the currently connected primary.
    /// This does not populate the signaling route cache or prepare a channel to the child.
    pub async fn profile_binding(
        &self,
        service: &actr_protocol::ActrId,
        target: &actr_protocol::ActrType,
    ) -> Result<Option<actr_protocol::ActrId>, VerifierError> {
        let client = self
            .shared
            .verifier
            .get()
            .ok_or(VerifierError(NOT_CONFIGURED))?;
        let identity = identity(&self.shared).await?;
        if service.realm != self.actr_id().realm || service.to_string_repr() == identity.id {
            return Err(VerifierError(CHANGED));
        }
        let response: GetProfileBindingResponse = client
            .send(
                &self.shared,
                &identity,
                BINDING_PATH,
                GetProfileBindingRequest {
                    policy_digest: client.policy()?,
                    scope: Some(ProfileServiceScope {
                        service_actr_id: service.to_string_repr(),
                        profile_sequence: client.binding.profile_sequence,
                    }),
                    target_type: target.to_program_identity(),
                },
            )
            .await?;
        response
            .actr_id
            .map(|raw| {
                canonical_actr_id(&raw)
                    .ok()
                    .filter(|id| id.realm == service.realm && id != service && raw != identity.id)
                    .ok_or(VerifierError(INVALID))
            })
            .transpose()
    }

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
                        rows.insert(
                            name.clone(),
                            ActrRow {
                                actr_id: name.clone(),
                                state_digest_hex: Some(hex::encode(&subject.actr_state_digest)),
                                findings: findings(claims),
                                health: Health::signed(claims.result, now, claims.not_after_ms),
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
                    Some(Health::signed(claims.result, now, claims.not_after_ms))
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
        self.scoped_actr_assurance_detail(expected_front, None, id, digest_hex)
            .await
    }

    pub async fn scoped_actr_assurance_detail(
        &self,
        expected_front: &str,
        service: Option<String>,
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
                    scope: service.map(|service_actr_id| ProfileServiceScope {
                        service_actr_id,
                        profile_sequence: client.binding.profile_sequence,
                    }),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_support_is_never_inferred_from_a_generic_failure() {
        assert_eq!(wire_code(Some(BINDING_UNSUPPORTED)), BINDING_UNSUPPORTED);
        assert_eq!(
            wire_code(Some("EVIDENCE_UNAVAILABLE")),
            "EVIDENCE_UNAVAILABLE"
        );
        assert_eq!(wire_code(Some("NOT_FOUND")), UNAVAILABLE);
        assert_eq!(wire_code(None), UNAVAILABLE);
    }

    #[test]
    fn review_status_uses_protocol_names_and_preserves_missing_evidence() {
        for result in [
            AssuranceResult::Controlled,
            AssuranceResult::PrecheckControlled,
            AssuranceResult::Unknown,
            AssuranceResult::Uncontrolled,
        ] {
            let signed = serde_json::to_value(Health::signed(result as i32, 1, 100)).unwrap();
            assert_eq!(signed["status"], result.as_str_name());
            assert_eq!(signed["validUntilMs"], 100);
            assert!(signed.get("unavailableCode").is_none());
        }
        let missing = serde_json::to_value(Health::unavailable("ASSURANCE_PENDING")).unwrap();
        assert_eq!(missing["status"], "UNKNOWN");
        assert_eq!(missing["unavailableCode"], "ASSURANCE_PENDING");
        assert!(missing["validUntilMs"].is_null());
        assert_eq!(result_name(0), "UNKNOWN");
        assert_eq!(result_name(-1), "UNKNOWN");
    }
}
