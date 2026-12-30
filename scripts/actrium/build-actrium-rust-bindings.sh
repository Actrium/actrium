#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

usage() {
    cat <<'USAGE'
Usage: scripts/actrium/build-actrium-rust-bindings.sh [runtime|apple|apple-macos|android|windows|all] [abi...]

Builds generated native bindings and local binary artifacts for Actrium Rust
client crates.

Targets:
  runtime  Generate TypeScript runtime contracts from actrium-core.
  apple    Build Apple XCFrameworks and Swift bindings.
  apple-macos  Build only the universal macOS XCFramework slices.
  android  Build ActriumCore/ActriumVault Kotlin bindings and JNI libraries.
  windows  Build the ActriumCore C ABI DLL used by the Windows WebView2 shell.
  all      Build runtime, apple, and android targets. This is the default.

For the android target, trailing arguments select Android ABIs
(e.g. `... android arm64-v8a`). No ABI arguments = all supported ABIs.
USAGE
}

target="${1:-all}"
if [[ $# -gt 0 ]]; then
    shift
fi
ANDROID_ABIS=("$@")

case "$target" in
    runtime|apple|apple-macos|android|windows|all)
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

build_runtime() {
    cargo run -p actrium-core --bin generate-ts-contracts -- \
        "$REPO_ROOT/packages/actrium/src/runtime-host/generated/actriumCoreContract.ts"
}

build_apple() {
    local mode="${1:-all}"
    if [[ "$(uname -s)" != "Darwin" ]]; then
        echo "Apple bindings require macOS with Xcode." >&2
        exit 1
    fi

    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    if [[ "$mode" == "all" ]]; then
        rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
    fi

    if [[ "$mode" == "macos" ]]; then
        "$REPO_ROOT/crates/actrium-core/build-xcframework.sh" --macos-only
        "$REPO_ROOT/crates/actrium-vault/build-xcframework.sh" --macos-only
    else
        "$REPO_ROOT/crates/actrium-core/build-xcframework.sh"
        "$REPO_ROOT/crates/actrium-vault/build-xcframework.sh"
    fi
}

build_android() {
    if ! command -v cargo-ndk >/dev/null 2>&1; then
        echo "cargo-ndk is required. Install it with: cargo install cargo-ndk" >&2
        exit 1
    fi

    cargo run -p actrium-core --bin generate-android-contracts -- \
        "$REPO_ROOT/android/android/app/src/main/java/io/actrium/app/generated/ActriumAndroidPersistenceContract.kt"
    "$REPO_ROOT/crates/actrium-core/build-android.sh" ${ANDROID_ABIS[@]+"${ANDROID_ABIS[@]}"}
    "$REPO_ROOT/crates/actrium-vault/build-android.sh" ${ANDROID_ABIS[@]+"${ANDROID_ABIS[@]}"}
    "$REPO_ROOT/crates/actrium-svg/build-android.sh" ${ANDROID_ABIS[@]+"${ANDROID_ABIS[@]}"}
}

build_windows() {
    case "$(uname -s 2>/dev/null || echo unknown)" in
        MINGW*|MSYS*|CYGWIN*)
            ;;
        *)
            if [[ "${OS:-}" != "Windows_NT" ]]; then
                echo "Windows native artifacts require a Windows Rust host." >&2
                exit 1
            fi
            ;;
    esac

    cargo build --locked -p actrium-core --release --features guest-storage-sqlcipher

    local source_dll="$REPO_ROOT/target/release/actrium_core.dll"
    local dest_dir="$REPO_ROOT/windows/native"

    if [[ ! -f "$source_dll" ]]; then
        echo "expected Windows DLL was not produced: $source_dll" >&2
        exit 1
    fi

    mkdir -p "$dest_dir"
    cp "$source_dll" "$dest_dir/actrium_core.dll"

    echo "==> Done!"
    echo "  DLL: ${dest_dir}/actrium_core.dll"
    echo "  C API header: ${REPO_ROOT}/crates/actrium-core/include/actrium_core.h"
}

case "$target" in
    runtime)
        build_runtime
        ;;
    apple)
        build_apple
        ;;
    apple-macos)
        build_apple macos
        ;;
    android)
        build_android
        ;;
    windows)
        build_windows
        ;;
    all)
        build_runtime
        build_apple
        build_android
        ;;
esac
