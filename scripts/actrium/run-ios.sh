#!/usr/bin/env bash
set -euo pipefail
umask 077

die() {
  printf '%s\n' "$*" >&2
  exit 1
}

usage() {
  cat <<'USAGE'
Usage: scripts/actrium/run-ios.sh [--init] [--simulator] [--udid ID]

Build, install and launch Actrium Debug on a connected iPhone or iPad.
Before first use, restore ActriumCore.xcframework or run crates/actrium-core/build-xcframework.sh.
--simulator       Prefer a booted iOS simulator, otherwise boot an available one.
--udid ID         Select a specific device or simulator in the chosen mode.
--init            Install runtime dependencies and iOS pods before building.
ACTR_METRO_HOST   Mac LAN address for the device (default: primary interface).
ACTR_METRO_PORT   Metro port (default: 8082).
ACTRIUM_LOG_ROOT  Directory for logs (default: /tmp).

Metro stays running for reloads. See the printed PID to stop it.
USAGE
}

sdk=iphoneos
slice=ios-arm64
init=0
udid=''
while (($#)); do
  case "$1" in
    --init) init=1 ;;
    --simulator) sdk=iphonesimulator; slice=ios-arm64_x86_64-simulator ;;
    --udid)
      [[ ${2:-} =~ ^[a-fA-F0-9-]+$ ]] || die "Expected a device ID after --udid."
      udid=$2
      shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "Unknown argument: $1. See --help." ;;
  esac
  shift
done

cd "$(dirname "$0")/../.."
root=$(pwd -P)
runtime="$root/packages/actrium"
port=${ACTR_METRO_PORT:-8082}
[[ $port =~ ^[1-9][0-9]{0,4}$ && $port -le 65535 ]] || die "Invalid ACTR_METRO_PORT."

list_targets() {
  if [[ $sdk == iphoneos ]]; then
    xcrun xcdevice list --timeout 5
  else
    xcrun simctl list devices available --json
  fi
}

