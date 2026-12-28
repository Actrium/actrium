#!/usr/bin/env bash
set -euo pipefail
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
project_root="$(cd "$script_dir/.." && pwd)"
if [ -f "$project_root/.xcode.env" ]; then
    source "$project_root/.xcode.env"
fi
if [ -f "$project_root/.xcode.env.local" ]; then
    source "$project_root/.xcode.env.local"
fi
runtime="${ACTRIUM_RUNTIME_PATH:-$project_root/../packages/actrium}"
output="$1"
mkdir -p "$(dirname "$output")"
"${NODE_BINARY:-node}" "$runtime/scripts/generate-host-capability-catalog.cjs" --macos > "$output"
