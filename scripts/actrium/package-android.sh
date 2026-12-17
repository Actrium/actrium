#!/usr/bin/env bash
# Builds the Actrium Android release APK and stages a named asset with its
# checksum under dist/android/ (gitignored).
#
# Usage:
#   scripts/actrium/package-android.sh [--unsigned]
#
# Environment:
#   TAG                  asset name tag (default: v<workspace version>)
#   APP_VERSION          versionName baked into the APK (default: workspace base version)
#   ANDROID_VERSION_CODE versionCode baked into the APK (default: shared commit
#                        count above the 12800 baseline; 12801 outside git)
#   KEYSTORE_PATH        release keystore; with KEYSTORE_PASSWORD, KEY_ALIAS and
#   KEYSTORE_PASSWORD    KEY_PASSWORD the release build is signed. Without them the
#   KEY_ALIAS            build produces app-release-unsigned.apk, which is what a
#   KEY_PASSWORD         validation-only (publish=false) CI run uploads.
#
# The Rust JNI libraries and generated Kotlin bindings must already exist:
#   scripts/actrium/build-actrium-rust-bindings.sh android arm64-v8a
set -euo pipefail

usage() {
    cat <<'USAGE'
Usage: scripts/actrium/package-android.sh [--unsigned]

Builds :app:assembleRelease, copies the APK to
dist/android/Actrium_<TAG>_android-arm64[_unsigned].apk and writes its .sha256.
--unsigned forces an unsigned release build even when signing variables are set.
USAGE
}

unsigned=false
case "${1:-}" in
    "")
        ;;
    --unsigned)
        unsigned=true
        ;;
    -h|--help|help)
        usage
        exit 0
        ;;
    *)
        usage >&2
        exit 2
        ;;
esac

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

if [[ -z "${APP_VERSION:-}" || -z "${TAG:-}" ]]; then
    workspace_version="$(
        python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])'
    )"
    base_version="${workspace_version%%-*}"
    APP_VERSION="${APP_VERSION:-$base_version}"
    TAG="${TAG:-v$base_version}"
fi

if [[ -z "${ANDROID_VERSION_CODE:-}" ]]; then
    # CI passes the shared commit-count code; local builds use the same rule.
    ANDROID_VERSION_CODE="$(
        bash "$repo_root/scripts/actrium/android-version-code.sh" HEAD 2>/dev/null || echo 12801
    )"
fi
[[ "$ANDROID_VERSION_CODE" =~ ^[0-9]+$ ]] || {
    echo "error: ANDROID_VERSION_CODE must be numeric: $ANDROID_VERSION_CODE" >&2
    exit 1
}

gradle_args=(
    :app:assembleRelease
    --no-daemon
    --console=plain
    --stacktrace
    "-PactriumVersionName=${APP_VERSION}"
    "-PactriumVersionCode=${ANDROID_VERSION_CODE}"
)
if [[ "$unsigned" == true ]]; then
    gradle_args+=("-PactriumUnsignedRelease=true")
fi

echo "==> Building Actrium Android release APK (versionName=${APP_VERSION}, versionCode=${ANDROID_VERSION_CODE})"
(cd android/android && ./gradlew "${gradle_args[@]}")

apk_dir="android/android/app/build/outputs/apk/release"
if [[ "$unsigned" == true ]]; then
    apk="$apk_dir/app-release-unsigned.apk"
else
    apk="$apk_dir/app-release.apk"
fi

if [[ ! -f "$apk" ]]; then
    echo "error: expected release APK was not produced: $apk" >&2
    if [[ "$unsigned" == false && -f "$apk_dir/app-release-unsigned.apk" ]]; then
        echo "error: the release keystore is not configured; set KEYSTORE_PATH, KEYSTORE_PASSWORD, KEY_ALIAS and KEY_PASSWORD as environment variables or in android/android/local.properties" >&2
    fi
    ls -la "$apk_dir" >&2 || true
    exit 1
fi

dist="$repo_root/dist/android"
mkdir -p "$dist"

suffix=""
if [[ "$unsigned" == true ]]; then
    suffix="_unsigned"
fi
asset="Actrium_${TAG}_android-arm64${suffix}.apk"
cp "$apk" "$dist/$asset"

(
    cd "$dist"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$asset" >"$asset.sha256"
    else
        shasum -a 256 "$asset" >"$asset.sha256"
    fi
)

if [[ -n "${GITHUB_ENV:-}" ]]; then
    printf 'ANDROID_APK_ASSET=%s\n' "$asset" >>"$GITHUB_ENV"
fi

echo ""
echo "==> Android APK packaged"
echo "  asset: $dist/$asset"
echo "  sha256: $(cut -d' ' -f1 "$dist/$asset.sha256")"
