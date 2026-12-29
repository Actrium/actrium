#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
cd "$repo_root"

# Load release-train helpers without executing the script entrypoint.
test_dir=$(mktemp -d)
script_under_test="$test_dir/release-train.sh"
sed '/^main "\$@"$/d' scripts/actr/release-train.sh >"$script_under_test"
source "$script_under_test"
trap 'rm -rf "$test_dir"' EXIT

PACKAGE_SYNC_GITHUB_TOKEN="test-token"
PACKAGE_SYNC_OWNER="Actrium"

curl() {
  cat <<'JSON'
{
  "workflow_runs": [
    {
      "id": 26830046367,
      "created_at": "2026-06-02T15:27:49Z"
    }
  ]
}
JSON
}

run_id=$(find_package_sync_run_id \
  "actr-swift-package-sync" \
  "release.yml" \
  "2026-06-02T15:19:29Z")

if [[ "$run_id" != "26830046367" ]]; then
  printf 'expected run id 26830046367, got %s\n' "${run_id:-<empty>}" >&2
  exit 1
fi

payload_file="$test_dir/payload.json"
export PAYLOAD_FILE="$payload_file"
curl() {
  local previous="" arg
  for arg in "$@"; do
    if [[ "$previous" == "-d" ]]; then
      printf '%s' "$arg" >"$PAYLOAD_FILE"
      return 0
    fi
    previous=$arg
  done
}

VERSION="0.4.18"
RELEASE_SHA="abc123"
FINAL_TAG="v0.4.18"
MAINTENANCE_RELEASE=true
RELEASE_BRANCH="release-0.4"
dispatch_package_sync_workflow "actr-swift-package-sync" "release.yml" >/dev/null

python3 - "$payload_file" <<'PY'
from __future__ import annotations

import json
import sys

payload = json.load(open(sys.argv[1], encoding="utf-8"))
assert payload["ref"] == "main"
assert payload["inputs"]["version"] == "0.4.18"
assert payload["inputs"]["source_tag"] == "v0.4.18"
assert payload["inputs"]["target_branch"] == "release-0.4"
PY

# Use a real release tag and context. Only replace the external workflow calls.
git init --quiet "$test_dir/checkout"
cd "$test_dir/checkout"
git -c user.name="Release Test" -c user.email=release-test@example.com \
  commit --quiet --no-gpg-sign --allow-empty -m 'Release commit'
git tag "$FINAL_TAG"
set_release_sha
REPORT_DIR="$test_dir/reports"
dispatch_package_sync_workflow() {
  printf '%s\n' "$*" >>"$test_dir/dispatches"
  printf '2026-06-02T15:19:29Z\n'
}
wait_for_package_sync_workflow() { printf 'mock-run-url\n'; }

check_sdk_stage() (
  local sdk=$1 context_dry_run=$2 expected_mode=$3
  shift 3
  DRY_RUN="$context_dry_run" write_context >/dev/null
  parse_args --version "$VERSION" --stage "publish-$sdk" "$@"
  STATE_FILE=$(stage_state_file "$STAGE")
  : >"$STATE_FILE"
  : >"$test_dir/dispatches"
  run_release_train

  if [[ "$expected_mode" == dry-run ]]; then
    if [[ -s "$test_dir/dispatches" ]]; then
      printf '%s dispatched a workflow during a dry run\n' "$STAGE" >&2
      exit 1
    fi
    grep -Fq $'\tsuccess\tdry_run_validated\t' "$STATE_FILE"
  else
    [[ "$(cat "$test_dir/dispatches")" == "actr-$sdk-package-sync release.yml" ]]
    grep -Fq $'\tsuccess\tmock-run-url\t' "$STATE_FILE"
  fi
)

for sdk in swift kotlin; do
  [[ " ${REPORT_STAGES[*]} " != *" publish-$sdk "* ]]
  check_sdk_stage "$sdk" false dry-run --dry-run
  check_sdk_stage "$sdk" true dry-run
  check_sdk_stage "$sdk" false publish
done
