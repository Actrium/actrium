#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
ANDROID_MODULE="${ANDROID_MODULE:-$REPO_ROOT/packages/actrium-platform/android}"
KOTLIN_DIR="$ANDROID_MODULE/src/main/kotlin"
JNI_LIBS_DIR="$ANDROID_MODULE/src/main/jniLibs"
UDL_FILE="src/actrium_vault.udl"

cd "$SCRIPT_DIR"

echo "==> Generating UniFFI Kotlin bindings for actrium-vault..."
mkdir -p "$KOTLIN_DIR"
cargo run --bin uniffi-bindgen generate "$UDL_FILE" --language kotlin --out-dir "$KOTLIN_DIR"

echo "==> Building Android native libraries for actrium-vault..."
mkdir -p "$JNI_LIBS_DIR"

# Optional positional args select ABIs (e.g. `./build-android.sh arm64-v8a`).
# No args = build all supported ABIs.
ABIS=("$@")
if [[ ${#ABIS[@]} -eq 0 ]]; then
    ABIS=(arm64-v8a x86_64)
fi
NDK_TARGET_ARGS=()
for abi in "${ABIS[@]}"; do
    case "$abi" in
        arm64-v8a|x86_64) NDK_TARGET_ARGS+=(-t "$abi") ;;
        *) echo "error: unsupported ABI: $abi (supported: arm64-v8a, x86_64)" >&2; exit 1 ;;
    esac
done

# The platform level must match the app's minSdk (30) so these artifacts share
# Cargo fingerprints with the Gradle-side Actr native build.
cargo ndk \
    -P 30 \
    "${NDK_TARGET_ARGS[@]}" \
    -o "$JNI_LIBS_DIR" \
    build --release

# The generated Kotlin loads the library through JNA as
# libuniffi_actrium_vault.so. Rename the Cargo output instead of keeping a copy
# so the APK does not ship the same library twice.
for abi in "${ABIS[@]}"; do
    src="$JNI_LIBS_DIR/$abi/libactrium_vault.so"
    dst="$JNI_LIBS_DIR/$abi/libuniffi_actrium_vault.so"
    if [[ -f "$src" ]]; then
        mv -f "$src" "$dst"
    elif [[ ! -f "$dst" ]]; then
        echo "error: missing $src" >&2
        exit 1
    fi
done

echo "==> Done!"
echo "  Kotlin: $KOTLIN_DIR/uniffi/actrium_vault/actrium_vault.kt"
echo "  JNI:    $JNI_LIBS_DIR/{${ABIS[*]// /,}}/libuniffi_actrium_vault.so"
