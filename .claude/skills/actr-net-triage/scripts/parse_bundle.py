#!/usr/bin/env python3
"""Load a standard actr-net-triage diagnostic bundle, preserve 1-based evidence
line numbers, build trace trees, and correlate tri-party logs.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any


def _load_ndjson(path: Path, filename: str) -> list[dict[str, Any]]:
    if not path.exists():
        return []
    records: list[dict[str, Any]] = []
    with path.open("r", encoding="utf-8", errors="replace") as fh:
        for line_no, raw in enumerate(fh, start=1):
            raw = raw.strip()
            if not raw:
                continue
            obj = json.loads(raw)
            obj["_ref"] = f"{filename}:{line_no}"
            obj["_line"] = line_no
            records.append(obj)
    return records


def _classify_party(service_name: str) -> str:
    low = (service_name or "").lower()
    if "loran" in low:
        return "loran"
    if "caller" in low or "front" in low or "client" in low or "actrium" in low:
        return "client"
    if "service" in low:
        return "service"
    return "unknown"


def load_bundle(bundle_dir: Path) -> dict[str, Any]:
    meta_path = bundle_dir / "meta.json"
    meta: dict[str, Any] = {}
    if meta_path.exists():
        meta = json.loads(meta_path.read_text(encoding="utf-8"))

    spans = _load_ndjson(bundle_dir / "spans.ndjson", "spans.ndjson")
    logs = _load_ndjson(bundle_dir / "logs.ndjson", "logs.ndjson")

    mode = "spans+logs" if spans else "text_only_degraded"

    # Build trace trees
    traces: dict[str, dict[str, Any]] = {}
    for s in spans:
        tid = s.get("trace_id") or ""
        if not tid:
            continue
        t = traces.setdefault(
            tid,
            {
                "trace_id": tid,
                "services": set(),
                "parties": set(),
                "spans": [],
                "logs": [],
            },
        )
        svc = s.get("service", "")
        t["services"].add(svc)
        t["parties"].add(_classify_party(svc))
        t["spans"].append(s)

    unlinked_logs: list[dict[str, Any]] = []
    for l in logs:
        tid = l.get("trace_id") or ""
        if tid and tid in traces:
            traces[tid]["logs"].append(l)
            traces[tid]["services"].add(l.get("service", ""))
            traces[tid]["parties"].add(_classify_party(l.get("service", "")))
        else:
            unlinked_logs.append(l)

    # Convert sets to sorted lists for deterministic JSON serialization
    trace_list = []
    for tid in sorted(traces):
        t = traces[tid]
        t["services"] = sorted(x for x in t["services"] if x)
        t["parties"] = sorted(t["parties"])
        trace_list.append(t)

    services = sorted(
        {
            *(s.get("service", "") for s in spans if s.get("service")),
            *(l.get("service", "") for l in logs if l.get("service")),
        }
    )
    parties = sorted({_classify_party(svc) for svc in services})

    parse_coverage = meta.get("parse_coverage")
    if parse_coverage is None:
        if logs:
            unparsed = sum(1 for l in logs if l.get("attrs", {}).get("unparsed"))
            parse_coverage = round((len(logs) - unparsed) / len(logs), 4)
        else:
            parse_coverage = 1.0 if spans else 0.0

    return {
        "bundle_dir": str(bundle_dir),
        "meta": meta,
        "mode": mode,
        "services": services,
        "parties": parties,
        "spans": spans,
        "logs": logs,
        "traces": trace_list,
        "unlinked_logs": unlinked_logs,
        "parse_coverage": parse_coverage,
    }


if __name__ == "__main__":
    import sys

    if len(sys.argv) != 2:
        print("Usage: parse_bundle.py <bundle_dir>", file=sys.stderr)
        sys.exit(2)
    b = load_bundle(Path(sys.argv[1]))
    summary = {
        "mode": b["mode"],
        "services": b["services"],
        "parties": b["parties"],
        "span_count": len(b["spans"]),
        "log_count": len(b["logs"]),
        "trace_count": len(b["traces"]),
        "parse_coverage": b["parse_coverage"],
    }
    print(json.dumps(summary, ensure_ascii=False, indent=2))
