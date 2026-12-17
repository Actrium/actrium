#!/usr/bin/env bash
# Verifies a packaged Actrium Android release APK.
#
# Checks the package identity/version reported by aapt, the native libraries and
# ASR assets required at runtime, the two React Native libraries that must have
# been merged into libreactnative.so, and the release signature (or the absence
# of a signature for validation builds).
#
# Usage:
#   verify_android_apk.sh <apk> --version-name <X.Y.Z> --version-code <N> \
#     (--signed | --unsigned) --package <applicationId> \
#     [--expected-signer-sha256 <hex>]
set -euo pipefail

usage() {
    cat <<'USAGE'
Usage: verify_android_apk.sh <apk> --version-name <X.Y.Z> --version-code <N> (--signed|--unsigned) --package <id> [--expected-signer-sha256 <hex>]
USAGE
}

apk=""
version_name=""
version_code=""
expect_signed=false
expect_unsigned=false
package_id=""
expected_signer_sha256=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --version-name)
            version_name="${2:-}"
            shift 2
            ;;
        --version-code)
            version_code="${2:-}"
            shift 2
            ;;
        --package)
            package_id="${2:-}"
            shift 2
            ;;
        --expected-signer-sha256)
            expected_signer_sha256="${2:-}"
            shift 2
            ;;
        --signed)
            expect_signed=true
            shift
            ;;
        --unsigned)
            expect_unsigned=true
            shift
            ;;
        -h|--help|help)
            usage
            exit 0
            ;;
        -*)
            echo "error: unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
        *)
            if [[ -n "$apk" ]]; then
                echo "error: unexpected argument: $1" >&2
                usage >&2
                exit 2
            fi
            apk="$1"
            shift
            ;;
    esac
done

if [[ -z "$apk" || ! -f "$apk" ]]; then
    echo "error: APK not found: ${apk:-<missing>}" >&2
    exit 1
fi
if [[ -z "$version_name" || -z "$version_code" || -z "$package_id" ]]; then
    echo "error: --version-name, --version-code and --package are required" >&2
    exit 2
fi
if [[ "$expect_signed" == "$expect_unsigned" ]]; then
    echo "error: pass exactly one of --signed or --unsigned" >&2
    exit 2
fi

sdk_root="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}"
if [[ -z "$sdk_root" ]]; then
    echo "error: ANDROID_SDK_ROOT or ANDROID_HOME must point at the Android SDK" >&2
    exit 1
fi
build_tools="$(
    find "$sdk_root/build-tools" -mindepth 1 -maxdepth 1 -type d 2>/dev/null |
        sort -V | tail -n 1
)"
aapt="$build_tools/aapt"
apksigner="$build_tools/apksigner"
if [[ ! -x "$aapt" || ! -x "$apksigner" ]]; then
    echo "error: aapt/apksigner not found under ${sdk_root}/build-tools" >&2
    exit 1
fi

badging="$("$aapt" dump badging "$apk")"
actual_package="$(sed -n "s/^package: name='\([^']*\)'.*/\1/p" <<<"$badging")"
actual_version_code="$(sed -n "s/^package: .*versionCode='\([^']*\)'.*/\1/p" <<<"$badging")"
actual_version_name="$(sed -n "s/^package: .*versionName='\([^']*\)'.*/\1/p" <<<"$badging")"

if [[ "$actual_package" != "$package_id" ]]; then
    echo "error: package id is '$actual_package', expected '$package_id'" >&2
    exit 1
fi
if [[ "$actual_version_code" != "$version_code" ]]; then
    echo "error: versionCode is $actual_version_code, expected $version_code" >&2
    exit 1
fi
if [[ "$actual_version_name" != "$version_name" ]]; then
    echo "error: versionName is '$actual_version_name', expected '$version_name'" >&2
    exit 1
fi
if grep -Fxq "application-debuggable" <<<"$badging"; then
    echo "error: release APK is debuggable" >&2
    exit 1
fi

entries="$(
    python3 - "$apk" <<'PY'
import sys
import zipfile

with zipfile.ZipFile(sys.argv[1]) as archive:
    for name in archive.namelist():
        print(name)
