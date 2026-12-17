#!/usr/bin/env bash
# Prints the shared Android versionCode for a commit.
#
# Snapshot builds and release-train builds share the same commit history, so the
# commit count gives both workflows one monotonic ordering. Per-workflow run
# numbers would let a snapshot overtake a later official release.
set -euo pipefail

commit="${1:-HEAD}"
count="$(git rev-list --count "$commit")"
[[ "$count" =~ ^[1-9][0-9]*$ ]] || {
    echo "error: invalid commit count for ${commit}: ${count}" >&2
    exit 1
}
if (( count >= 2000000000 )); then
    echo "error: Android versionCode is too large for Google Play: ${count}" >&2
    exit 1
fi
printf '%s\n' "$count"