minimum=$(awk '/IPHONEOS_DEPLOYMENT_TARGET =/ {sub(/;/,"",$3); print $3; exit}' ios/Actrium.xcodeproj/project.pbxproj)
[[ $minimum =~ ^[0-9]+\.[0-9]+$ ]] || die "Cannot determine the minimum iOS version."
target=$(list_targets | node -e '
  const data = JSON.parse(require("fs").readFileSync(0, "utf8"));
  const [sdk, id, minimum] = process.argv.slice(1);
  const supported = version => version.localeCompare(minimum, "en", {numeric:true}) >= 0;
  const simulator = sdk === "iphonesimulator";
  const devices = simulator
    ? Object.entries(data.devices).filter(([key]) => key.includes(".iOS-") &&
        supported(key.split(".iOS-")[1].replaceAll("-", ".")))
        .flatMap(([, list]) => list).filter(d => d.isAvailable)
        .sort((a, b) => Number(b.state === "Booted") - Number(a.state === "Booted"))
    : data.filter(d => d.platform === "com.apple.platform.iphoneos" && !d.simulator &&
        d.available && supported(d.operatingSystemVersion.split(" ")[0]));
  const key = simulator ? "udid" : "identifier";
  const match = id ? devices.find(d => d[key] === id) : devices[0];
  if (!match || (!simulator && !id && devices.length > 1)) {
    if (!devices.length) {
      console.error(simulator ? "Install an iOS " + minimum + "+ simulator runtime and create a simulator."
        : "Connect and unlock a trusted iPhone or iPad running iOS " + minimum + " or later.");
    } else {
      console.error("Select an available " + sdk + " target with --udid.");
    }
    for (const d of devices) console.error(d.name, d[key]);
    process.exit(1);
  }
  console.log(match[key]);
' "$sdk" "$udid" "$minimum")
printf 'Target: %s (%s)\n' "$target" "$sdk"

host=${ACTR_METRO_HOST:-}
if [[ -z $host && $sdk == iphoneos ]]; then
  interface=$(route -n get default | awk '/interface:/ {print $2}') || die "Set ACTR_METRO_HOST to the Mac LAN address."
  host=$(ipconfig getifaddr "$interface") || die "Set ACTR_METRO_HOST to the Mac LAN address."
fi
host=${host:-localhost}
[[ $host =~ ^[a-zA-Z0-9._-]+$ ]] || die "Use a hostname or IPv4 address for ACTR_METRO_HOST."

[[ -f crates/actrium-core/ActriumCore.xcframework/$slice/libactrium_core.a ]] ||
  die "Missing ActriumCore.xcframework slice: $slice. Restore the Apple artifacts or run crates/actrium-core/build-xcframework.sh from the repository root."
if ((init)); then
  ios/Scripts/ensure-actrium-runtime.sh
  corepack pnpm@9.15.9 --filter @actrium/runtime install --frozen-lockfile
  pod install --project-directory=ios
fi
[[ -f ios/Pods/Manifest.lock && -f ios/ActriumRuntime/node_modules/react-native/cli.js ]] ||
  die "Missing iOS dependencies. Run again with --init."

log_dir=$(mktemp -d "${ACTRIUM_LOG_ROOT:-/tmp}/actrium-ios.XXXXXX")
log_dir=$(cd "$log_dir" && pwd -P)
printf 'Actrium logs: %s\n' "$log_dir"
derived="$root/ios/build/DerivedData"
app="$derived/Build/Products/Debug-$sdk/Actrium.app"
signing=()
if [[ $sdk == iphoneos ]]; then
  signing=(-allowProvisioningUpdates)
else
  signing=(CODE_SIGN_IDENTITY=- CODE_SIGNING_REQUIRED=NO)
fi
if ! xcodebuild -workspace ios/Actrium.xcworkspace -scheme Actrium -configuration Debug \
    -destination "id=$target" -derivedDataPath "$derived" "${signing[@]}" build >"$log_dir/build.log" 2>&1; then
  tail -n 40 "$log_dir/build.log" >&2
  die "Build failed. See $log_dir/build.log"
fi
bundle=$(plutil -extract CFBundleIdentifier raw -o - "$app/Info.plist")

# Debug loads index-system.bundle from Metro, including on physical devices.
start_metro() {
  local status pid attempt
  for ((attempt=0; attempt<60; attempt++)); do
    if status=$(curl --noproxy '*' -sS --max-time 2 -i "http://$host:$port/status" 2>"$log_dir/metro-check.log"); then
      if ! grep -q 'packager-status:running' <<< "$status" ||
          ! tr -d '\r' <<< "$status" | grep -Fxi "X-React-Native-Project-Root: $runtime" >/dev/null; then
        die "Port $port is not serving this runtime. Set ACTR_METRO_PORT to a free port."
      fi
      return 0
    fi
    if ((attempt == 0)); then
      (cd "$runtime" && exec nohup node node_modules/react-native/cli.js start --host "$host" --port "$port") \
        </dev/null >"$log_dir/metro.log" 2>&1 &
      pid=$!
      printf 'Starting Metro at %s:%s (PID %s)\n' "$host" "$port" "$pid"
    fi
    kill -0 "$pid" 2>/dev/null || break
    sleep 1
  done
  die "Metro did not become ready. See $log_dir/metro.log and $log_dir/metro-check.log"
}

if [[ $sdk == iphonesimulator ]]; then
  xcrun simctl bootstatus "$target" -b
  open -a Simulator --args -CurrentDeviceUDID "$target"
  xcrun simctl install "$target" "$app"
  export SIMCTL_CHILD_ACTR_METRO_HOST="$host" SIMCTL_CHILD_ACTR_METRO_PORT="$port"
  launch=(simctl launch --terminate-running-process --console "$target" "$bundle")
else
  xcrun devicectl device install app --device "$target" "$app"
  export DEVICECTL_CHILD_ACTR_METRO_HOST="$host" DEVICECTL_CHILD_ACTR_METRO_PORT="$port"
  launch=(devicectl device process launch --device "$target" --terminate-existing --console "$bundle")
fi
start_metro
printf 'Launching Actrium. Press Ctrl+C to stop watching. App output: %s/app.log\n' "$log_dir"
# Both console tools forward signals to the app. Isolate them from terminal Ctrl+C.
node -e '
  const {spawn} = require("node:child_process");
  const fd = require("node:fs").openSync(process.argv[1], "w");
  const child = spawn("xcrun", process.argv.slice(2), {detached:true, stdio:["ignore", fd, fd]});
  child.on("exit", code => {
    if (code !== 0) console.error("App console exited with an error. See " + process.argv[1]);
    process.exitCode = code ?? 1;
  });
' "$log_dir/app.log" "${launch[@]}"
