#!/usr/bin/env python3
"""Parse local plain-text Actr/Loran logs into redacted normalized logs.ndjson.

Supports `tracing_subscriber::fmt` output (with or without ANSI escape codes)
and reports parse coverage so downstream triage knows whether evidence is complete.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from typing import Any

from redact import redact_log_line, redact_pem_blocks

_ANSI_RE = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")

# Example:
# 2026-12-15T08:59:26.108552Z  INFO RuntimeContext.call_raw{actr_id=...}: actr_hyper::context: crates/actr-hyper/src/context.rs:434: message key=val
_FMT_LINE_RE = re.compile(
    r"^(?P<ts>\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2}))\s+"
    r"(?P<level>TRACE|DEBUG|INFO|WARN|ERROR)\s+"
    r"(?:(?P<spans>(?:[A-Za-z0-9_.-]+(?:\{[^}]*\})?:)+)\s+)?"
    r"(?P<target>[A-Za-z0-9_.:-]+):\s+"
    r"(?:(?P<file>[A-Za-z0-9_./-]+\.rs:\d+):\s+)?"
    r"(?P<msg>.*)$"
)

_KV_RE = re.compile(r'([A-Za-z0-9_.-]+)=("[^"]*"|\S+)')


def strip_ansi(line: str) -> str:
    return _ANSI_RE.sub("", line)


def _extract_kv(text: str) -> dict[str, str]:
    out: dict[str, str] = {}
    for k, v in _KV_RE.findall(text):
        out[k] = v.strip('"')
    return out


def parse_line(raw_line: str, service: str, source_file: str, line_no: int) -> tuple[dict[str, Any], bool, int]:
    clean = strip_ansi(raw_line.rstrip("\r\n"))
    redacted, redactions = redact_log_line(clean)
    m = _FMT_LINE_RE.match(redacted)
    if not m:
        return (
            {
                "_time": "",
                "service": service,
                "level": "UNKNOWN",
                "scope": "",
                "trace_id": "",
                "span_id": "",
                "msg": redacted,
                "attrs": {"source_file": source_file, "source_line": line_no, "unparsed": True},
            },
            False,
            redactions,
        )

    spans_raw = m.group("spans") or ""
    msg = m.group("msg") or ""
    attrs: dict[str, Any] = {"source_file": source_file, "source_line": line_no}
    if m.group("file"):
        attrs["code.location"] = m.group("file")
    if spans_raw:
        attrs["span_context"] = spans_raw.rstrip(":")
        attrs.update(_extract_kv(spans_raw))
    attrs.update(_extract_kv(msg))

    return (
        {
            "_time": m.group("ts"),
            "service": service,
            "level": m.group("level"),
            "scope": m.group("target"),
            "trace_id": attrs.get("trace_id", ""),
            "span_id": attrs.get("span_id", ""),
            "msg": msg,
            "attrs": attrs,
        },
        True,
        redactions,
    )


def parse_files(
    inputs: list[tuple[Path, str]], output_path: Path
) -> dict[str, Any]:
    total_non_empty = 0
    parsed = 0
    unparsed = 0
    redactions = 0

    output_path.parent.mkdir(parents=True, exist_ok=True)
    with output_path.open("w", encoding="utf-8") as out:
        for path, service in inputs:
            raw_text = path.read_text(encoding="utf-8", errors="replace")
            without_pem, pem_redactions = redact_pem_blocks(raw_text)
            redactions += pem_redactions
            for line_no, line in enumerate(without_pem.splitlines(), start=1):
                if not line.strip():
                    continue
                total_non_empty += 1
                rec, ok, r_cnt = parse_line(line, service, path.name, line_no)
                redactions += r_cnt
                if ok:
                    parsed += 1
                else:
                    unparsed += 1
                out.write(json.dumps(rec, ensure_ascii=False) + "\n")

    coverage = round(parsed / total_non_empty, 4) if total_non_empty else 0.0
    return {
        "total_lines": total_non_empty,
        "parsed_lines": parsed,
        "unparsed_lines": unparsed,
        "parse_coverage": coverage,
        "redaction_count": redactions,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Parse local text logs to redacted logs.ndjson")
    parser.add_argument(
        "--input",
        action="append",
        required=True,
        help="Input log file, optionally formatted as SERVICE=PATH (default service: file stem)",
    )
    parser.add_argument("--output", required=True, help="Output logs.ndjson path")
    args = parser.parse_args()

    inputs: list[tuple[Path, str]] = []
    for spec in args.input:
        if "=" in spec and not Path(spec).exists():
            svc, p = spec.split("=", 1)
            inputs.append((Path(p), svc))
        else:
            p = Path(spec)
            inputs.append((p, p.stem))

    stats = parse_files(inputs, Path(args.output))
    print(json.dumps(stats, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
