#!/usr/bin/env python3
"""Exercise npm release ordering and partial publication without registry writes."""
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch
from urllib.error import HTTPError

spec = importlib.util.spec_from_file_location(
    "publish_typescript", Path(__file__).resolve().parents[1] / "publish-typescript.py",
)
release = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = release
spec.loader.exec_module(release)


class PublishTests(unittest.TestCase):
    def setUp(self):
        self.native = release.Package("@actrium/actr-linux-arm64-musl", Path("."))
        self.main = release.Package("@actrium/actr", Path("."))
        self.version = "0.13.0"
        self.native.tarball = Path("native.tgz")
        self.main.tarball = Path("main.tgz")

    @patch.object(release.time, "sleep")
    @patch.object(release.subprocess, "run")
    @patch.object(release, "is_visible")
    def test_primary_upload_waits_for_native_visibility(self, visible, command, sleep):
        events = []

        def probe(package, _version):
            events.append(("probe", package.name))
            native_probes = events.count(("probe", self.native.name))
            return native_probes >= 3 if package is self.native else command.call_count == 2

        def run(args, **_kwargs):
            package_names = {str(p.tarball): p.name for p in [self.native, self.main]}
            events.append(("upload", package_names[args[2]]))
            return subprocess.CompletedProcess(args, 0)

        visible.side_effect = probe
        command.side_effect = run
        release.publish([self.native], self.main, self.version, "latest")
        self.assertEqual(events, [
            ("probe", self.native.name), ("upload", self.native.name),
            ("probe", self.native.name), ("probe", self.native.name),
            ("probe", self.main.name), ("upload", self.main.name), ("probe", self.main.name),
        ])
        self.assertEqual(self.main.mode, "published")

    @patch.object(release, "is_visible", return_value=True)
    @patch.object(release.subprocess, "run")
    def test_resume_skips_versions_with_matching_integrity(self, command, _visible):
        release.publish([self.native], self.main, self.version, "latest")
        command.assert_not_called()
        self.assertEqual([self.native.mode, self.main.mode], ["already_published"] * 2)

    @patch.object(release.time, "monotonic", side_effect=[0, 0, 1, 900])
    @patch.object(release.time, "sleep")
    @patch.object(release.subprocess, "run")
    @patch.object(release, "is_visible", return_value=False)
    def test_native_timeout_blocks_primary(self, _visible, command, _sleep, _clock):
        command.return_value.returncode = 0
        release.publish([self.native], self.main, self.version, "latest")
        command.assert_called_once()
        self.assertEqual(self.native.mode, "visibility_timeout")
        self.assertEqual(self.main.mode, "platform_packages_unavailable")

    @patch.object(release.subprocess, "run")
    def test_unconfirmed_upload_expires_while_successful_upload_still_waits(self, command):
        command.return_value.returncode = 1
        self.main.mode = "awaiting_visibility"
        elapsed = 0
        unconfirmed_probes = []

        def sleep(seconds):
            nonlocal elapsed
            elapsed += seconds

        def visible(package, _version):
            if package is self.native:
                if package.mode == "upload_unconfirmed":
                    unconfirmed_probes.append(elapsed)
                return False
            return elapsed >= 120

        with (
            patch.object(release.time, "monotonic", side_effect=lambda: elapsed),
            patch.object(release.time, "sleep", side_effect=sleep),
            patch.object(release, "is_visible", side_effect=visible),
        ):
            release.upload(self.native, self.version, "latest")
            release.wait_for_visibility([self.native, self.main], self.version)

        command.assert_called_once()
        self.assertGreater(unconfirmed_probes[-1], 0)
        self.assertLess(unconfirmed_probes[-1], 90)
        self.assertEqual(self.native.mode, "upload_unconfirmed")
        self.assertEqual(self.main.mode, "published")

    @patch.object(release, "urlopen")
    def test_registry_distinguishes_missing_version_and_rate_limit(self, fetch):
        fetch.side_effect = [
            HTTPError("https://registry.npmjs.org", code, "", None, None)
            for code in (404, 429)
        ]
        self.assertFalse(release.is_visible(self.native, self.version))
        with self.assertRaisesRegex(release.RegistryError, "429"):
            release.is_visible(self.native, self.version)

    @patch.object(release, "urlopen")
    def test_existing_different_tarball_is_rejected(self, fetch):
        self.native.integrity = "sha512-expected"
        fetch.return_value = io.BytesIO(json.dumps({
            "name": self.native.name,
            "version": self.version,
            "dist": {"integrity": "sha512-different"},
        }).encode())
        with self.assertRaisesRegex(ValueError, "integrity.*Re-run failed jobs"):
            release.is_visible(self.native, self.version)

    @patch.object(release.time, "sleep")
    @patch.object(release, "is_visible", side_effect=release.RegistryError("HTTP 503"))
    @patch.object(release.subprocess, "run")
    def test_lookup_failure_does_not_upload(self, command, _visible, _sleep):
        release.upload(self.native, self.version, "latest")
        command.assert_not_called()
        self.assertEqual(self.native.mode, "registry_check_failed")


if __name__ == "__main__":
    unittest.main()
