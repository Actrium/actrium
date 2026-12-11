#!/usr/bin/env bash
set -euo pipefail
umask 077

die() {
  printf '%s\n' "$*" >&2
  exit 1
}

if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
  cat <<'USAGE'
Usage: scripts/actrium/run-macos.sh [--init]

Quit Actrium normally, rebuild and sign the macOS Debug app, and launch it.
The Xcode renderer build phase regenerates the RN bundle.

--init             Install runtime npm dependencies and CocoaPods before building.
IDENTITY_NAME       Signing identity. Defaults to the signed Debug app or the last successful identity.
ACTRIUM_LOG_ROOT   Directory for startup logs. Defaults to /tmp.

Press Ctrl+C to stop collecting logs. Actrium stays open.
USAGE
  exit 0
fi
initialize_dependencies=0
if [[ "${1:-}" == --init ]]; then
  initialize_dependencies=1
  shift
fi
[[ $# -eq 0 ]] || die "Usage: scripts/actrium/run-macos.sh [--init|--help]"

resolve_signing_identity() {
  local app="$1" identity_file="$2" identity="${IDENTITY_NAME:-}" signature identities
  if [[ -z "$identity" ]] && signature=$(codesign -dv --verbose=4 "$app" 2>&1); then
    identity=$(awk '/^Authority=(Apple Development|Developer ID Application):/ && !seen++ {
      sub(/^Authority=/, ""); print
    }' <<< "$signature")
  fi
  if [[ -z "$identity" && -f "$identity_file" ]]; then
    identity=$(<"$identity_file")
  fi
  [[ -n "$identity" && "$identity" != "-" ]] ||
    die "No previous Actrium signing identity is available. Set IDENTITY_NAME to the Apple Development or Developer ID identity previously used for Actrium."

  if [[ -n "${KEYCHAIN_PATH:-}" ]]; then
    identities=$(security find-identity -v -p codesigning "$KEYCHAIN_PATH")
  else
    identities=$(security find-identity -v -p codesigning)
  fi
  [[ "$identities" == *"\"$identity\""* ]] ||
    die "The Actrium signing identity is unavailable in the selected keychain."
  printf '%s\n' "$identity"
}

app_is_stopped() {
  local status=0
  pgrep -x Actrium >/dev/null || status=$?
  case "$status" in
    0) return 1 ;;
    1) return 0 ;;
    *) die "Could not check whether Actrium is running." ;;
  esac
}

quit_actrium() {
  local attempt
  if app_is_stopped; then return; fi
  swift -e '
    import AppKit
    for app in NSRunningApplication.runningApplications(withBundleIdentifier: "io.actrium.actro") {
        _ = app.terminate()
    }
  '
  for attempt in {1..20}; do
    if app_is_stopped; then return; fi
    sleep 1
  done
  die "Actrium did not quit normally. Close it before restarting."
}

wait_for_actrium() {
  local attempt
  for attempt in {1..10}; do
    if ! app_is_stopped; then return; fi
    sleep 1
  done
  die "Actrium did not start. Check $log_dir/stderr.log."
}

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
cd "$repo_root"
derived_data="$repo_root/macos/build/DerivedData"
app="$derived_data/Build/Products/Debug/Actrium.app"
generated_bundle="$repo_root/macos/Actrium/Resources/system.jsbundle"
app_bundle="$app/Contents/Helpers/ActriumRenderer.app/Contents/Resources/system.jsbundle"
identity_file="$repo_root/macos/build/actrium-signing-identity"
identity=$(resolve_signing_identity "$app" "$identity_file")

log_root=${ACTRIUM_LOG_ROOT:-/tmp}
mkdir -p "$log_root"
log_root=$(cd "$log_root" && pwd -P)
log_dir=$(mktemp -d "$log_root/actrium-front.XXXXXX")
printf 'Actrium logs: %s\n' "$log_dir"

if (( initialize_dependencies )); then
  printf 'Installing macOS runtime dependencies...\n'
  corepack pnpm@9.15.9 --filter @actrium/runtime install --frozen-lockfile
  pod install --project-directory=macos
fi

quit_actrium
printf 'Building and signing Actrium Debug...\n'
build_started="$log_dir/build.started"
: > "$build_started"
if ! IDENTITY_NAME="$identity" CONFIGURATION=Debug DERIVED_DATA_PATH="$derived_data" \
  npm run build:macos > "$log_dir/build.log" 2>&1; then
  tail -40 "$log_dir/build.log" >&2
  die "Actrium build failed. Full log: $log_dir/build.log"
fi
if [[ ! -x "$app/Contents/MacOS/Actrium" || ! "$generated_bundle" -nt "$build_started" || \
      ! "$app_bundle" -nt "$build_started" ]] || ! cmp -s "$generated_bundle" "$app_bundle"; then
  die "The Debug app does not contain the RN bundle from this build."
fi
codesign --verify --deep --strict "$app"
identity_tmp=$(mktemp "$identity_file.XXXXXX")
printf '%s\n' "$identity" > "$identity_tmp"
mv -f "$identity_tmp" "$identity_file"

: > "$log_dir/stdout.log"
: > "$log_dir/stderr.log"
log stream --style compact --level debug \
  --predicate 'subsystem == "io.actrium.actr" OR (subsystem == "io.actrium.actro" AND (eventMessage CONTAINS[c] "Realm Service" OR eventMessage CONTAINS[c] "DataStream"))' \
  > "$log_dir/unified.log" 2>&1 &
log_pid=$!
trap 'kill "$log_pid" 2>/dev/null || true' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

open -n --stdout "$log_dir/stdout.log" --stderr "$log_dir/stderr.log" \
  --env 'RUST_LOG=warn,actr_hyper::wire::relay=debug,actr_hyper::transport::wire_pool=debug,actr_hyper::actrium=debug,actr_hyper::lifecycle::hooks=info' \
  -a "$app"
wait_for_actrium
printf 'Actrium is running. Press Ctrl+C to stop collecting logs.\n'
wait "$log_pid"
