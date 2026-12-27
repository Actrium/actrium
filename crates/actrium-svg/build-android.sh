#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
out="${ANDROID_MODULE:-$PWD/../../packages/actrium-platform/android}/src/main/jniLibs"
if [[ $# == 0 ]]; then set -- arm64-v8a x86_64; fi
targets=()
for abi in "$@"; do
    case "$abi" in
        arm64-v8a|x86_64) targets+=(-t "$abi") ;;
        *) echo "Unsupported SVG Android ABI: $abi" >&2; exit 1 ;;
    esac
done
cargo ndk -P 26 "${targets[@]}" -o "$out" build --locked --release --lib
