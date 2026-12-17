#!/usr/bin/env python3
"""Build the deterministic 7-stage network onboarding timeline from a parsed bundle.

Stage order (strictly aligned with Doc 07 §7.2, Doc 15, and Doc 16):
  1. resolve
  2. enroll
  3. credential
  4. signaling
  5. handshake
  6. attach
  7. data

In `text_only_degraded` mode (no spans.ndjson), emits component-level evidence
only and marks `scope = "component_level"` so callers never overclaim a 7-stage
verdict without span proof.
"""

from __future__ import annotations

import re
from typing import Any

STAGES: list[str] = [
    "resolve",
    "enroll",
    "credential",
    "signaling",
    "handshake",
    "attach",
    "data",
]

_SPAN_STAGE_MAP: list[tuple[str, tuple[str, ...]]] = [
    ("resolve", ("hyper.verify_package", "hyper.load_package", "actr.resolve")),
    ("enroll", ("actr.enroll", "app.join")),
    (
        "credential",
        (
            "auth.bootstrap_credential",
            "auth.issuer_request",
            "auth.issuer_renew",
            "credential.reacquire",
            "actr.credential",
        ),
    ),
    (
        "signaling",
        (
            "signaling.connect",
            "signaling.register",
            "signaling.route_candidates",
            "signaling.dispatch",
            "signaling.handle_envelope",
            "signaling.receive_envelope",
            "RuntimeContext.discover_route_candidate",
            "actr.signaling",
        ),
    ),
    (
        "handshake",
        (
            "webrtc.connect",
            "webrtc.operation",
            "webrtc.process",
            "relay.discover",
            "relay.connect",
            "auth.relay_identity",
            "auth.relay_issuer_key",
            "PeerTransport.get_or_create_transport",
            "actr.handshake",
        ),
    ),
    (
        "attach",
        ("hyper.attach", "hyper.attach_front", "hyper.attach_oci", "hyper.finish_attach", "actr.attach"),
    ),
    (
        "data",
        ("RuntimeContext.call_raw", "ActrNode.mailbox_receive", "actr.data"),
    ),
]


def _stage_for_span(span: dict[str, Any]) -> str | None:
    attrs = span.get("attrs", {})
    explicit = (attrs.get("actr.stage") or "").strip().lower()
    if explicit in STAGES:
        return explicit

    name = span.get("name", "")
    # Map Loran http.request spans by path
    if name == "http.request":
        path = (attrs.get("path") or "").lower()
        if "/issuer/relay-identity" in path or "/issuer/relay-key" in path or "/relay/" in path:
            return "handshake"
        if "/issuer/" in path:
            return "credential"
        if "/signaling" in path:
            return "signaling"
        return None

    for stage, prefixes in _SPAN_STAGE_MAP:
        if name in prefixes:
            return stage
    return None


def _stage_for_log(log: dict[str, Any]) -> str | None:
    attrs = log.get("attrs", {})
    explicit = (attrs.get("actr.stage") or "").strip().lower()
    if explicit in STAGES:
        return explicit
    text = f"{log.get('scope', '')} {log.get('msg', '')}".lower()
    if any(k in text for k in ("verify_package", ".actr package verified", "untrusted", "trust_provider")):
        return "resolve"
    if any(k in text for k in ("app join", "realm client key", "enroll", "membership")):
        return "enroll"
    if any(k in text for k in ("issuer", "credential", "revoked", "expired")):
        return "credential"
    if any(k in text for k in ("signaling", "target-unavailable", "route_candidates", "discover_route_candidate")):
        return "signaling"
    if any(k in text for k in ("webrtc", "rtc_ice", "icehandler", "relay", "dtls", "candidate", "force_relay")):
        return "handshake"
    if any(k in text for k in ("package attached", "dynclib", "digest", "role denied", "permission denied")):
        return "attach"
    if any(k in text for k in ("call_raw", "mailbox_receive", "rpcreliable", "response send succeeded")):
        return "data"
    return None


def _extract_error(text: str, attrs: dict[str, Any]) -> tuple[str, str]:
    kind = str(attrs.get("actr.error.kind") or attrs.get("error.kind") or "")
    code = str(attrs.get("actr.error.code") or attrs.get("error.code") or "")
    low = text.lower()
    if not code:
        if "target-unavailable" in low:
            code = "target-unavailable"
        elif " 401" in low or "returned 401" in low or "status=401" in low:
            code = "401"
        elif " 403" in low or "returned 403" in low or "status=403" in low:
            code = "403"
    if not kind:
        if "untrusted" in low or "signature verification failed" in low:
            kind = "Untrusted"
        elif "revoked" in low:
            kind = "Revoked"
        elif "expired" in low:
            kind = "Expired"
        elif "digest" in low and ("mismatch" in low or "differ" in low):
            kind = "DigestMismatch"
        elif any(
            p in low
            for p in (
                "permission denied",
                "role denied",
                "role rejected",
                "acl denied",
                "acl rejected",
                "unauthorized role",
            )
        ):
            kind = "RoleDenied"
        elif "timedout" in low or "timed out" in low or "timeout" in low or "deadline elapsed" in low or "negotiationfailed" in low:
            kind = "Timeout"
        elif "tls" in low or "certificate" in low or "connection refused" in low or "dns" in low:
            kind = "Unreachable"
    return kind, code


def _detect_network_path(text: str, attrs: dict[str, Any]) -> str:
    explicit = str(attrs.get("actr.network_path") or attrs.get("network_path") or "")
    if explicit in ("Direct", "Relayed"):
        return explicit
    low = text.lower()
    if "channel=websocket" in low or "via relay gate" in low or "relay" in low and "succeeded" in low:
        return "Relayed"
    if "channel=webrtc" in low or "network_path=direct" in low:
        return "Direct"
    return ""


