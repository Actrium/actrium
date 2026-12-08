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

For an interactive build that uses Realm credentials, keep a fixed signing
identity across rebuilds:

```sh
IDENTITY_NAME="Apple Development: Your Name (TEAMID)" npm run build:macos
```

The local build and DMG packager both use `scripts/sign-app.sh`: nested
libraries and frameworks, the renderer helper, then the main app. Both process
entitlement files are preserved, and signing must pass
`codesign --verify --deep --strict`. `KEYCHAIN_PATH` can select the keychain
containing the signing identity. Local builds disable secure timestamps;
distribution builds retain them.

`verify:macos` only checks compilation. Opening its unsigned build can cause
repeated Realm Keychain prompts after recompilation: ad hoc code identities
are tied to a single binary. The signed build command rejects missing or ad
hoc identities rather than silently producing an interactive unsigned app.
Changing from an old ad hoc build to a signed build can still require one-time
authorization of the existing Realm credential.

Guest local storage uses SQLCipher and a per-profile key in the macOS login
Keychain. Keep the Host's signing identity stable so macOS grants the rebuilt
app access to the existing key. A different signing identity may require
Keychain authorization.

If the key is missing or Keychain is unavailable, Guest storage reports an
error and preserves the encrypted database. Restoring access to the original
key lets the Host reopen it.

### Upgrading from plaintext Guest storage

If you upgrade from the public macOS `0.10.7-alpha.1` snapshot or a later
preview build that used plaintext Guest storage, Guest apps start with an empty
`guest-storage-encrypted.sqlite`. Values saved through `host:local-storage`
in the earlier build are inaccessible to Guest apps in the upgraded build.
The old database files remain on disk. The reset applies to Guest application
data. Publisher trust uses its existing `guest-local-storage.sqlite` store.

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

To sign and notarize, provide a Developer ID identity, notarization credentials,
and separate Developer ID provisioning profiles for the Host and Renderer. Give
each App ID access to the shared App Group declared in both targets' entitlement
files. Use profiles for the same Developer ID signing team as the certificate.

```sh
IDENTITY_NAME="Developer ID Application: Example (TEAMID)" \
APP_PROVISIONING_PROFILE="/path/to/Actrium.provisionprofile" \
RENDERER_PROVISIONING_PROFILE="/path/to/ActriumRenderer.provisionprofile" \
USER_NAME="apple-id@example.com" \
TEAM_ID="TEAMID" \
ACCOUNT_PASSWORD="app-specific-password" \
  macos/scripts/package-dmg.sh
```

Artifacts are written to `macos/dist/` (`Actrium_<tag>.dmg`).

### Publish a snapshot from a fork

Sync the fork's `main`, enable Actions, then select **Release Actrium macOS →
Run workflow** on `main`. The workflow builds the selected commit from scratch
and uploads the Developer ID-signed, notarized Apple Silicon DMG and its
SHA-256 file to **this repository's Releases**. Downloads require macOS 26.1
or newer. For an artifact-only validation run of the signed DMG, set
`publish` to `false`.

Configure these Actions secrets in the release repository.

- Signing certificate and password in `MACOS_SIGNING_P12_BASE64` and
  `MACOS_SIGNING_P12_PASSWORD`.
- Base64-encoded Developer ID profiles in `MACOS_HOST_PROFILE_BASE64` and
  `MACOS_RENDERER_PROFILE_BASE64`.
- Notarization credentials in `MACOS_NOTARY_APPLE_ID` and
  `MACOS_NOTARY_APP_PASSWORD`.

Set the Actions variables `MACOS_SIGNING_IDENTITY` to the full Developer ID Application
identity and `MACOS_NOTARY_TEAM_ID` to the corresponding Apple Team ID. Keep
the same signing team and existing Host bundle identifier across releases so
the updated Host can read the existing Guest storage key.

To attach a DMG to an existing stable GitHub Release, enter its tag (for
example, `v0.11.0`) in the manual workflow. The build uses the commit referenced
by that tag.

For a Developer ID-signed DMG without notarization, enable `skip_notary` in
the manual workflow. Configure the signing certificate, both profiles, and the
signing identity and Team ID. The notarization credentials are optional in
this mode. The workflow verifies the mounted Host and Renderer signatures and
profiles, then names the asset with an `_unnotarized` suffix. macOS may prompt
the recipient to allow the app in Privacy & Security on first launch.

For workspace version `0.10.7`, the first snapshot is `0.10.7-alpha.1`.
Each new commit gets the next numeric suffix for that version. Rebuilding a
previously tagged commit reuses its tag and replaces the matching DMG and checksum.
Snapshots are prereleases and never marked Latest. On failure, rerun all jobs.
Build metadata is updated in a marked block in the snapshot release notes.
New snapshots stay in draft until both assets are uploaded. Rerunning a failed
upload resumes the snapshot draft.

### Verify an unsigned preview

Use `unsigned_preview=true` and `publish=false` in the manual macOS workflow to
build an `_unsigned.dmg` and checksum as an Actions artifact. Set `tag` to a
stable release such as `v0.11.0` to test its exact source. To publish a preview
after runtime validation, leave `tag` blank and set `publish=true`. Unsigned
previews use separate prerelease tags such as `0.11.0-unsigned-preview.1` and are
labelled unsigned and unnotarized in the release notes.

The unsigned build omits the Renderer App Sandbox and the shared App Group
entitlements. Use an isolated macOS account and a disposable Realm to verify that the
Renderer displays the system and Guest UI, a Realm connects and reconnects,
and Guest storage can write and read encrypted data across an app restart.
Use those results to decide whether to share the preview with testers.

For stable releases from `main`, Release Train automatically builds an Apple
Silicon `_unsigned.dmg` from the release tag and attaches it and its SHA-256 file
to the `vX.Y.Z` GitHub Release. This job requires no Apple signing or notarization
credentials. The release notes identify the DMG as an isolated testing build
with the limitations above. A Release Train dry run saves the same unsigned
build and its checksum as an Actions artifact. The release report includes the
macOS result.

### Verify a Guest storage upgrade

For an upgrade from the public macOS `0.10.7-alpha.1` snapshot, write a test
value through a Guest in an isolated profile created by the published App.
Replace the App with the encrypted build and reopen the same Guest in that
profile. Its first read of the test key should return `null`. Write a new value
and read it back, then confirm the old value is still present in the plaintext
database file.

To verify upgrades between builds that already use encrypted Guest storage,
use two distinct signed DMGs and a test macOS account. The signed snapshot dry
run uses the release packaging and verification steps, so it can supply both
test images before publication.

1. Mount both images and compare the Host requirements with
   `codesign --display --requirements - /path/to/Actrium.app`. The designated
   requirements should match.
2. Install the older App, open a signed Front with `host:local-storage`
   permission, and save a test value. Quit Actrium.
3. Replace the App with the newer signed App. Open the same Front under the
   same macOS account and read the saved value. Confirm it matches without a
   Keychain authorization prompt.
4. In the newer App, open a Front that supports file import. Import a small
   image and open its preview. Confirm the image renders without an App Group
   access prompt, then reopen the preview to exercise the shared cache.
