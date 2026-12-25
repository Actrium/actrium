#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat >&2 <<'EOF'
Usage: verify_ios_ipa.sh <artifact.ipa|Actrium.xcarchive> <app_version> <build_number> <signed:true|false> [team_id] [profile_name]
EOF
}

if [[ $# -lt 4 || $# -gt 6 ]]; then
  usage
  exit 1
fi

asset=$1
app_version=$2
build_number=$3
signed=$4
team_id=${5:-}
profile_name=${6:-}

if [[ ! "$app_version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "ERROR: Invalid app version: $app_version" >&2
  exit 1
fi
if [[ ! "$build_number" =~ ^[0-9]+$ ]]; then
  echo "ERROR: Invalid build number: $build_number" >&2
  exit 1
fi
if [[ "$signed" != true && "$signed" != false ]]; then
  echo "ERROR: signed must be true or false." >&2
  exit 1
fi

work_dir=$(mktemp -d "${TMPDIR:-/tmp}/verify-ios-ipa.XXXXXX")
trap 'rm -rf "$work_dir"' EXIT

if [[ "$signed" == true ]]; then
  if [[ ! -f "$asset" || "$asset" != *.ipa ]]; then
    echo "ERROR: Signed release asset is not an IPA file: $asset" >&2
    exit 1
  fi
  if [[ ! "$team_id" =~ ^[A-Z0-9]{10}$ ]]; then
    echo "ERROR: Signed IPA verification requires a valid Team ID." >&2
    exit 1
  fi
  if ! unzip -tq "$asset" >/dev/null; then
    echo "ERROR: IPA zip structure is invalid: $asset" >&2
    exit 1
  fi
  mkdir -p "$work_dir/extracted"
  ditto -x -k "$asset" "$work_dir/extracted"
  if [[ ! -d "$work_dir/extracted/Payload" ]]; then
    echo "ERROR: IPA is missing Payload directory." >&2
    exit 1
  fi
  shopt -s nullglob
  apps=("$work_dir/extracted"/Payload/*.app)
  shopt -u nullglob
  if (( ${#apps[@]} != 1 )); then
    echo "ERROR: Expected exactly one .app in Payload, found ${#apps[@]}." >&2
    exit 1
  fi
  app=${apps[0]}
  if [[ ! -f "$app/embedded.mobileprovision" ]]; then
    echo "ERROR: Signed IPA is missing embedded.mobileprovision." >&2
    exit 1
  fi
else
  if [[ ! -d "$asset" || "$asset" != *.xcarchive ]]; then
    echo "ERROR: Unsigned release asset is not an .xcarchive directory: $asset" >&2
    exit 1
  fi
  app="$asset/Products/Applications/Actrium.app"
fi

if [[ ! -d "$app" || ! -f "$app/Info.plist" ]]; then
  echo "ERROR: App bundle or Info.plist is missing in $asset" >&2
  exit 1
fi

plist="$app/Info.plist"
bundle_id=$(plutil -extract CFBundleIdentifier raw "$plist" 2>/dev/null || true)
actual_version=$(plutil -extract CFBundleShortVersionString raw "$plist" 2>/dev/null || true)
actual_build=$(plutil -extract CFBundleVersion raw "$plist" 2>/dev/null || true)
executable=$(plutil -extract CFBundleExecutable raw "$plist" 2>/dev/null || true)

if [[ "$bundle_id" != "io.actrium.ios" ]]; then
  echo "ERROR: Unexpected CFBundleIdentifier: ${bundle_id:-<missing>}" >&2
  exit 1
fi
if [[ "$actual_version" != "$app_version" ]]; then
  echo "ERROR: CFBundleShortVersionString ${actual_version:-<missing>} does not match $app_version" >&2
  exit 1
fi
if [[ "$actual_build" != "$build_number" ]]; then
  echo "ERROR: CFBundleVersion ${actual_build:-<missing>} does not match $build_number" >&2
  exit 1
fi
if [[ -z "$executable" || ! -f "$app/$executable" ]]; then
  echo "ERROR: App executable is missing." >&2
  exit 1
fi
if [[ ! -s "$app/runtime.jsbundle" ]]; then
  echo "ERROR: runtime.jsbundle is missing or empty." >&2
  exit 1
fi

archs=$(lipo -archs "$app/$executable" 2>/dev/null || true)
if [[ " $archs " != *" arm64 "* ]]; then
  echo "ERROR: App executable lacks an arm64 slice (found: ${archs:-none})." >&2
  exit 1
fi

if [[ "$signed" == true ]]; then
  codesign --verify --deep --strict "$app"
  codesign --verify --strict \
    -R "=anchor apple generic and identifier \"io.actrium.ios\" and certificate leaf[subject.OU] = \"$team_id\"" \
    "$app"

  signature_info=$(codesign -dvvv "$app" 2>&1)
  grep -Fxq "Identifier=io.actrium.ios" <<< "$signature_info"
  grep -Fxq "TeamIdentifier=$team_id" <<< "$signature_info"
  if ! grep -Eq '^Authority=Apple Distribution: .+' <<< "$signature_info"; then
    echo "ERROR: App is not signed with an Apple Distribution identity." >&2
    exit 1
  fi

  entitlements_path="$work_dir/signed-entitlements.plist"
  codesign -d --entitlements :- "$app" > "$entitlements_path" 2>/dev/null

  python3 - "$entitlements_path" "$app/embedded.mobileprovision" "$app" "$team_id" "$profile_name" <<'PY'
import plistlib
import subprocess
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path

entitlements_path, profile_path, app_path, team_id, expected_name = sys.argv[1:6]
entitlements = plistlib.loads(Path(entitlements_path).read_bytes())
if entitlements.get("get-task-allow") is not False:
    sys.exit("ERROR: Signed app must have get-task-allow=false")

profile = plistlib.loads(
    subprocess.check_output(["security", "cms", "-D", "-i", profile_path])
)
if profile.get("TeamIdentifier") != [team_id]:
    sys.exit("ERROR: Embedded profile belongs to a different team")
if "iOS" not in profile.get("Platform", []):
    sys.exit("ERROR: Embedded profile is not an iOS profile")
if expected_name and profile.get("Name") != expected_name:
    sys.exit(f"ERROR: Embedded profile name {profile.get('Name')} does not match {expected_name}")
expires = profile.get("ExpirationDate")
now = datetime.now(timezone.utc).replace(tzinfo=None)
if not isinstance(expires, datetime) or expires <= now:
    sys.exit("ERROR: Embedded profile is expired")

allowed = profile.get("Entitlements", {})
if allowed.get("get-task-allow") is not False:
    sys.exit("ERROR: Embedded profile is not a distribution profile")
if "ProvisionedDevices" in profile or profile.get("ProvisionsAllDevices") is True:
    sys.exit("ERROR: Expected an App Store profile, not Ad Hoc or Enterprise")
app_id = allowed.get("application-identifier")
prefix, _, profile_bundle = app_id.partition(".") if isinstance(app_id, str) else ("", "", "")
if (
    profile_bundle != "io.actrium.ios"
    or prefix != team_id
    or prefix not in profile.get("ApplicationIdentifierPrefix", [])
):
    sys.exit("ERROR: Embedded profile does not authorize io.actrium.ios")
for key in ("com.apple.developer.applesignin", "com.apple.developer.associated-domains"):
    if key in entitlements:
        if key not in allowed:
            sys.exit(f"ERROR: Embedded profile does not authorize {key}")
        if key == "com.apple.developer.associated-domains":
            allowed_domains = allowed[key]
            if allowed_domains != "*" and "*" not in allowed_domains and not set(entitlements[key]).issubset(allowed_domains):
                sys.exit("ERROR: Embedded profile does not authorize the signed associated domains")

with tempfile.TemporaryDirectory() as cert_dir:
    cert_prefix = Path(cert_dir) / "signer"
    subprocess.run(["codesign", "-d", f"--extract-certificates={cert_prefix}", app_path], check=True)
    leaf = cert_prefix.with_name(cert_prefix.name + "0").read_bytes()
    if leaf not in profile.get("DeveloperCertificates", []):
        sys.exit("ERROR: Embedded profile does not authorize the signing certificate")
PY
  (
    cd "$(dirname "$asset")"
    asset_name=$(basename "$asset")
    shasum -a 256 "$asset_name" > "$asset_name.sha256"
    shasum -a 256 -c "$asset_name.sha256" >/dev/null
  )
  echo "Verified signed iOS IPA: $asset ($app_version ($build_number), archs: $archs)"
else
  echo "Verified unsigned iOS archive: $asset ($app_version ($build_number), archs: $archs)"
fi
