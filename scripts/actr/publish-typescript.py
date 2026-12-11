#!/usr/bin/env python3
"""Publish native npm packages before making their dependent package available."""
from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
from pathlib import Path
import subprocess
import tempfile
import time
from urllib.error import HTTPError, URLError
from urllib.parse import quote
from urllib.request import Request, urlopen

REGISTRY = "https://registry.npmjs.org"
MAIN_PACKAGE = "@actrium/actr"
UPLOAD_CONFIRMATION_TIMEOUT = 90
VISIBILITY_TIMEOUT = 900


@dataclass
class Package:
    name: str
    directory: Path
    native_file: str | None = None
    tarball: Path | None = None
    integrity: str = ""
    mode: str = "not_attempted"


class RegistryError(Exception):
    """A retryable failure reading the registry."""


def is_visible(package: Package, version: str) -> bool:
    url = f"{REGISTRY}/{quote(package.name, safe='@')}/{quote(version, safe='')}"
    request = Request(url, headers={"Accept": "application/json", "Cache-Control": "no-cache"})
    try:
        with urlopen(request, timeout=10) as response:
            data = json.load(response)
    except HTTPError as error:
        if error.code == 404:
            return False
        if error.code == 429 or error.code >= 500:
            raise RegistryError(f"HTTP {error.code}") from error
        raise ValueError(f"registry rejected lookup: HTTP {error.code}") from error
    except (URLError, TimeoutError, OSError) as error:
        raise RegistryError(type(error).__name__) from error
    if data.get("name") != package.name or data.get("version") != version:
        raise ValueError("registry metadata did not match the requested package and version")
    if data.get("dist", {}).get("integrity") != package.integrity:
        raise ValueError(
            "published tarball integrity does not match this build. "
            "To resume a partial release, use 'Re-run failed jobs' on the original run "
            "with its retained native build artifacts."
        )
    return True


def probe_for_upload(package: Package, version: str) -> bool:
    # Do not interpret a transport error or a rate limit as permission to upload.
    for attempt in range(3):
        try:
            return is_visible(package, version)
        except RegistryError as error:
            print(f"{package.name}@{version}: lookup before upload: {error}", flush=True)
            if attempt == 2:
                raise
            time.sleep(2 ** attempt)
    raise AssertionError("registry retries exhausted")


def pack(package: Package, version: str, directory: Path) -> None:
    [result] = json.loads(subprocess.check_output(
        ["npm", "pack", "--json", "--ignore-scripts", "--pack-destination", str(directory)],
        cwd=package.directory,
        text=True,
    ))
    if result["name"] != package.name or result["version"] != version:
        raise ValueError("packed name or version does not match release")
    if package.native_file and package.native_file not in {f["path"] for f in result["files"]}:
        raise ValueError(f"tarball is missing {package.native_file}")
    package.tarball = directory / result["filename"]
    package.integrity = result["integrity"]


def upload(package: Package, version: str, tag: str) -> None:
    try:
        if probe_for_upload(package, version):
            package.mode = "already_published"
            return
    except (RegistryError, ValueError) as error:
        print(f"{package.name}@{version}: {error}", flush=True)
        package.mode = "registry_check_failed"
        return
    try:
        result = subprocess.run([
            "npm", "publish", str(package.tarball), "--access", "public",
            "--tag", tag, "--registry", REGISTRY, "--ignore-scripts",
        ], cwd=package.directory, timeout=180)
        package.mode = "awaiting_visibility" if result.returncode == 0 else "upload_unconfirmed"
    except subprocess.TimeoutExpired:
        package.mode = "upload_unconfirmed"
    if package.mode == "upload_unconfirmed":
        print(
            f"{package.name}@{version}: publish did not confirm upload; "
            f"checking the registry for up to {UPLOAD_CONFIRMATION_TIMEOUT}s",
            flush=True,
        )


def wait_for_visibility(packages: list[Package], version: str) -> None:
    started = time.monotonic()
    deadlines = {
        "awaiting_visibility": started + VISIBILITY_TIMEOUT,
        "upload_unconfirmed": started + UPLOAD_CONFIRMATION_TIMEOUT,
    }
    pending = [package for package in packages if package.mode in deadlines]
    backoff = 2
    while pending:
        for package in pending[:]:
            if time.monotonic() >= deadlines[package.mode]:
                if package.mode == "awaiting_visibility":
                    package.mode = "visibility_timeout"
                pending.remove(package)
                continue
            try:
                if not is_visible(package, version):
                    print(f"{package.name}@{version}: version not visible (HTTP 404)", flush=True)
                    continue
                package.mode = "published" if package.mode == "awaiting_visibility" else "upload_confirmed_by_registry"
            except RegistryError as error:
                print(f"{package.name}@{version}: retrying registry lookup: {error}", flush=True)
                continue
            except ValueError as error:
                print(f"{package.name}@{version}: {error}", flush=True)
                package.mode = "registry_check_failed"
            pending.remove(package)
        if pending:
            next_deadline = min(deadlines[package.mode] for package in pending)
            time.sleep(min(backoff, max(0, next_deadline - time.monotonic())))
            backoff = min(backoff * 2, 30)


SUCCESS = {"published", "already_published", "upload_confirmed_by_registry"}


def publish(platforms: list[Package], main: Package, version: str, tag: str) -> None:
    for package in platforms:
        upload(package, version, tag)
    wait_for_visibility(platforms, version)
    if all(package.mode in SUCCESS for package in platforms):
        upload(main, version, tag)
        wait_for_visibility([main], version)
    else:
        main.mode = "platform_packages_unavailable"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--sha", required=True)
    parser.add_argument("--state", type=Path, required=True)
    parser.add_argument("platforms", nargs="+", help="name|directory|native filename")
    args = parser.parse_args()
    root = args.directory.resolve()
    platforms = [
        Package(name, root / "npm" / directory, native_file)
        for name, directory, native_file in (entry.split("|") for entry in args.platforms)
    ]
    primary = Package(MAIN_PACKAGE, root)
    packages = platforms + [primary]

    try:
        manifest = json.loads((root / "package.json").read_text())
        if manifest.get("optionalDependencies") != dict.fromkeys((p.name for p in platforms), args.version):
            raise ValueError("main package must reference each native package at the release version")
        with tempfile.TemporaryDirectory(prefix="actr-npm-release-") as directory:
            for package in packages:
                try:
                    pack(package, args.version, Path(directory))
                except (ValueError, KeyError, subprocess.CalledProcessError):
                    package.mode = "pack_failed"
                    raise
            publish(platforms, primary, args.version, args.tag)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        print(f"TypeScript release failed: {error}", flush=True)
    finally:
        with args.state.open("a") as state:
            for package in packages:
                status = ("success" if package.mode in SUCCESS else
                          "skipped" if package.mode in {"not_attempted", "platform_packages_unavailable"} else
                          "failure")
                print(package.name, "sdk", "npm", args.version, status, package.mode,
                      f"https://www.npmjs.com/package/{package.name}", args.sha, sep="\t", file=state)
                print(f"{package.name}@{args.version}: {package.mode}", flush=True)
    return 0 if all(p.mode in SUCCESS for p in packages) else 1


if __name__ == "__main__":
    raise SystemExit(main())
