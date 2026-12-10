#!/bin/bash
#
# install-supramark-ios-local.sh
#
# TEMPORARY local-only bridge for iOS Supramark rendering. Supramark's source
# supports iOS, but the published @goaskaway npm packages (0.1.0-rc.5) ship no
# iOS binaries: the d2/mermaid/plantuml podspecs are macOS-only and markdown's
# ios/Frameworks is empty. Until upstream publishes iOS frameworks (supramark
# issue #235), this script stages a local supramark checkout's built
# .xcframework slices plus its iOS-capable podspecs into the installed npm
# packages, so `pod install` can link them.
#
# Re-run it after every `pnpm install` / `npm install`. It only writes into
# node_modules; the supramark checkout is treated as read-only.
#
# Usage:
#   ios/Scripts/install-supramark-ios-local.sh
#   SUPRAMARK_SOURCE=/path/to/supramark ios/Scripts/install-supramark-ios-local.sh
#
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
SUPRAMARK_SOURCE="${SUPRAMARK_SOURCE:-$(cd "$REPO_ROOT/.." && pwd)/supramark}"
NODE_MODULES="$REPO_ROOT/packages/actrium/node_modules/@goaskaway"
# Written once every package is staged. Both ios/Podfile and metro.config.js
# gate iOS Supramark support on this marker, so a plain npm/pnpm install
# without staging keeps building and rendering exactly as before.
STAGING_MARKER="$REPO_ROOT/packages/actrium/node_modules/.supramark-ios-staged"
rm -f "$STAGING_MARKER"

if [ ! -d "$SUPRAMARK_SOURCE/crates" ]; then
  echo "ERROR: supramark source not found at: $SUPRAMARK_SOURCE" >&2
  echo "       Set SUPRAMARK_SOURCE to a supramark checkout with built ios/Frameworks." >&2
  exit 1
fi

# npm package name | supramark workspace path | podspec basename | xcframework basename
packages=(
  "supramark-markdown-native-rn|crates/supramark-markdown/packages/react-native|SupramarkMarkdownNative|SupramarkMarkdown.xcframework"
  "supramark-d2-native-rn|crates/d2-little/packages/react-native|SupramarkD2Native|SupramarkD2.xcframework"
  "supramark-mermaid-native-rn|crates/mermaid-little/packages/react-native|SupramarkMermaidNative|SupramarkMermaid.xcframework"
  "supramark-plantuml-native-rn|crates/plantuml-little/packages/react-native|SupramarkPlantumlNative|SupramarkPlantuml.xcframework"
  "graphviz-anywhere-rn|crates/graphviz-anywhere/packages/react-native|GraphvizNative|GraphvizApi.xcframework"
)

staged_count=0
for entry in "${packages[@]}"; do
  IFS='|' read -r npm_name source_rel podspec framework <<< "$entry"
  npm_dir="$NODE_MODULES/$npm_name"
  source_dir="$SUPRAMARK_SOURCE/$source_rel"

  if [ ! -d "$npm_dir" ]; then
    echo "SKIP $npm_name: installed package not found at $npm_dir" >&2
    continue
  fi
  if [ ! -f "$source_dir/$podspec.podspec" ]; then
    echo "ERROR: $source_dir/$podspec.podspec not found" >&2
    exit 1
  fi

  mkdir -p "$npm_dir/ios/Frameworks"

  if [ ! -d "$source_dir/ios/Frameworks/$framework" ]; then
    echo "ERROR: $source_dir/ios/Frameworks/$framework not built." >&2
    echo "       Build the iOS xcframeworks in the supramark checkout first." >&2
    exit 1
  fi

  rm -rf "$npm_dir/ios/Frameworks/$framework"
  cp -R "$source_dir/ios/Frameworks/$framework" "$npm_dir/ios/Frameworks/$framework"

  # The published podspec for d2/mermaid/plantuml is macOS-only, and the
  # graphviz one references Graphviz.xcframework while the build emits
  # GraphvizApi.xcframework. The source podspecs match the staged binaries.
  cp "$source_dir/$podspec.podspec" "$npm_dir/$podspec.podspec"

  echo "staged $framework -> node_modules/@goaskaway/$npm_name"
  staged_count=$((staged_count + 1))
done

if [ "$staged_count" -ne "${#packages[@]}" ]; then
  echo "ERROR: only $staged_count of ${#packages[@]} packages staged; iOS Supramark stays disabled." >&2
  exit 1
fi

# The marker doubles as a manifest of the staged artifacts: one sha256 line
# per staged podspec (shasum's "<hash>  <path>" format) plus one "D  <path>"
# line per staged xcframework, all relative to node_modules/@goaskaway. Both
# gates (ios/Podfile and metro.config.js) re-verify every line on each use,
# so a later pnpm install that replaces or removes a staged package disables
# iOS Supramark again even though the marker file itself survives.
# Publish atomically: the redirection would otherwise create a partial
# manifest before a failing checksum aborts the script, and that incomplete
# marker would pass the gates with entries missing. Write to a temporary
# file and rename only after every entry has been written successfully.
STAGING_MANIFEST_TMP="$STAGING_MARKER.tmp"
trap 'rm -f "$STAGING_MANIFEST_TMP"' EXIT
{
  for entry in "${packages[@]}"; do
    IFS='|' read -r npm_name _ podspec framework <<< "$entry"
    (cd "$NODE_MODULES" && shasum -a 256 "$npm_name/$podspec.podspec")
    printf 'D  %s\n' "$npm_name/ios/Frameworks/$framework"
  done
} > "$STAGING_MANIFEST_TMP"
mv "$STAGING_MANIFEST_TMP" "$STAGING_MARKER"
echo "Supramark iOS frameworks staged. Next: cd ios && pod install"
