# Actrium for macOS

This directory contains the native macOS browser host, its view service,
shared IPC sources, Xcode projects, and platform-specific tests.

Shared React Native runtime code lives in `../packages/actrium`; Keel lives in
`../packages/keel`; shared Apple packages live in
`../packages/actrium-platform/apple`. The Xcode project and bundle scripts
reference those monorepo paths directly.

From the repository root, compile an unsigned debug build for verification:

```sh
npm run verify:macos
```

For an interactive build, use a fixed signing identity and a macOS Host
provisioning profile that matches the Host bundle identifier and authorizes
the signing certificate. Keep the same provisioned application identifier
across rebuilds so the Host can read the key from its private Keychain group.

```sh
IDENTITY_NAME="Apple Development: Your Name (TEAMID)" \
APP_PROVISIONING_PROFILE=/absolute/path/to/Actrium.provisionprofile \
  npm run build:macos
```

The local build and DMG packager both use `scripts/sign-app.sh` to sign nested
libraries and frameworks, the renderer helper, and the main app. The script
checks the Host profile against the bundle identifier and signing certificate,
and runs `codesign --verify --deep --strict`. Set `KEYCHAIN_PATH` to select the
keychain containing the signing identity. Distribution builds use secure
timestamps.

`verify:macos` only checks compilation. To open a Front and access local
storage, launch the App built with `build:macos`. An existing Realm credential
may require one-time authorization when switching from an ad hoc build.

CI Gate selects the macOS Host checks for changes under `macos/` and the
shared build entry points. `bash macos/scripts/test-host.sh` runs the native
focus/blur/resize regression and signs disposable nested bundle fixtures.
These checks do not read Realm private keys or require signing certificates.

Runtime bundles can be generated independently with
`npm run bundle:macos:system`.

The macOS renderer includes the Guest `Supramark` component. The bundled
JavaScript uses the `@goaskaway` npm packages, and CocoaPods links the macOS
parser dylib and native selection metrics shipped in those packages. Guest SVG
and Supramark share the runtime's pinned `react-native-svg` dependency.
Mermaid, D2, and PlantUML use their published macOS native adapters. Guest PlantUML supports
plain participant and class declarations, relationships, and message labels
(for example, `Alice -> Bob: Hello`). Other PlantUML syntax is shown as
source because the native engine can access host files during rendering. The renderer bundle includes the adapters' license
texts and notices.

Guest diagram images are filtered before display. Closed diagram fences render
as soon as they arrive. For a final message with an unclosed fence, pass
`sourceState="complete"` to the Guest `Supramark` component.

From the repository root, install the runtime packages before installing Pods.

```sh
pnpm --filter @actrium/runtime install --frozen-lockfile
(cd macos && pod install)
npm run verify:macos
```

## Package a DMG

`scripts/package-dmg.sh` builds a Release app and packages it into a DMG.
Without signing credentials it produces an unsigned DMG:

```sh
# From the repository root
npm run package:macos:dmg -- --unsigned
```

To sign and notarize, provide a Developer ID identity, its Host provisioning
profile, and notarization credentials (see `scripts/package-dmg.sh --help`):

```sh
IDENTITY_NAME="Developer ID Application: Example (TEAMID)" \
APP_PROVISIONING_PROFILE=/absolute/path/to/Actrium.provisionprofile \
USER_NAME="apple-id@example.com" \
TEAM_ID="TEAMID" \
ACCOUNT_PASSWORD="app-specific-password" \
  macos/scripts/package-dmg.sh
```

Artifacts are written to `macos/dist/` (`Actrium_<tag>.dmg`).

### Publish a snapshot from a fork

Sync the fork's `main` and configure Apple signing and notarization in the
repository. Set the Actions secrets `MACOS_SIGNING_P12_BASE64`,
`MACOS_SIGNING_P12_PASSWORD`, `MACOS_HOST_PROFILE_BASE64`,
`MACOS_NOTARY_APPLE_ID`, and `MACOS_NOTARY_APP_PASSWORD`, and the variables
`MACOS_SIGNING_IDENTITY` and `MACOS_NOTARY_TEAM_ID`.

Select **Release Actrium macOS → Run workflow** on `main`. With `publish`
enabled, the workflow uploads the signed and notarized Apple Silicon DMG and
its SHA-256 file to this repository's Releases. Disable `publish` to save the
same signed and notarized output as an Actions artifact for installation
testing. Downloads require macOS 26.1 or newer.

For workspace version `0.10.7`, the first snapshot is `0.10.7-alpha.1`.
Each new commit gets the next numeric suffix for that version. Rebuilding a
previously tagged commit reuses its tag and replaces only its two assets.
Snapshots are prereleases and never marked Latest. On failure, rerun all jobs.
Build metadata is updated in a marked block in the snapshot release notes.
New snapshots stay in draft until both assets are uploaded. Rerunning a failed
upload resumes the snapshot draft.

For stable releases from `main`, Release Train builds the signed and notarized
DMG from the release tag and attaches it and its SHA-256 file to the existing
`vX.Y.Z` Release. A Release Train dry run saves an unsigned DMG and checksum as
an Actions artifact for build verification. The release report includes the
macOS result.
