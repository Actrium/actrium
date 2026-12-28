#!/usr/bin/env python3
"""Resolve the next sequential iOS CFBundleVersion from App Store Connect.

Computes a strictly increasing integer build number that continues across
marketing versions (e.g. 122 -> 123 -> 124), ignoring legacy 10+-digit
GITHUB_RUN_ID build numbers on other versions while still staying strictly
above any build already uploaded under the current target `app_version`.
"""

from __future__ import annotations

import argparse
import base64
import json
import os
import re
import subprocess
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any, Callable

# Legacy CI builds encoded GITHUB_RUN_ID + 2-digit attempt (13+ digits).
# Exclude those from the cross-version sequential baseline so new versions
# continue smoothly from the sequential counter (e.g. 122 -> 123).
LEGACY_RUN_ID_THRESHOLD = 1_000_000_000
API_BASE = "https://api.appstoreconnect.apple.com"


def _b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def _der_ecdsa_to_raw(der_sig: bytes) -> bytes:
    if not der_sig or der_sig[0] != 0x30:
        raise ValueError("Invalid DER ECDSA signature header")
    idx = 2
    if der_sig[1] & 0x80:
        idx = 2 + (der_sig[1] & 0x7F)
    if der_sig[idx] != 0x02:
        raise ValueError("Invalid DER ECDSA signature r marker")
    r_len = der_sig[idx + 1]
    r = der_sig[idx + 2 : idx + 2 + r_len]
    idx = idx + 2 + r_len
    if der_sig[idx] != 0x02:
        raise ValueError("Invalid DER ECDSA signature s marker")
    s_len = der_sig[idx + 1]
    s = der_sig[idx + 2 : idx + 2 + s_len]
    return r.lstrip(b"\x00").rjust(32, b"\x00") + s.lstrip(b"\x00").rjust(32, b"\x00")


def make_jwt(key_id: str, issuer_id: str, key_pem: bytes, now: int | None = None) -> str:
    issued_at = int(time.time()) if now is None else now
    header = _b64url(json.dumps({"alg": "ES256", "kid": key_id, "typ": "JWT"}, separators=(",", ":")).encode())
    payload = _b64url(
        json.dumps(
            {
                "iss": issuer_id,
                "iat": issued_at - 10,
                "exp": issued_at + 600,
                "aud": "appstoreconnect-v1",
            },
            separators=(",", ":"),
        ).encode()
    )
    signing_input = f"{header}.{payload}".encode("ascii")
    with tempfile.NamedTemporaryFile(prefix="asc-key-", suffix=".p8", delete=False) as key_file:
        key_file.write(key_pem)
        key_path = Path(key_file.name)
    try:
        os.chmod(key_path, 0o600)
        der_sig = subprocess.check_output(
            ["openssl", "dgst", "-sha256", "-sign", str(key_path)],
            input=signing_input,
        )
    finally:
        key_path.unlink(missing_ok=True)
    return f"{header}.{payload}.{_b64url(_der_ecdsa_to_raw(der_sig))}"


def read_pbxproj_build_floor(pbxproj_path: Path | None) -> int:
    if pbxproj_path is None or not pbxproj_path.exists():
        return 0
    text = pbxproj_path.read_text(encoding="utf-8")
    values = [
        int(match.group(1))
        for match in re.finditer(r"^\t\t\t\tCURRENT_PROJECT_VERSION = ([0-9]+);$", text, re.M)
    ]
    return max(values, default=0)


def compute_next_build_number(
    builds: list[tuple[str | None, str]],
    app_version: str,
    floor: int = 0,
) -> int:
    """Compute the next sequential integer build number.

    Each element of `builds` is `(marketing_version, build_version_str)`.
    """
    sequential_max = max(floor, 0)
    same_version_max = 0
    for marketing_version, raw_build in builds:
        if not raw_build.isdigit():
            continue
        build_num = int(raw_build)
        if marketing_version == app_version:
            same_version_max = max(same_version_max, build_num)
        if build_num < LEGACY_RUN_ID_THRESHOLD:
            sequential_max = max(sequential_max, build_num)
    return max(sequential_max, same_version_max) + 1


def fetch_builds(
    bundle_id: str,
    api_get: Callable[[str], dict[str, Any]],
) -> list[tuple[str | None, str]]:
    apps_url = f"{API_BASE}/v1/apps?filter[bundleId]={urllib.parse.quote(bundle_id, safe='')}"
    apps_payload = api_get(apps_url)
    app_entry = next(
        (
            item
            for item in apps_payload.get("data", [])
            if item.get("attributes", {}).get("bundleId") == bundle_id
        ),
        None,
    )
    if app_entry is None:
        raise RuntimeError(f"App Store Connect app not found for bundle ID {bundle_id!r}")
    app_id = app_entry["id"]

    next_url: str | None = (
        f"{API_BASE}/v1/builds?filter[app]={urllib.parse.quote(app_id, safe='')}"
        "&include=preReleaseVersion"
        "&fields[builds]=version,preReleaseVersion"
        "&fields[preReleaseVersions]=version"
        "&limit=200"
    )
    results: list[tuple[str | None, str]] = []
    seen_urls: set[str] = set()
    while next_url:
        if next_url in seen_urls:
            break
        seen_urls.add(next_url)
        page = api_get(next_url)
        pre_versions = {
            item["id"]: item.get("attributes", {}).get("version")
            for item in page.get("included", [])
            if item.get("type") == "preReleaseVersions"
        }
        for build in page.get("data", []):
            raw_version = str(build.get("attributes", {}).get("version", "")).strip()
            pv_data = (
                build.get("relationships", {})
                .get("preReleaseVersion", {})
                .get("data")
            )
            pv_id = pv_data.get("id") if isinstance(pv_data, dict) else None
            results.append((pre_versions.get(pv_id), raw_version))
        next_url = page.get("links", {}).get("next")
    return results


def _http_get_json(url: str, token: str) -> dict[str, Any]:
    req = urllib.request.Request(url, method="GET")
    req.add_header("Authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as err:
        detail = err.read().decode("utf-8", errors="replace")
        raise RuntimeError(f"App Store Connect API HTTP {err.code} for {url}: {detail}") from err


def main() -> int:
    parser = argparse.ArgumentParser(description="Resolve next sequential iOS build number from App Store Connect.")
    parser.add_argument("--bundle-id", required=True)
    parser.add_argument("--app-version", required=True)
    parser.add_argument("--pbxproj", type=Path, default=None)
    args = parser.parse_args()

    key_b64 = os.environ.get("APP_STORE_CONNECT_API_KEY_BASE64", "").strip()
    key_id = os.environ.get("APP_STORE_CONNECT_API_KEY_ID", "").strip()
    issuer_id = os.environ.get("APP_STORE_CONNECT_API_ISSUER_ID", "").strip()
    if not (key_b64 and key_id and issuer_id):
        raise SystemExit("APP_STORE_CONNECT_API_KEY_BASE64, _ID, and _ISSUER_ID must be set")

    key_pem = base64.b64decode(key_b64)
    token = make_jwt(key_id=key_id, issuer_id=issuer_id, key_pem=key_pem)
    builds = fetch_builds(args.bundle_id, lambda url: _http_get_json(url, token))
    floor = read_pbxproj_build_floor(args.pbxproj)
    next_build = compute_next_build_number(builds, app_version=args.app_version, floor=floor)
    print(next_build)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
