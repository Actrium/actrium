#!/usr/bin/env bash
# Collect local Unix CLI logs and redacted config summary into a standard
# actr-net-triage diagnostic bundle.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
OUT_DIR=""
HYPER_DIR=""
CONFIG_FILE=""
SPANS_FILE=""
MAKE_ZIP=0
LOG_SPECS=()

usage() {
  cat <<'EOF'
Usage: collect_local.sh --out <bundle_dir> [options]

Options:
  --out <dir>            Output diagnostic bundle directory (required)
  --hyper-dir <dir>      Hyper data dir (auto-collects <dir>/logs/actr-*.log)
  --log <svc=path|path>  Explicit raw text log file (repeatable)
  --config <actr.toml>   Optional actr.toml to include as redacted summary
  --spans <spans.ndjson> Optional local spans.ndjson (M3+)
  --zip                  Also produce <bundle_dir>.zip
  -h, --help             Show this help
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out) OUT_DIR="$2"; shift 2 ;;
    --hyper-dir) HYPER_DIR="$2"; shift 2 ;;
    --log) LOG_SPECS+=("$2"); shift 2 ;;
    --config) CONFIG_FILE="$2"; shift 2 ;;
    --spans) SPANS_FILE="$2"; shift 2 ;;
    --zip) MAKE_ZIP=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

if [[ -z "$OUT_DIR" ]]; then
  echo "Error: --out is required" >&2
  usage >&2
  exit 2
fi

mkdir -p "$OUT_DIR/raw"

if [[ -n "$HYPER_DIR" && -d "$HYPER_DIR/logs" ]]; then
  while IFS= read -r -d '' f; do
    LOG_SPECS+=("$f")
  done < <(find "$HYPER_DIR/logs" -maxdepth 1 -name 'actr-*.log' -type f -print0)
fi

if [[ ${#LOG_SPECS[@]} -eq 0 ]]; then
  echo "Error: no log files found (pass --log <path> or --hyper-dir <dir>)" >&2
  exit 1
fi

PARSE_ARGS=()
for spec in "${LOG_SPECS[@]}"; do
  if [[ "$spec" == *=* && ! -f "$spec" ]]; then
    svc="${spec%%=*}"
    src="${spec#*=}"
  else
    src="$spec"
    svc="$(basename "$src" .log)"
  fi
  if [[ ! -f "$src" ]]; then
    echo "Error: log file not found: $src" >&2
    exit 1
  fi
  dest="$OUT_DIR/raw/$(basename "$src")"
  python3 -c '
import sys, pathlib
sys.path.insert(0, sys.argv[1])
from redact import redact_text
raw = pathlib.Path(sys.argv[2]).read_text(encoding="utf-8", errors="replace")
clean, _ = redact_text(raw)
pathlib.Path(sys.argv[3]).write_text(clean, encoding="utf-8")
' "$SCRIPT_DIR" "$src" "$dest"
  PARSE_ARGS+=(--input "${svc}=${dest}")
done

PARSE_STATS="$(python3 "$SCRIPT_DIR/parse_text_log.py" "${PARSE_ARGS[@]}" --output "$OUT_DIR/logs.ndjson")"

CONFIG_STATS='{"redaction_count":0}'
if [[ -n "$CONFIG_FILE" ]]; then
  if [[ ! -f "$CONFIG_FILE" ]]; then
    echo "Error: config file not found: $CONFIG_FILE" >&2
    exit 1
  fi
  CONFIG_STATS="$(python3 "$SCRIPT_DIR/redact.py" --redact-toml "$CONFIG_FILE" --output "$OUT_DIR/raw/config-redacted.json")"
fi

HAS_SPANS=0
SPANS_STATS='{"record_count":0,"redaction_count":0}'
if [[ -n "$SPANS_FILE" ]]; then
  if [[ ! -f "$SPANS_FILE" ]]; then
    echo "Error: spans file not found: $SPANS_FILE" >&2
    exit 1
  fi
  SPANS_STATS="$(python3 "$SCRIPT_DIR/redact.py" --redact-ndjson "$SPANS_FILE" --output "$OUT_DIR/spans.ndjson")"
  HAS_SPANS=1
fi

python3 -c '
import json, sys, datetime as dt, pathlib
out_dir = pathlib.Path(sys.argv[1])
stats = json.loads(sys.argv[2])
has_spans = bool(int(sys.argv[3]))
spans_stats = json.loads(sys.argv[4])
config_stats = json.loads(sys.argv[5])
meta = {
    "schema_version": "actr-net-triage/v1",
    "source": "local",
    "collected_at": dt.datetime.now(dt.timezone.utc).isoformat(),
    "endpoints": {"victoria_traces": "", "victoria_logs": ""},
    "counts": {
        "spans": spans_stats["record_count"] if has_spans else 0,
        "logs": stats["total_lines"],
    },
    "parse_stats": stats,
    "spans_stats": spans_stats,
    "config_stats": config_stats,
    "parse_coverage": stats["parse_coverage"],
    "redaction_count": (
        stats["redaction_count"]
        + spans_stats["redaction_count"]
        + config_stats["redaction_count"]
    ),
}
(out_dir / "meta.json").write_text(json.dumps(meta, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
print(json.dumps(meta, ensure_ascii=False, indent=2))
' "$OUT_DIR" "$PARSE_STATS" "$HAS_SPANS" "$SPANS_STATS" "$CONFIG_STATS"

if [[ "$MAKE_ZIP" -eq 1 ]]; then
  (cd "$(dirname "$OUT_DIR")" && zip -qr "$(basename "$OUT_DIR").zip" "$(basename "$OUT_DIR")")
  echo "Archive created: ${OUT_DIR}.zip" >&2
fi
