#!/bin/bash
# Keep the Rust runtime private to this framework. Other diagram libraries
# in the application can be built with different Rust toolchains.
set -euo pipefail
cd "$(dirname "$0")/../.."
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
name=ActriumSvgCore
framework="$BUILT_PRODUCTS_DIR/ActriumSvg/$name.framework"
mkdir -p "$framework"
case "$PLATFORM_NAME" in
  macosx) sdk=macosx; platform=MacOSX; minimum="$MACOSX_DEPLOYMENT_TARGET" ;;
  iphoneos) sdk=iphoneos; platform=iPhoneOS; minimum="$IPHONEOS_DEPLOYMENT_TARGET" ;;
  iphonesimulator) sdk=iphonesimulator; platform=iPhoneSimulator; minimum="$IPHONEOS_DEPLOYMENT_TARGET" ;;
  *) echo "Unsupported SVG platform: $PLATFORM_NAME" >&2; exit 1 ;;
esac
binary="$name"
resources="$framework"
if [[ "$PLATFORM_NAME" == macosx ]]; then
  binary="Versions/A/$name"
  resources="$framework/Versions/A/Resources"
  mkdir -p "$resources"
  ln -sfn A "$framework/Versions/Current"
  ln -sfn "Versions/Current/$name" "$framework/$name"
  ln -sfn Versions/Current/Resources "$framework/Resources"
fi
binaries=()
for arch in $ARCHS; do
  case "$PLATFORM_NAME:$arch" in
    macosx:arm64) target=aarch64-apple-darwin ;;
    macosx:x86_64) target=x86_64-apple-darwin ;;
    iphoneos:arm64) target=aarch64-apple-ios ;;
    iphonesimulator:arm64) target=aarch64-apple-ios-sim ;;
    iphonesimulator:x86_64) target=x86_64-apple-ios ;;
    *) echo "Unsupported SVG architecture: $arch" >&2; exit 1 ;;
  esac
  # Cargo builds its own host tools. Do not leak Xcode's target SDK into them.
  env -u SDKROOT -u CC -u CXX -u CFLAGS -u LDFLAGS -u RUSTFLAGS \
    cargo rustc --locked --release --lib -p actrium-svg --target "$target" --crate-type cdylib -- \
    -C "link-arg=-Wl,-install_name,@rpath/$name.framework/$binary"
  binaries+=("$CARGO_TARGET_DIR/$target/release/libactrium_svg.dylib")
done
xcrun --sdk "$sdk" lipo -create "${binaries[@]}" -output "$framework/$binary"
cat > "$resources/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>io.actrium.svg-core</string>
<key>CFBundleName</key><string>$name</string>
<key>CFBundleExecutable</key><string>$name</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>1.0</string>
<key>CFBundlePackageType</key><string>FMWK</string>
<key>CFBundleSupportedPlatforms</key><array><string>$platform</string></array>
<key>MinimumOSVersion</key><string>$minimum</string>
</dict></plist>
PLIST
dest="$TARGET_BUILD_DIR/$FRAMEWORKS_FOLDER_PATH/$name.framework"
mkdir -p "$dest"
ditto "$framework" "$dest"
if [[ "${CODE_SIGNING_ALLOWED:-YES}" != NO ]]; then
  read -r -a flags <<< "${OTHER_CODE_SIGN_FLAGS:-}"
  /usr/bin/codesign --force --sign "${EXPANDED_CODE_SIGN_IDENTITY:--}" \
    ${flags[@]+"${flags[@]}"} "$dest"
fi