PY
)"

require_entry() {
    if ! grep -Fxq "$1" <<<"$entries"; then
        echo "error: APK is missing required entry: $1" >&2
        exit 1
    fi
}

forbid_entry() {
    if grep -Fxq "$1" <<<"$entries"; then
        echo "error: APK contains $1, which must be merged into libreactnative.so" >&2
        exit 1
    fi
}

require_entry "assets/index.android.bundle"
require_entry "lib/arm64-v8a/libactr.so"
require_entry "lib/arm64-v8a/libactrium_core.so"
require_entry "lib/arm64-v8a/libactrium_vault.so"
require_entry "lib/arm64-v8a/libkeelsandbox.so"
require_entry "lib/arm64-v8a/libreactnative.so"
require_entry "lib/arm64-v8a/libhermes.so"
require_entry "lib/arm64-v8a/libfbjni.so"
require_entry "lib/arm64-v8a/libjsi.so"
require_entry "assets/model/asr/en/am/final.mdl"
require_entry "assets/model/asr/zh/am/final.mdl"

forbid_entry "lib/arm64-v8a/libreact_featureflagsjni.so"
forbid_entry "lib/arm64-v8a/librninstance.so"

has_apk_signing_block() {
    python3 - "$1" <<'PY'
import struct
import sys

with open(sys.argv[1], "rb") as apk:
    data = apk.read()
eocd = data.rfind(b"PK\x05\x06", max(0, len(data) - 65557))
if eocd < 0:
    sys.exit(2)
central_directory = struct.unpack_from("<I", data, eocd + 16)[0]
if central_directory < 16:
    sys.exit(2)
sys.exit(0 if data[central_directory - 16:central_directory] == b"APK Sig Block 42" else 1)
PY
}

if [[ "$expect_signed" == true ]]; then
    if ! "$apksigner" verify --verbose --min-sdk-version 30 "$apk" >/dev/null; then
        echo "error: release APK is not correctly signed" >&2
        exit 1
    fi
    signer_sha="$("$apksigner" verify --print-certs "$apk" |
        sed -n 's/^Signer #1 certificate SHA-256 digest: //p' |
        head -n1 | tr -d '[:space:]:' | tr 'A-F' 'a-f')"
    if [[ -z "$signer_sha" ]]; then
        echo "error: could not read the signer certificate" >&2
        exit 1
    fi
    if [[ -n "$expected_signer_sha256" ]]; then
        expected_sha="$(
            printf '%s' "$expected_signer_sha256" | tr -d '[:space:]:' | tr 'A-F' 'a-f'
        )"
        if [[ "$signer_sha" != "$expected_sha" ]]; then
            echo "error: signer certificate mismatch: ${signer_sha} != ${expected_sha}" >&2
            exit 1
        fi
    fi
    echo "Signer: ${signer_sha}"
else
    set +e
    verify_output="$("$apksigner" verify --verbose --print-certs "$apk" 2>&1)"
    verify_status=$?
    set -e
    if [[ "$verify_status" -eq 0 ]]; then
        echo "error: validation build unexpectedly carries a release signature" >&2
        exit 1
    fi
    # A damaged signature is not the same thing as an unsigned APK. Check for
    # signing data before treating a nonzero apksigner exit as "unsigned".
    if grep -q 'Signer #1 certificate' <<<"$verify_output" ||
        grep -Eiq '^META-INF/.*\.(RSA|DSA|EC)$' <<<"$entries" ||
        has_apk_signing_block "$apk"; then
        echo "error: release APK carries signing data but does not verify" >&2
        printf '%s\n' "$verify_output" >&2
        exit 1
    fi
    if ! grep -q 'DOES NOT VERIFY' <<<"$verify_output"; then
        echo "error: apksigner failed to inspect the APK" >&2
        printf '%s\n' "$verify_output" >&2
        exit 1
    fi
fi

echo "Verified ${apk}"
echo "  package: ${actual_package}"
echo "  versionName: ${actual_version_name}"
echo "  versionCode: ${actual_version_code}"
echo "  signature: $(if [[ "$expect_signed" == true ]]; then echo signed; else echo unsigned; fi)"
