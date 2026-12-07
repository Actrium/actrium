#!/usr/bin/env sh
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
portable_dir=${1:-"$repo_root/target/actrium-portable-start-ime-detach"}

if [ ! -f "$portable_dir/Actrium.exe" ]; then
    printf 'Actrium.exe is missing from %s. Pass the portable build directory as the first argument.\n' "$portable_dir" >&2
    exit 1
fi

exec "$portable_dir/Actrium.exe"
