#!/usr/bin/env python3
"""Prepare signing entitlements or verify a bundled Developer ID profile."""

import argparse
from datetime import datetime, timezone
from pathlib import Path
import plistlib
import subprocess
import sys
import tempfile


APP_GROUP = "group.io.actrium.actro"
APP_GROUPS = "com.apple.security.application-groups"
APP_ID = "com.apple.application-identifier"
TEAM_ID = "com.apple.developer.team-identifier"
KEYCHAIN_GROUPS = "keychain-access-groups"
APP_ID_PREFIX_VAR = "$(AppIdentifierPrefix)"
BUNDLE_ID_VAR = "$(PRODUCT_BUNDLE_IDENTIFIER)"


def _keychain_group_authorized(group: str, allowed_groups: list[str], app_id: str) -> bool:
    if "$" in group:
        return False
    if allowed_groups:
        for pattern in allowed_groups:
            if pattern.endswith(".*"):
                if group.startswith(pattern[:-1]):
                    return True
            elif group == pattern:
                return True
        return False
    return group == app_id


def strip_unprovisioned_entitlements(claims: dict) -> dict:
    """Remove entitlements that require a provisioning profile for local/ad-hoc signing."""
    return {key: value for key, value in claims.items() if key != KEYCHAIN_GROUPS}


def provisioned_entitlements(
    profile: dict, bundle_id: str, claims: dict, team: str,
) -> dict:
    if "OSX" not in profile.get("Platform", []) or profile.get("ProvisionsAllDevices") is not True:
        raise ValueError("expected a macOS Developer ID distribution profile")
    expires = profile.get("ExpirationDate")
    now = datetime.now(timezone.utc).replace(tzinfo=None)
    if not isinstance(expires, datetime) or expires <= now:
        raise ValueError("the provisioning profile is expired or missing an expiration date")
    if not team or profile.get("TeamIdentifier") != [team]:
        raise ValueError("the provisioning profile belongs to a different signing team")

    allowed = profile.get("Entitlements", {})
    app_id = allowed.get(APP_ID)
    if not isinstance(app_id, str):
        raise ValueError("the provisioning profile is missing its application identifier")
    prefix, _, profiled_bundle = app_id.partition(".")
    if profiled_bundle != bundle_id or prefix not in profile.get("ApplicationIdentifierPrefix", []):
        raise ValueError("the provisioning profile does not authorize this bundle identifier")
    groups = claims.get(APP_GROUPS, [])
    if APP_GROUP not in groups:
        raise ValueError("the app entitlements are missing the shared App Group")
    if not set(groups).issubset(allowed.get(APP_GROUPS, [])):
        raise ValueError("the provisioning profile does not authorize the claimed App Groups")
    resolved = {**claims, APP_ID: app_id, TEAM_ID: team}
    if KEYCHAIN_GROUPS in claims:
        raw_keychain_groups = claims[KEYCHAIN_GROUPS]
        if not isinstance(raw_keychain_groups, list) or not all(
            isinstance(item, str) for item in raw_keychain_groups
        ):
            raise ValueError("the app entitlements contain invalid Keychain Access Groups")
        expanded = [
            item.replace(APP_ID_PREFIX_VAR, f"{prefix}.").replace(BUNDLE_ID_VAR, bundle_id)
            for item in raw_keychain_groups
        ]
        allowed_keychain = allowed.get(KEYCHAIN_GROUPS, [])
        if not all(_keychain_group_authorized(item, allowed_keychain, app_id) for item in expanded):
            raise ValueError("the provisioning profile does not authorize the claimed Keychain Access Groups")
        resolved[KEYCHAIN_GROUPS] = expanded
    return resolved


def load_profile(profile: Path) -> dict:
    return plistlib.loads(subprocess.check_output(["security", "cms", "-D", "-i", str(profile)]))


def verify_signature(bundle: Path, profile: dict) -> None:
    with tempfile.TemporaryDirectory() as directory:
        certificate = Path(directory) / "signer"
        subprocess.run(["codesign", "-d", f"--extract-certificates={certificate}", str(bundle)], check=True)
        leaf = certificate.with_name(certificate.name + "0").read_bytes()
        if leaf not in profile.get("DeveloperCertificates", []):
            raise ValueError("the provisioning profile does not authorize the app's signing certificate")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path, nargs="?")
    parser.add_argument("team", nargs="?")
    parser.add_argument("--prepare", nargs=2, metavar=("PROFILE", "ENTITLEMENTS"), type=Path)
    parser.add_argument("--strip-unprovisioned", metavar="ENTITLEMENTS", type=Path)
    args = parser.parse_args()
    if args.strip_unprovisioned:
        try:
            claims = plistlib.loads(args.strip_unprovisioned.read_bytes())
            sys.stdout.buffer.write(plistlib.dumps(strip_unprovisioned_entitlements(claims)))
            return
        except (ValueError, OSError) as error:
            sys.exit(f"ERROR: {args.strip_unprovisioned.name}: {error}")
    if not args.bundle or not args.team:
        parser.error("bundle and team are required unless --strip-unprovisioned is used")
    contents = args.bundle / "Contents"
    try:
        bundle_id = plistlib.loads((contents / "Info.plist").read_bytes())["CFBundleIdentifier"]
        if args.prepare:
            profile_file, entitlements_file = args.prepare
            profile = load_profile(profile_file)
            claims = plistlib.loads(entitlements_file.read_bytes())
            sys.stdout.buffer.write(plistlib.dumps(provisioned_entitlements(profile, bundle_id, claims, args.team)))
        else:
            profile = load_profile(contents / "embedded.provisionprofile")
            claims = plistlib.loads(subprocess.check_output(["codesign", "-d", "--entitlements", ":-", str(args.bundle)]))
            if provisioned_entitlements(profile, bundle_id, claims, args.team) != claims:
                raise ValueError("the signed app identity does not match the provisioning profile")
            verify_signature(args.bundle, profile)
    except (KeyError, ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"ERROR: {args.bundle.name}: {error}")


if __name__ == "__main__":
    main()
