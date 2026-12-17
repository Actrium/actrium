#!/usr/bin/env bash
# Prints the shared Android versionCode for a commit.
#
# Snapshot builds and release-train builds share the same commit history, so the
# commit count gives both workflows one monotonic ordering. Add the previous
# hand-maintained versionCode as a baseline so existing developer installs can
# still update in place.
set -euo pipefail

readonly BASELINE_VERSION_CODE=12800

commit="${1:-HEAD}"
count="$(git rev-list --count "$commit")"
[[ "$count" =~ ^[1-9][0-9]*$ ]] || {
    echo "error: invalid commit count for ${commit}: ${count}" >&2
    exit 1
}
version_code=$((BASELINE_VERSION_CODE + count))
if (( version_code >= 2000000000 )); then
    echo "error: Android versionCode is too large for Google Play: ${version_code}" >&2
    exit 1
fi
printf '%s\n' "$version_code"
