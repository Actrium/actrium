//! One authenticated authorization exchange. The owning session supplies the
//! verified deployment and keeps the transport open until revocation or EOF.

use actr_protocol::{
    ActrId,
    app_profile::jcs,
    signed_json,
    verifier::{
        compute::{
            Binding, TICKET_DOMAIN,
            authorization::{LiveGrant, Trust},
            channel::{SessionScope, VerifiedSession},
            context::Context as Transcript,
            execution::{Challenge, Deployment, Grant, Launch, Registration},
            proofs::{Possession, ResultClaims, verify_challenge},
        },
        now_ms,
    },
};
use anyhow::{Context, Result, anyhow, ensure};
use ed25519_dalek::{Signature, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::timeout,
};

const FRAME_LIMIT: u64 = 128 * 1024;
const FRAME_TIMEOUT: Duration = Duration::from_secs(3);

/// Renewals use the same DH key and parent admission. Never evict a challenge
/// during the lifetime of that key, even when a grant response is lost.
#[derive(Default)]
pub(super) struct ReplayWindow {
    ids: BTreeSet<[u8; 16]>,
    nonces: BTreeSet<[u8; 32]>,
    parent: Option<[u8; 64]>,
    previous: Option<ResultClaims>,
}

impl ReplayWindow {
    fn reserve(&mut self, parent: &Challenge, challenge: &Challenge) -> Result<()> {
        ensure!(
            self.ids.len() < 65_536
                && challenge.id != parent.id
                && challenge.nonce != parent.nonce
                && !self.ids.contains(&challenge.id)
                && !self.nonces.contains(&challenge.nonce),
            "reused session challenge or exhausted history"
        );
        self.ids.insert(challenge.id);
        self.nonces.insert(challenge.nonce);
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    deployment: Deployment,
    deployment_signature: String,
    launch: Launch,
    registration: Registration,
    parent: Grant,
}

fn decode<T: DeserializeOwned + Serialize>(raw: &Value) -> Result<T> {
    // Round-trip optional fields, including explicit nulls. Never return a
    // parser diagnostic that might contain untrusted data from the socket.
    let decoded =
        serde_json::from_value(raw.clone()).map_err(|_| anyhow!("invalid session frame"))?;
    ensure!(
        serde_json::to_value(&decoded)? == *raw,
        "unexpected session fields"
    );
    Ok(decoded)
}

async fn frame(socket: &mut BufReader<UnixStream>, op: &str) -> Result<Value> {
    let mut line = Vec::new();
    (&mut *socket)
        .take(FRAME_LIMIT)
        .read_until(b'\n', &mut line)
        .await?;
    ensure!(
        line.last() == Some(&b'\n') && socket.buffer().is_empty(),
        "incomplete or pipelined session frame"
    );
    let mut value = signed_json::parse(&line).map_err(|_| anyhow!("invalid session JSON"))?;
    ensure!(
        take(&mut value, "op")? == op,
        "unexpected session operation"
    );
    Ok(value)
}

fn take(value: &mut Value, key: &str) -> Result<Value> {
    value
        .as_object_mut()
        .and_then(|fields| fields.remove(key))
        .context("missing session field")
}

fn signature(value: &Value) -> Result<[u8; 64]> {
    let raw = value.as_str().context("missing session signature")?;
    let mut bytes = [0; 64];
    hex::decode_to_slice(raw, &mut bytes)?;
    ensure!(hex::encode(bytes) == raw, "noncanonical session signature");
    Ok(bytes)
}

// The Guest receives a separate projection. Check that it authorizes the
// very same signed context, assessment and lifetime as the Viewer receipt.
fn check_ticket(key: &VerifyingKey, env: &Envelope, grant: &Grant, ctx: &Transcript) -> Result<()> {
    let claims = &grant.ticket["claims"];
    let payload = jcs(claims);
    ensure!(
        payload.len() < 16384 && grant.ticket.as_object().is_some_and(|v| v.len() == 2),
        "invalid Guest ticket"
    );
    key.verify_strict(
        payload.as_bytes(),
        &Signature::from_bytes(&signature(&grant.ticket["signature"])?),
    )?;
    let a = &grant.assessment;
    let c = &grant.claims;
    let binding =
        Binding::parse(&ctx.fields().map_err(anyhow::Error::msg)?).map_err(anyhow::Error::msg)?;
    let id = hex::encode(c.id);
    let expiry = &claims["gpu_collateral_expires"];
    ensure!(
        c.id == ctx.challenge_id
            && c.revocation_generation == ctx.lease_generation
            && c.not_after_ms <= env.deployment.expires_ms
            && grant.current.deadline_ms == c.not_after_ms
            && claims["cpu_collateral_expires"]
                .as_u64()
                .is_some_and(|v| v >= c.not_after_ms)
            && claims["gpu_expiry_exception"] == expiry.is_null()
            && (expiry.is_null() || expiry.as_u64().is_some_and(|v| v >= c.not_after_ms))
            && claims["events"].as_u64().is_some_and(|n| n > 0),
        "invalid session lifetime or coverage"
    );
    let mut expected = json!({
        "domain":TICKET_DOMAIN, "id":id, "lease":id, "instance":ctx.instance_id,
        "context":hex::encode(binding.context), "epoch":ctx.lease_generation,
        "purpose":ctx.purpose.as_str(), "audience":ctx.audience,
        "subject":ctx.subject.actr_id, "principal":ctx.subject.principal_id,
        "state":hex::encode(&ctx.subject.actr_state_digest), "policy":hex::encode(ctx.policy_digest),
        "deployment":hex::encode(ctx.deployment_digest), "launch":hex::encode(ctx.launch_digest),
        "reference":hex::encode(ctx.reference_digest), "profile":hex::encode(env.deployment.profile),
        "model_digest":hex::encode(ctx.model_digest), "archive_digest":hex::encode(ctx.archive_digest),
        "scope":hex::encode(ctx.scope_digest()), "findings":hex::encode(a.findings_digest),
        "recipient":hex::encode(ctx.recipient_key_digest), "channel":hex::encode(ctx.channel_digest),
        "guest_sign":hex::encode(env.launch.guest_sign), "guest_dh":hex::encode(env.launch.guest_dh),
        "client_sign":hex::encode(env.deployment.peer), "client_dh":grant.challenge.peer_dh.map(hex::encode),
    });
    let details = json!({
        "issued":c.issued_at_ms, "expires":c.not_after_ms, "evidence":hex::encode(c.evidence_digest),
        "previous":a.previous.map(hex::encode), "admission":a.admission.map(hex::encode),
        "decision":a.permission, "model_visibility":"public", "private_release":false,
        "gpu":"success", "gpu_ocsp_verified":true, "policy_version":a.policy_version,
        "attachment":a.coverage.attachment, "tcb":a.tcb, "advisories":a.advisories, "warnings":a.warnings,
        "events":claims["events"], "cpu_collateral_expires":claims["cpu_collateral_expires"],
        "gpu_expiry_exception":claims["gpu_expiry_exception"], "gpu_collateral_expires":expiry
    });
    expected
        .as_object_mut()
        .context("invalid ticket scope")?
        .extend(
            details
                .as_object()
                .context("invalid ticket observations")?
                .clone(),
        );
    ensure!(
        claims == &expected,
        "Guest ticket differs from signed receipt"
    );
    Ok(())
}

/// The caller bounds the initial wait and closes the channel on any error.
pub(super) async fn authorize(
    socket: &mut BufReader<UnixStream>,
    deployment: &Deployment,
    deployment_signature: &[u8; 64],
    target: &ActrId,
    signing_key: &SigningKey,
    client_dh: [u8; 32],
    history: &mut ReplayWindow,
) -> Result<(SessionScope, VerifiedSession)> {
    // A renewal can arrive long after the last grant. Once the first byte
    // arrives the entire challenge must fit within the protocol deadline.
    ensure!(
        !socket.fill_buf().await?.is_empty(),
        "authorization stream closed"
    );
    let mut envelope = timeout(FRAME_TIMEOUT, frame(socket, "challenge")).await??;
    let challenge: Challenge = decode(&take(&mut envelope, "challenge")?)?;
    let sig = signature(&take(&mut envelope, "signature")?)?;
    let previous = history.previous.map(|g| g.id);
    ensure!(
        take(&mut envelope, "previous")? == json!(previous.map(hex::encode)),
        "wrong authorization predecessor"
    );
    let env: Envelope = decode(&envelope)?;
    let parent = &env.parent;
    let parent_sig = parent.signature_bytes().map_err(anyhow::Error::msg)?;
    let key = VerifyingKey::from_bytes(&deployment.verifier)?;
    let now = now_ms();
    ensure!(
        env.deployment == *deployment
            && env.deployment_signature == hex::encode(deployment_signature)
            && env.launch.actor == target.to_string_repr()
            && target.realm == deployment.realm
            && deployment.peer == signing_key.verifying_key().to_bytes()
            && now < deployment.expires_ms
            && parent.challenge.peer_dh.is_none()
            && challenge.peer_dh == Some(client_dh)
            && challenge.expires_ms.saturating_sub(now) <= 120_000
            && history.parent.is_none_or(|s| s == parent_sig)
            && history.previous.is_none_or(|c| now < c.not_after_ms),
        "unexpected session binding"
    );
    // Each context recomputes the launch and deployment digests and fixes
    // the audience and purpose according to the authenticated DH endpoint.
    let context = |c: &Challenge| {
        c.context(deployment, &env.launch, &env.registration)
            .map_err(anyhow::Error::msg)
    };
    let admission = context(&parent.challenge)?;
    parent
        .receipt(&parent_sig)
        .verify_default(
            &admission,
            &parent.current,
            deployment.hardware_profile,
            &key,
            now,
        )
        .map_err(anyhow::Error::msg)?;
    check_ticket(&key, &env, parent, &admission)?;
    let session = context(&challenge)?;
    let wire = jcs(&json!(session.fields().map_err(anyhow::Error::msg)?));
    let verified = verify_challenge(&session, wire.as_bytes(), &key, &sig, now_ms())
        .map_err(anyhow::Error::msg)?;
    history.reserve(&parent.challenge, &challenge)?;
    let proof = verified
        .sign(
            Possession::Peer {
                agreement_key: client_dh,
            },
            signing_key,
            now_ms(),
        )
        .map_err(anyhow::Error::msg)?;
    let response = format!("{}\n", json!({"op":"proof","signature":hex::encode(proof)}));
    ensure!(response.len() <= 512, "oversized session proof");
    timeout(
        FRAME_TIMEOUT,
        socket.get_mut().write_all(response.as_bytes()),
    )
    .await??;

    // Hardware appraisal follows the proof and may exceed the frame write budget.
    let until = challenge.expires_ms.min(parent.claims.not_after_ms);
    let wait = Duration::from_millis(until.saturating_sub(now_ms()));
    let mut answer = timeout(wait, frame(socket, "grant")).await??;
    let grant: Grant = decode(&take(&mut answer, "grant")?)?;
    let now = now_ms();
    ensure!(
        answer == envelope
            && grant.challenge == challenge
            && grant.assessment.previous == previous
            && now < until
            && history.previous.is_none_or(|old| now < old.not_after_ms
                && old.issued_at_ms < grant.claims.issued_at_ms
                && old.not_after_ms < grant.claims.not_after_ms),
        "mismatched or stale serving grant"
    );
    let scope = SessionScope {
        instance: env.launch.instance.to_string(),
        subject: env.launch.actor.clone(),
        generation: env.launch.generation,
        state: env.registration.state,
        policy: env.registration.policy,
        model: deployment.model,
        archive: deployment.archive,
        guest_sign: env.launch.guest_sign,
        guest_dh: env.launch.guest_dh,
        client_sign: deployment.peer,
    };
    let signature = grant.signature_bytes().map_err(anyhow::Error::msg)?;
    let trust = Trust {
        verifier: &key,
        approved_profile: deployment.hardware_profile,
        admission_audience: "runtime-verifier",
        session_audience: "session-peer",
    };
    check_ticket(&key, &env, &grant, &session)?;
    let result = trust.verify_session(
        &scope,
        client_dh,
        &LiveGrant {
            context: &admission,
            current: &parent.current,
            receipt: parent.receipt(&parent_sig),
        },
        &LiveGrant {
            context: &session,
            current: &grant.current,
            receipt: grant.receipt(&signature),
        },
        now_ms(),
    )?;
    history.previous = Some(grant.claims);
    history.parent = Some(parent_sig);
    Ok((scope, result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_duplicate_pipelined_oversized_and_truncated_frames() {
        for invalid in [
            "{\"op\":\"grant\",\"op\":\"grant\"}\n".to_owned(),
            "{\"op\":\"grant\",\"a\":{\"b\":1,\"b\":2}}\n".to_owned(),
            "{\"op\":\"grant\"}\n{}\n".to_owned(),
            "{\"op\":\"grant\"}".to_owned(),
            "{\"op\":\"proof\"}\n".to_owned(),
            " ".repeat(FRAME_LIMIT as usize) + "{\"op\":\"grant\"}\n",
        ] {
            let (mut writer, reader) = UnixStream::pair().unwrap();
            let send = async {
                let _ = writer.write_all(invalid.as_bytes()).await;
                let _ = writer.shutdown().await;
            };
            let read = async move {
                assert!(frame(&mut BufReader::new(reader), "grant").await.is_err());
            };
            tokio::join!(send, read);
        }
    }

    fn challenge(id: u8, nonce: u8) -> Challenge {
        Challenge {
            id: [id; 16],
            nonce: [nonce; 32],
            expires_ms: 5000,
            peer_dh: Some([4; 32]),
        }
    }

    #[test]
    fn signed_challenges_cannot_recycle_identifiers_or_nonces() {
        let mut history = ReplayWindow::default();
        let parent = challenge(1, 2);
        history.reserve(&parent, &challenge(3, 4)).unwrap();
        history.reserve(&parent, &challenge(5, 6)).unwrap();
        for next in [
            challenge(1, 8),
            challenge(8, 2),
            challenge(3, 9),
            challenge(9, 4),
            challenge(5, 6),
        ] {
            assert!(history.reserve(&parent, &next).is_err());
        }
    }

    #[test]
    fn required_fields_and_signatures_have_one_encoding() {
        let mut wire = json!(challenge(3, 4));
        assert!(decode::<Challenge>(&wire).is_ok());
        wire["caller"] = json!("forged");
        assert!(decode::<Challenge>(&wire).is_err());
        let mut wire = json!(challenge(3, 4));
        take(&mut wire, "peer_dh").unwrap();
        assert!(decode::<Challenge>(&wire).is_err());
        assert!(signature(&json!("af".repeat(64))).is_ok());
        assert!(signature(&json!("AF".repeat(64))).is_err());
        assert!(signature(&json!("af".repeat(63))).is_err());
    }
}
