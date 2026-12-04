#!/usr/bin/env sh
set -eu

if ! command -v cygpath >/dev/null 2>&1; then
    printf '%s\n' 'Run this script from Git Bash on Windows.' >&2
    exit 1
fi

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
portable_dir=${1:-"$repo_root/target/actrium-win-todo-final"}
profile="$repo_root/target/windows-host-acceptance"
package="$profile/WindowsHost.actr"

if [ ! -f "$portable_dir/Actrium.exe" ]; then
    printf 'Actrium.exe is missing from %s. Pass the portable build directory as the first argument.\n' "$portable_dir" >&2
    exit 1
fi

if [ ! -f "$package" ] || [ ! -f "$profile/trusted-keys.json" ]; then
    printf 'The signed acceptance package or its trust configuration is missing from %s.\n' "$profile" >&2
    exit 1
fi

profile_windows=$(cygpath -aw "$profile")
package_windows=$(cygpath -aw "$package")
MSYS2_ARG_CONV_EXCL='*' exec "$portable_dir/Actrium.exe" --user-data-root "$profile_windows" --url "$package_windows"
