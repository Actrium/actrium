#!/usr/bin/env python3
"""Fetch tri-party (Front / Service / loran-server) spans and logs from
VictoriaTraces and VictoriaLogs into a standard redacted diagnostic bundle.

Connection endpoints are supplied via CLI flags or environment variables
(`VICTORIA_TRACES_URL` / `VT_URL`, `VICTORIA_LOGS_URL` / `VL_URL`, optional
`VICTORIA_AUTH_HEADER`); no hostnames or credentials are hardcoded.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import sys
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

from redact import redact_obj


def _query_logsql(
    base_url: str,
    query: str,
    limit: int,
    auth_header: str | None = None,
    timeout: int = 20,
) -> list[dict[str, Any]]:
    endpoint = base_url.rstrip("/") + "/select/logsql/query"
    params = urllib.parse.urlencode({"query": query, "limit": str(limit)})
    req = urllib.request.Request(f"{endpoint}?{params}", method="GET")
    if auth_header:
        if ":" in auth_header:
            k, v = auth_header.split(":", 1)
            req.add_header(k.strip(), v.strip())
        else:
            req.add_header("Authorization", auth_header.strip())
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        raw = resp.read().decode("utf-8", errors="replace")
    rows: list[dict[str, Any]] = []
    for line in raw.splitlines():
        line = line.strip()
        if not line:
            continue
        rows.append(json.loads(line))
    return rows


def _normalize_span(raw: dict[str, Any]) -> dict[str, Any] | None:
    svc = raw.get("resource_attr:service.name")
    name = raw.get("name")
    if not svc or not name:
        return None
    attrs: dict[str, Any] = {}
    events: list[dict[str, Any]] = []
    event_buckets: dict[str, dict[str, Any]] = {}
    for k, v in raw.items():
        if k.startswith("span_attr:"):
            attrs[k[len("span_attr:") :]] = v
        elif k.startswith("resource_attr:"):
            attrs[f"resource.{k[len('resource_attr:'):]}"] = v
        elif k.startswith("event:"):
            parts = k.split(":")
            idx = parts[-1]
            field = ":".join(parts[1:-1])
            event_buckets.setdefault(idx, {})[field] = v
    for idx in sorted(event_buckets, key=lambda x: int(x) if x.isdigit() else 9999):
        events.append(event_buckets[idx])

    dur_ns = 0
    try:
        dur_ns = int(raw.get("duration", 0))
    except (TypeError, ValueError):
        dur_ns = 0

    return {
        "_time": raw.get("_time", ""),
        "start_time_unix_nano": raw.get("start_time_unix_nano", ""),
        "trace_id": raw.get("trace_id", ""),
        "span_id": raw.get("span_id", ""),
        "parent_span_id": raw.get("parent_span_id", ""),
        "service": svc,
        "name": name,
        "duration_ms": round(dur_ns / 1e6, 3),
        "status_code": raw.get("status_code", ""),
        "status_message": raw.get("status_message", ""),
        "attrs": attrs,
        "events": events,
    }


def _normalize_log(raw: dict[str, Any]) -> dict[str, Any]:
    svc = raw.get("service.name") or raw.get("resource_attr:service.name") or "unknown"
    reserved = {
        "_time",
        "_msg",
        "_stream",
        "_stream_id",
        "service.name",
        "severity_text",
        "severity_number",
        "scope.name",
        "scope.version",
        "trace_id",
        "span_id",
    }
    attrs = {k: v for k, v in raw.items() if k not in reserved}
    return {
        "_time": raw.get("_time", ""),
        "service": svc,
        "level": raw.get("severity_text", "INFO"),
        "scope": raw.get("scope.name", ""),
        "trace_id": raw.get("trace_id", ""),
        "span_id": raw.get("span_id", ""),
        "msg": raw.get("_msg", ""),
        "attrs": attrs,
    }


def _build_queries(args: argparse.Namespace) -> tuple[str, str]:
    if args.trace_id:
        vt_q = f"trace_id:{args.trace_id}"
        vl_q = f"trace_id:{args.trace_id}"
        return vt_q, vl_q

    vt_parts = [f"_time:{args.since}"]
    vl_parts = [f"_time:{args.since}"]
    if args.service:
        vt_parts.append(f'"resource_attr:service.name":~"{args.service}"')
        vl_parts.append(f'"service.name":~"{args.service}"')
    if args.realm:
        # Match across any attribute or message for tri-party correlation
        vt_parts.append(f'"{args.realm}"')
        vl_parts.append(f'"{args.realm}"')
    if args.actr_id:
        vt_parts.append(f'"{args.actr_id}"')
        vl_parts.append(f'"{args.actr_id}"')
    if args.peer:
        vt_parts.append(f'"{args.peer}"')
        vl_parts.append(f'"{args.peer}"')
    return " ".join(vt_parts), " ".join(vl_parts)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Fetch spans and logs from VictoriaTraces & VictoriaLogs into a standard diagnostic bundle"
    )
    parser.add_argument(
        "--vt-url",
        default=os.environ.get("VICTORIA_TRACES_URL") or os.environ.get("VT_URL"),
        help="VictoriaTraces base URL (or env VICTORIA_TRACES_URL / VT_URL)",
    )
    parser.add_argument(
        "--vl-url",
        default=os.environ.get("VICTORIA_LOGS_URL") or os.environ.get("VL_URL"),
        help="VictoriaLogs base URL (or env VICTORIA_LOGS_URL / VL_URL)",
    )
    parser.add_argument(
        "--auth-header",
        default=os.environ.get("VICTORIA_AUTH_HEADER"),
        help="Optional HTTP auth header (e.g. 'Authorization: Bearer ...')",
    )
    parser.add_argument("--trace-id", help="Exact trace_id to fetch")
    parser.add_argument("--since", default="30m", help="LogsQL relative time window (default: 30m)")
    parser.add_argument("--realm", help="Optional realm filter")
    parser.add_argument("--actr-id", help="Optional actr.id filter")
    parser.add_argument("--peer", help="Optional peer actr.id filter")
    parser.add_argument("--service", help="Optional regex filter on service.name")
    parser.add_argument("--limit", type=int, default=1000, help="Max rows per query (default: 1000)")
    parser.add_argument("--out", required=True, help="Output bundle directory")
    args = parser.parse_args()

    if not args.vt_url and not args.vl_url:
        parser.error("Provide at least one of --vt-url / --vl-url (or VICTORIA_TRACES_URL / VICTORIA_LOGS_URL)")

    out_dir = Path(args.out)
    if out_dir.exists():
        if not out_dir.is_dir():
            print(f"Error: output path '{out_dir}' exists and is not a directory", file=sys.stderr)
            return 1
        if any(out_dir.iterdir()):
            print(
                f"Error: output directory '{out_dir}' already exists and is not empty; "
                "choose a fresh --out directory to avoid mixing previous captures",
                file=sys.stderr,
            )
            return 1
    out_dir.mkdir(parents=True, exist_ok=True)
    vt_q, vl_q = _build_queries(args)

    redaction_total = 0
    spans_written = 0
    logs_written = 0
    services_seen: set[str] = set()
    trace_ids_seen: set[str] = set()

    if args.vt_url:
        raw_spans = _query_logsql(args.vt_url, vt_q, args.limit, args.auth_header)
        spans_norm = []
        for row in raw_spans:
            norm = _normalize_span(row)
            if norm is None:
                continue
            clean, cnt = redact_obj(norm)
            redaction_total += cnt
            spans_norm.append(clean)
            services_seen.add(clean["service"])
            if clean["trace_id"]:
                trace_ids_seen.add(clean["trace_id"])
        spans_norm.sort(key=lambda s: (s.get("start_time_unix_nano") or s.get("_time") or "", s.get("span_id", "")))
        with (out_dir / "spans.ndjson").open("w", encoding="utf-8") as fh:
            for item in spans_norm:
                fh.write(json.dumps(item, ensure_ascii=False) + "\n")
        spans_written = len(spans_norm)

    if args.vl_url:
        raw_logs = _query_logsql(args.vl_url, vl_q, args.limit, args.auth_header)
        logs_norm = []
        for row in raw_logs:
            norm = _normalize_log(row)
            clean, cnt = redact_obj(norm)
            redaction_total += cnt
            logs_norm.append(clean)
            services_seen.add(clean["service"])
            if clean["trace_id"]:
                trace_ids_seen.add(clean["trace_id"])
        logs_norm.sort(key=lambda l: l.get("_time") or "")
        with (out_dir / "logs.ndjson").open("w", encoding="utf-8") as fh:
            for item in logs_norm:
                fh.write(json.dumps(item, ensure_ascii=False) + "\n")
        logs_written = len(logs_norm)

    meta = {
        "schema_version": "actr-net-triage/v1",
        "source": "victoria",
        "collected_at": dt.datetime.now(dt.timezone.utc).isoformat(),
        "endpoints": {
            "victoria_traces": args.vt_url or "",
            "victoria_logs": args.vl_url or "",
        },
        "query": {
            "trace_id": args.trace_id or "",
            "since": args.since,
            "realm": args.realm or "",
            "actr_id": args.actr_id or "",
            "peer": args.peer or "",
            "service": args.service or "",
            "vt_logsql": vt_q if args.vt_url else "",
            "vl_logsql": vl_q if args.vl_url else "",
        },
        "counts": {
            "spans": spans_written,
            "logs": logs_written,
            "services": sorted(services_seen),
            "trace_ids": sorted(trace_ids_seen),
        },
        "parse_coverage": 1.0,
        "redaction_count": redaction_total,
    }
    (out_dir / "meta.json").write_text(json.dumps(meta, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(meta, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
