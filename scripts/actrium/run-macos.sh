#!/usr/bin/env bash
set -euo pipefail
umask 077

die() {
  printf '%s\n' "$*" >&2
  exit 1
}

print_usage() {
  cat <<'USAGE'
Usage: scripts/actrium/run-macos.sh [--init] [--manual-sign]

Quit Actrium normally, rebuild and sign the macOS Debug app, and launch it.
The Xcode renderer build phase regenerates the RN bundle.

--init             Install runtime npm dependencies and CocoaPods before building.
--manual-sign      Force manual signing via macos/scripts/build-app.sh using IDENTITY_NAME
                   (instead of Xcode automatic signing).
IDENTITY_NAME      Used only with --manual-sign or when APP_PROVISIONING_PROFILE and
                   RENDERER_PROVISIONING_PROFILE are both set. By default, run-macos.sh
                   uses Xcode automatic signing so local Development provisioning profiles
                   and keychain-access-groups stay intact.
ACTRIUM_LOG_ROOT   Directory for startup logs. Defaults to /tmp.

Press Ctrl+C to stop collecting logs. Actrium stays open.
USAGE
}

initialize_dependencies=0
manual_sign=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --init) initialize_dependencies=1 ;;
    --manual-sign) manual_sign=1 ;;
    -h|--help)
      print_usage
      exit 0
      ;;
    *) die "Usage: scripts/actrium/run-macos.sh [--init] [--manual-sign] [--help]" ;;
  esac
  shift
done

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
    identities=$(security find-identity -v -p codesigning "$KEYCHAIN_PATH") ||
      die "Could not query signing identities in KEYCHAIN_PATH: $KEYCHAIN_PATH"
  else
    identities=$(security find-identity -v -p codesigning) ||
      die "Could not query signing identities in the default keychain search list."
  fi
  [[ "$identities" == *"\"$identity\""* ]] ||
    die "The Actrium signing identity is unavailable in the selected keychain."
  printf '%s\n' "$identity"
}

quit_actrium() {
  swift "$repo_root/scripts/actrium/macos-app-instance.swift" quit io.actrium.macos
}

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
cd "$repo_root"
derived_data="$repo_root/macos/build/DerivedData"
app="$derived_data/Build/Products/Debug/Actrium.app"
generated_bundle="$repo_root/macos/Actrium/Resources/system.jsbundle"
app_bundle="$app/Contents/Helpers/ActriumRenderer.app/Contents/Resources/system.jsbundle"
identity_file="$repo_root/macos/build/actrium-signing-identity"
identity=""
if (( manual_sign )) || [[ -n "${APP_PROVISIONING_PROFILE:-}" && -n "${RENDERER_PROVISIONING_PROFILE:-}" ]]; then
  identity=$(resolve_signing_identity "$app" "$identity_file")
fi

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
build_started="$log_dir/build.started"
: > "$build_started"
if [[ -n "$identity" ]]; then
  printf 'Building and manually signing Actrium Debug (%s)...\n' "$identity"
  if ! IDENTITY_NAME="$identity" CONFIGURATION=Debug DERIVED_DATA_PATH="$derived_data" \
    npm run build:macos > "$log_dir/build.log" 2>&1; then
    tail -40 "$log_dir/build.log" >&2
    die "Actrium build failed. Full log: $log_dir/build.log"
  fi
else
  printf 'Building Actrium Debug with Xcode automatic signing...\n'
  if ! node "$repo_root/packages/actrium/scripts/patch-react-native-macos.js" > "$log_dir/build.log" 2>&1; then
    tail -40 "$log_dir/build.log" >&2
    die "React Native macOS patch failed. Full log: $log_dir/build.log"
  fi
  if ! "$repo_root/scripts/actrium/filter-xcodebuild-output.sh" xcodebuild \
    -workspace "$repo_root/macos/Actrium.xcworkspace" \
    -scheme Actrium \
    -configuration Debug \
    -destination "platform=macOS,arch=$(uname -m)" \
    -derivedDataPath "$derived_data" \
    -allowProvisioningUpdates \
    build >> "$log_dir/build.log" 2>&1; then
    tail -40 "$log_dir/build.log" >&2
    die "Actrium build failed. Full log: $log_dir/build.log (if no local Development provisioning profile is available, retry with --manual-sign and IDENTITY_NAME)"
  fi
fi
if [[ ! -x "$app/Contents/MacOS/Actrium" || ! "$generated_bundle" -nt "$build_started" || \
      ! "$app_bundle" -nt "$build_started" ]] || ! cmp -s "$generated_bundle" "$app_bundle"; then
  die "The Debug app does not contain the RN bundle from this build."
fi
codesign --verify --deep --strict "$app"
if [[ -n "$identity" ]]; then
  identity_tmp=$(mktemp "$identity_file.XXXXXX")
  printf '%s\n' "$identity" > "$identity_tmp"
  mv -f "$identity_tmp" "$identity_file"
fi

: > "$log_dir/stdout.log"
: > "$log_dir/stderr.log"
log stream --style compact --level debug \
  --predicate 'subsystem == "io.actrium.actr" OR (subsystem == "io.actrium.macos" AND (eventMessage CONTAINS[c] "Realm Service" OR eventMessage CONTAINS[c] "DataStream"))' \
  > "$log_dir/unified.log" 2>&1 &
log_pid=$!
trap 'kill "$log_pid" 2>/dev/null || true' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

quit_actrium
open --stdout "$log_dir/stdout.log" --stderr "$log_dir/stderr.log" \
  --env 'RUST_LOG=warn,actr_hyper::wire::relay=debug,actr_hyper::transport::wire_pool=debug,actr_hyper::actrium=debug,actr_hyper::lifecycle::hooks=info' \
  -a "$app"
swift "$repo_root/scripts/actrium/macos-app-instance.swift" wait "$app" ||
  die "Could not confirm startup of $app. Check $log_dir/stderr.log."
kill -0 "$log_pid" 2>/dev/null || die "Log collection stopped during startup. Check $log_dir/unified.log."
printf 'Actrium is running. Press Ctrl+C to stop collecting logs.\n'
wait "$log_pid" || die "Log collection failed. Check $log_dir/unified.log."
