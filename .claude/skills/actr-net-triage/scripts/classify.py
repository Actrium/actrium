#!/usr/bin/env python3
"""Deterministic rule-based classifier for Actrium 7-stage network triage.

Pure function of `(bundle, timeline)` -> deterministic verdict dict.
"""

from __future__ import annotations

from typing import Any


def _stage_map(timeline: dict[str, Any]) -> dict[str, dict[str, Any]]:
    return {s["stage"]: s for s in timeline["stages"]}


def classify(bundle: dict[str, Any], timeline: dict[str, Any]) -> dict[str, Any]:
    smap = _stage_map(timeline)
    mode = bundle["mode"]
    coverage = float(bundle.get("parse_coverage") or 0.0)
    first_fail = timeline.get("first_failed_stage")

    def refs_for(*stages: str) -> list[dict[str, str]]:
        out: list[dict[str, str]] = []
        for st in stages:
            out.extend(smap[st].get("evidence", [])[:3])
        return out

    if (not bundle["spans"] and not bundle["logs"]) or (mode == "text_only_degraded" and coverage < 0.5):
        return {
            "category": "inconclusive",
            "verdict": "Inconclusive (incomplete capture or low parse coverage)",
            "confidence": "low",
            "next_step": "Enable OTLP export or run fetch_victoria.py to collect tri-party (Front/Service/Loran) telemetry and retry",
            "evidence": [],
            "degraded": mode == "text_only_degraded",
        }

    if first_fail == "resolve" and smap["resolve"]["error_kind"] == "Untrusted":
        return _result(
            "resolve_untrusted",
            "Untrusted domain or package signature verification failed (stage 1: resolve)",
            mode,
            "Verify [[trust]] public key configuration and publisher trust chain",
            refs_for("resolve"),
        )

    if first_fail == "enroll":
        return _result(
            "enroll_missing_key",
            "Device is not enrolled in Realm or missing client key (stage 2: enroll)",
            mode,
            "Run `actr app join` to enroll and verify `realm_client_key` path",
            refs_for("enroll"),
        )

    if first_fail == "credential":
        ek = smap["credential"]["error_kind"]
        if ek == "Revoked":
            return _result(
                "credential_revoked",
                "Client key revoked or member removed (stage 3: credential)",
                mode,
                "Contact the Realm administrator to verify membership and reissue an invite",
                refs_for("credential"),
            )
        if ek == "Expired":
            return _result(
                "credential_expired",
                "Credential expired (stage 3: credential)",
                mode,
                "Trigger credential renewal or re-register with the Issuer",
                refs_for("credential"),
            )
        return _result(
            "credential_failed",
            "Issuer credential bootstrap or verification failed (stage 3: credential)",
            mode,
            "Correlate with loran-server Issuer logs to inspect registration request and client signature",
            refs_for("credential"),
        )

    if first_fail == "signaling":
        ek = smap["signaling"]["error_kind"]
        ec = smap["signaling"]["error_code"]
        if ec == "target-unavailable":
            return _result(
                "peer_offline",
                "Peer offline (signaling explicitly returned target-unavailable after stages 1-4 succeeded)",
                mode,
                "Verify the target Service node is online and registered in the same Realm",
                refs_for("credential", "signaling"),
            )
        if ec in ("401", "403"):
            return _result(
                "signaling_auth_rejected",
                f"Identity rejected by signaling (stage 4: signaling returned {ec})",
                mode,
                "Correlate with loran-server auth logs to verify credential, App Profile, and membership state",
                refs_for("credential", "signaling"),
            )
        if ek == "RoleDenied":
            return _result(
                "signaling_acl_denied",
                "Signaling ACL denied relay (stage 4: signaling, RoleDenied)",
                mode,
                "Check bidirectional `[[acl.rules]]` authorization rules in both peers' `actr.toml`",
                refs_for("signaling"),
            )
        return _result(
            "signaling_unreachable",
            f"Signaling endpoint unreachable or TLS handshake failed (stage 4: signaling, {ek or 'Unreachable'})",
            mode,
            "Check network reachability, DNS resolution, and TLS certificate trust chain",
            refs_for("signaling"),
        )

    if first_fail == "handshake":
        hs = smap["handshake"]
        if hs["error_kind"] == "Timeout" and not hs["network_path"]:
            return _result(
                "handshake_direct_timeout",
                "Direct peer connection failed (stage 5: handshake Timeout with no network_path)",
                mode,
                "Re-capture with forced relay (temporarily set `[webrtc] force_relay = true` or enable Loran Relay); if Relayed succeeds, investigate UDP/NAT",
                refs_for("credential", "signaling", "handshake"),
            )
        return _result(
            "handshake_failed",
            f"Stage 5 handshake failed ({hs['error_kind'] or 'unknown'})",
            mode,
            "Compare with Service peer and TURN/Relay logs to inspect ICE candidates and relay configuration",
            refs_for("signaling", "handshake"),
        )

    if first_fail == "attach":
        ek = smap["attach"]["error_kind"]
        if ek == "DigestMismatch":
            return _result(
                "attach_digest_mismatch",
                "Package version/digest mismatch (stage 6: attach)",
                mode,
                "Verify App Profile package selection against the local `.actr` SHA-256 digest",
                refs_for("attach"),
            )
        if ek == "RoleDenied":
            return _result(
                "attach_role_denied",
                "Insufficient permissions: role or ACL denied (stage 6: attach)",
                mode,
                "Contact the Realm Owner to check member role and `[[acl.rules]]`",
                refs_for("attach"),
            )
        return _result(
            "attach_failed",
            "Stage 6 attach failed",
            mode,
            "Inspect Service peer logs to determine the attach rejection reason",
            refs_for("attach"),
        )

    if first_fail == "data":
        return _result(
            "data_failed",
            f"Stage 7 data-plane RPC failed ({smap['data']['error_kind'] or 'error'})",
            mode,
            "Inspect Caller and Service logs for routing or handler timeouts (do not infer peer offline from a bare timeout)",
            refs_for("handshake", "data"),
        )

    if smap["data"]["status"] == "ok":
        net_path = smap["handshake"]["network_path"] or smap["data"]["network_path"] or "unknown"
        if net_path == "Relayed":
            return _result(
                "healthy_relayed",
                "Connectivity healthy (data-plane RPC succeeded via Relayed path)",
                mode,
                "If direct P2P was expected, inspect local UDP / NAT / STUN configuration",
                refs_for("credential", "signaling", "handshake", "data"),
                confidence="high" if mode == "spans+logs" else "low",
            )
        return _result(
            "healthy",
            f"Connectivity healthy (data-plane RPC succeeded, network_path={net_path})",
            mode,
            "No action required; inspect the full span waterfall in VictoriaTraces if latency analysis is needed",
            refs_for("credential", "signaling", "handshake", "data"),
            confidence="high" if mode == "spans+logs" else "low",
        )

    observed = [s["stage"] for s in timeline["stages"] if s["status"] == "ok"]
    return {
        "category": "inconclusive",
        "verdict": f"Inconclusive (only observed stages: {', '.join(observed) or 'none'}; downstream evidence missing)",
        "confidence": "low",
        "next_step": "Expand the query time window or collect tri-party (Front / Service / loran-server) OTLP telemetry",
        "evidence": refs_for(*observed[:3]),
        "degraded": mode == "text_only_degraded",
    }


def _result(
    category: str,
    verdict: str,
    mode: str,
    next_step: str,
    evidence: list[dict[str, str]],
    confidence: str | None = None,
) -> dict[str, Any]:
    degraded = mode == "text_only_degraded"
    conf = confidence or ("low" if degraded else "high")
    if degraded:
        verdict = f"[component-level degraded] {verdict}"
    return {
        "category": category,
        "verdict": verdict,
        "confidence": conf,
        "next_step": next_step,
        "evidence": evidence,
        "degraded": degraded,
    }
