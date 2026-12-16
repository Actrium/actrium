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

OUT_DIR="${OUT_DIR%/}"
if [[ -e "$OUT_DIR" ]]; then
  if [[ ! -d "$OUT_DIR" ]]; then
    echo "Error: output path '$OUT_DIR' exists and is not a directory" >&2
    exit 1
  fi
  if [[ -n "$(ls -A "$OUT_DIR")" ]]; then
    echo "Error: output directory '$OUT_DIR' already exists and is not empty; choose a fresh --out directory to avoid overwriting existing files" >&2
    exit 1
  fi
fi

PARENT_DIR="$(dirname "$OUT_DIR")"
BUNDLE_NAME="$(basename "$OUT_DIR")"
mkdir -p "$PARENT_DIR"

# Stage the current capture in a fresh temporary directory so stale files from
# previous runs never leak into the bundle or ZIP archive.
STAGE_ROOT="$(mktemp -d "${PARENT_DIR}/.actr-triage-stage.XXXXXX")"
trap 'rm -rf "$STAGE_ROOT"' EXIT
STAGE_DIR="$STAGE_ROOT/$BUNDLE_NAME"
mkdir -p "$STAGE_DIR/raw"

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
LOG_INDEX=0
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
  LOG_INDEX=$((LOG_INDEX + 1))
  safe_svc="$(printf '%s' "$svc" | tr -cs 'A-Za-z0-9._-' '_')"
  dest="$STAGE_DIR/raw/$(printf '%02d-%s-%s' "$LOG_INDEX" "$safe_svc" "$(basename "$src")")"
  python3 -c '
import sys, pathlib
sys.path.insert(0, sys.argv[1])
from redact import redact_log_text
raw = pathlib.Path(sys.argv[2]).read_text(encoding="utf-8", errors="replace")
clean, _ = redact_log_text(raw)
pathlib.Path(sys.argv[3]).write_text(clean, encoding="utf-8")
' "$SCRIPT_DIR" "$src" "$dest"
  PARSE_ARGS+=(--input "${svc}=${dest}")
done

PARSE_STATS="$(python3 "$SCRIPT_DIR/parse_text_log.py" "${PARSE_ARGS[@]}" --output "$STAGE_DIR/logs.ndjson")"

CONFIG_STATS='{"redaction_count":0}'
if [[ -n "$CONFIG_FILE" ]]; then
  if [[ ! -f "$CONFIG_FILE" ]]; then
    echo "Error: config file not found: $CONFIG_FILE" >&2
    exit 1
  fi
  CONFIG_STATS="$(python3 "$SCRIPT_DIR/redact.py" --redact-toml "$CONFIG_FILE" --output "$STAGE_DIR/raw/config-redacted.json")"
fi

HAS_SPANS=0
SPANS_STATS='{"record_count":0,"redaction_count":0}'
if [[ -n "$SPANS_FILE" ]]; then
  if [[ ! -f "$SPANS_FILE" ]]; then
    echo "Error: spans file not found: $SPANS_FILE" >&2
    exit 1
  fi
  SPANS_STATS="$(python3 "$SCRIPT_DIR/redact.py" --redact-ndjson "$SPANS_FILE" --output "$STAGE_DIR/spans.ndjson")"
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
' "$STAGE_DIR" "$PARSE_STATS" "$HAS_SPANS" "$SPANS_STATS" "$CONFIG_STATS"

if [[ "$MAKE_ZIP" -eq 1 ]]; then
  (cd "$STAGE_ROOT" && zip -qr "${BUNDLE_NAME}.zip" "$BUNDLE_NAME")
  mv -f "$STAGE_ROOT/${BUNDLE_NAME}.zip" "${OUT_DIR}.zip"
  echo "Archive created: ${OUT_DIR}.zip" >&2
fi

if [[ -d "$OUT_DIR" ]]; then
  rmdir "$OUT_DIR"
fi
mv "$STAGE_DIR" "$OUT_DIR"