def build_timeline(bundle: dict[str, Any]) -> dict[str, Any]:
    mode = bundle["mode"]
    stage_buckets: dict[str, dict[str, Any]] = {
        s: {
            "stage": s,
            "status": "not_observed",
            "span_count": 0,
            "log_count": 0,
            "max_duration_ms": 0.0,
            "network_path": "",
            "error_kind": "",
            "error_code": "",
            "evidence": [],
            "trace_ids": [],
        }
        for s in STAGES
    }

    def add_evidence(bucket: dict[str, Any], ref: str, summary: str, is_error: bool = False) -> None:
        item = {"ref": ref, "summary": summary[:160], "_err": is_error}
        if is_error:
            bucket["evidence"].insert(0, item)
            if len(bucket["evidence"]) > 8:
                bucket["evidence"].pop()
        elif len(bucket["evidence"]) < 8:
            bucket["evidence"].append(item)

    # 1. Process spans
    for span in bundle["spans"]:
        stage = _stage_for_span(span)
        if not stage:
            continue
        b = stage_buckets[stage]
        b["span_count"] += 1
        dur = float(span.get("duration_ms") or 0.0)
        if dur > b["max_duration_ms"]:
            b["max_duration_ms"] = round(dur, 3)
        tid = span.get("trace_id", "")
        if tid and tid not in b["trace_ids"]:
            b["trace_ids"].append(tid)

        attrs = span.get("attrs", {})
        status_code = str(span.get("status_code") or "")
        status_msg = str(span.get("status_message") or "")
        events_text = " ".join(str(e) for e in span.get("events", []))
        combined = f"{span.get('name', '')} {status_msg} {events_text} {attrs}"

        net_path = _detect_network_path(combined, attrs)
        if net_path:
            b["network_path"] = net_path

        err_kind, err_code = _extract_error(combined, attrs)
        is_failed = (
            status_code in ("2", "ERROR", "STATUS_CODE_ERROR")
            or str(attrs.get("actr.outcome", "")).lower() == "failed"
            or bool(err_kind)
            or bool(err_code)
        )
        if is_failed:
            b["status"] = "failed"
            if err_kind and not b["error_kind"]:
                b["error_kind"] = err_kind
            if err_code and not b["error_code"]:
                b["error_code"] = err_code
        elif b["status"] == "not_observed":
            b["status"] = "ok"

        add_evidence(
            b,
            span["_ref"],
            f"[{span.get('service')}] {span.get('name')} ({dur:.2f}ms)"
            + (f" err={err_kind or err_code}" if is_failed else " ok"),
            is_error=is_failed,
        )

    # 2. Process logs (correlate errors, network_path, and component-level evidence)
    for log in bundle["logs"]:
        stage = _stage_for_log(log)
        if not stage:
            continue
        b = stage_buckets[stage]
        b["log_count"] += 1
        tid = log.get("trace_id", "")
        if tid and tid not in b["trace_ids"]:
            b["trace_ids"].append(tid)

        attrs = log.get("attrs", {})
        msg = str(log.get("msg") or "")
        level = str(log.get("level") or "").upper()
        combined = f"{log.get('scope', '')} {msg} {attrs}"

        net_path = _detect_network_path(combined, attrs)
        if net_path and not b["network_path"]:
            b["network_path"] = net_path

        err_kind, err_code = _extract_error(combined, attrs)
        is_error_log = level in ("ERROR",) or (
            level == "WARN" and bool(err_kind or err_code)
        )
        if is_error_log and (err_kind or err_code):
            if b["status"] != "ok" or stage in ("signaling", "handshake", "credential", "attach"):
                # If a later successful span succeeded on a relayed path, keep relayed info
                if not (stage == "handshake" and b["network_path"] == "Relayed" and stage_buckets["data"]["status"] == "ok"):
                    b["status"] = "failed"
            if err_kind and not b["error_kind"]:
                b["error_kind"] = err_kind
            if err_code and not b["error_code"]:
                b["error_code"] = err_code
            add_evidence(b, log["_ref"], f"[{log.get('service')}] {level} {msg}", is_error=True)
        elif b["status"] == "not_observed":
            # Positive signal in text log
            if any(
                ok_kw in msg.lower()
                for ok_kw in (
                    "verified",
                    "attached",
                    "succeeded",
                    "connected to signaling",
                    "actrnode started",
                    "response send succeeded",
                )
            ):
                b["status"] = "ok"
                add_evidence(b, log["_ref"], f"[{log.get('service')}] {msg}")

    # Determine first_failed_stage and mark downstream stages as `missing`
    first_failed: str | None = None
    for s in STAGES:
        if stage_buckets[s]["status"] == "failed":
            first_failed = s
            break

    if first_failed is not None:
        seen_fail = False
        for s in STAGES:
            if s == first_failed:
                seen_fail = True
                continue
            if seen_fail and stage_buckets[s]["status"] == "not_observed":
                stage_buckets[s]["status"] = "missing"

    # Strip internal `_err` sorting marker before returning
    for s in STAGES:
        stage_buckets[s]["evidence"] = [
            {"ref": e["ref"], "summary": e["summary"]} for e in stage_buckets[s]["evidence"]
        ]

    return {
        "scope": "seven_stage" if mode == "spans+logs" else "component_level",
        "mode": mode,
        "first_failed_stage": first_failed,
        "stages": [stage_buckets[s] for s in STAGES],
    }
