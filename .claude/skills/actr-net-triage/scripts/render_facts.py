#!/usr/bin/env python3
"""Render deterministic `facts.json`, terminal verdict card, and optional
Markdown report from a standard actr-net-triage diagnostic bundle.

The same bundle always produces byte-identical `facts.json`.
"""

from __future__ import annotations

import argparse
import json
import sys
import urllib.parse
from pathlib import Path
from typing import Any

from classify import classify
from parse_bundle import load_bundle
from timeline import build_timeline


def _build_deep_links(bundle: dict[str, Any], timeline: dict[str, Any]) -> dict[str, str]:
    endpoints = bundle.get("meta", {}).get("endpoints", {})
    vt = (endpoints.get("victoria_traces") or "").rstrip("/")
    vl = (endpoints.get("victoria_logs") or "").rstrip("/")
    query_meta = bundle.get("meta", {}).get("query", {})
    tid = query_meta.get("trace_id") or ""
    if not tid:
        ff = timeline.get("first_failed_stage")
        for st in timeline["stages"]:
            if ff and st["stage"] == ff and st["trace_ids"]:
                tid = st["trace_ids"][0]
                break
        if not tid:
            for st in reversed(timeline["stages"]):
                if st["trace_ids"]:
                    tid = st["trace_ids"][0]
                    break
        if not tid and bundle["traces"]:
            tid = bundle["traces"][0]["trace_id"]
    since = query_meta.get("since") or "1h"

    links: dict[str, str] = {}
    if vt and tid:
        q = urllib.parse.quote(f"trace_id:{tid}", safe="")
        links["victoria_traces"] = f"{vt}/select/vmui/#/?query={q}&g0.range_input={since}"
    if vl and tid:
        q = urllib.parse.quote(f"trace_id:{tid}", safe="")
        links["victoria_logs"] = f"{vl}/select/vmui/#/?query={q}&g0.range_input={since}"
    return links


def build_facts(bundle_dir: Path) -> dict[str, Any]:
    bundle = load_bundle(bundle_dir)
    timeline = build_timeline(bundle)
    verdict = classify(bundle, timeline)
    return {
        "schema_version": "actr-net-triage/facts/v1",
        "mode": bundle["mode"],
        "scope": timeline["scope"],
        "parse_coverage": bundle["parse_coverage"],
        "services": bundle["services"],
        "parties": bundle["parties"],
        "counts": {
            "spans": len(bundle["spans"]),
            "logs": len(bundle["logs"]),
            "traces": len(bundle["traces"]),
        },
        "first_failed_stage": timeline["first_failed_stage"],
        "stages": timeline["stages"],
        "verdict": verdict,
        "deep_links": _build_deep_links(bundle, timeline),
    }


def format_verdict_card(facts: dict[str, Any]) -> str:
    v = facts["verdict"]
    lines = [
        f"Verdict     {v['verdict']}",
        f"Mode        {facts['mode']} (scope={facts['scope']}, parse_coverage={facts['parse_coverage']:.0%})",
    ]
    if v["evidence"]:
        for idx, ev in enumerate(v["evidence"]):
            prefix = "Evidence    " if idx == 0 else "            "
            lines.append(f"{prefix}{ev['ref']}  {ev['summary']}")
    else:
        lines.append("Evidence    (insufficient evidence)")
    lines.append(f"Next Step   {v['next_step']}")
    lines.append(f"Confidence  {v['confidence']}")
    if facts["deep_links"]:
        for k, url in facts["deep_links"].items():
            lines.append(f"Deep Link   {k}: {url}")
    return "\n".join(lines)


def format_markdown_report(facts: dict[str, Any]) -> str:
    v = facts["verdict"]
    out = [
        "# Actrium Network Connectivity Triage Report",
        "",
        "## Verdict Card",
        "",
        "```text",
        format_verdict_card(facts),
        "```",
        "",
        "## 7-Stage Timeline",
        "",
        "| Stage | Status | Max Duration (ms) | network_path | Error | Spans / Logs |",
        "|---|---|---|---|---|---|",
    ]
    for st in facts["stages"]:
        err = " / ".join(x for x in (st["error_kind"], st["error_code"]) if x) or "-"
        out.append(
            f"| `{st['stage']}` | `{st['status']}` | {st['max_duration_ms']:.2f} | "
            f"{st['network_path'] or '-'} | {err} | {st['span_count']} / {st['log_count']} |"
        )
    out.extend(["", "## Evidence Excerpts", ""])
    if v["evidence"]:
        for ev in v["evidence"]:
            out.append(f"- `{ev['ref']}`: {ev['summary']}")
    else:
        out.append("- (insufficient evidence)")
    if facts["deep_links"]:
        out.extend(["", "## Observability Deep Links", ""])
        for k, url in facts["deep_links"].items():
            out.append(f"- **{k}**: {url}")
    return "\n".join(out) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description="Render deterministic facts.json and verdict card from a bundle")
    parser.add_argument("bundle_dir", help="Diagnostic bundle directory")
    parser.add_argument("--out", help="Output facts.json path (defaults to <bundle_dir>/facts.json)")
    parser.add_argument("--card", action="store_true", help="Print terminal verdict card to stdout")
    parser.add_argument("--markdown", help="Optional path to write Markdown report")
    args = parser.parse_args()

    bundle_dir = Path(args.bundle_dir)
    facts = build_facts(bundle_dir)

    out_path = Path(args.out) if args.out else (bundle_dir / "facts.json")
    out_path.write_text(json.dumps(facts, ensure_ascii=False, indent=2, sort_keys=True) + "\n", encoding="utf-8")

    if args.markdown:
        Path(args.markdown).write_text(format_markdown_report(facts), encoding="utf-8")

    if args.card:
        print(format_verdict_card(facts))
    else:
        print(json.dumps(facts, ensure_ascii=False, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
