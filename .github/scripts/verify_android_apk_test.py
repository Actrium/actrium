#!/usr/bin/env python3
"""Exercise signed APK verification with representative apksigner output."""

import os
import subprocess
import tempfile
import unittest
import zipfile
from pathlib import Path

SCRIPT = Path(__file__).with_name("verify_android_apk.sh")
DIGEST = "ab" * 32


class SignedApkTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        root = Path(self.tmp.name)
        tools = root / "sdk/build-tools/37.0.0"
        tools.mkdir(parents=True)
        self.apk = root / "app.apk"
        with zipfile.ZipFile(self.apk, "w") as apk:
            for name in (
                "assets/index.android.bundle",
                "lib/arm64-v8a/libactr.so",
                "lib/arm64-v8a/libuniffi_actrium_core.so",
                "lib/arm64-v8a/libuniffi_actrium_vault.so",
                "lib/arm64-v8a/libkeelsandbox.so",
                "lib/arm64-v8a/libreactnative.so",
                "lib/arm64-v8a/libhermes.so",
                "lib/arm64-v8a/libfbjni.so",
                "lib/arm64-v8a/libjsi.so",
            ):
                apk.writestr(name, "fixture")
        aapt = tools / "aapt"
        aapt.write_text("#!/bin/sh\necho \"package: name='app.test' versionCode='42' versionName='1.2.3'\"\n")
        aapt.chmod(0o755)
        apksigner = tools / "apksigner"
        apksigner.write_text('#!/bin/sh\nprintf "%s\\n" "$SIGNER_OUTPUT"\nexit "${SIGNER_STATUS:-0}"\n')
        apksigner.chmod(0o755)
        self.env = {**os.environ, "ANDROID_SDK_ROOT": str(root / "sdk")}

    def verify(self, output, expected=None, status=0):
        args = ["bash", str(SCRIPT), str(self.apk), "--version-name", "1.2.3",
                "--version-code", "42", "--package", "app.test", "--signed"]
        if expected is not None:
            args += ["--expected-signer-sha256", expected]
        return subprocess.run(args, env={**self.env, "SIGNER_OUTPUT": output,
                                        "SIGNER_STATUS": str(status)},
                              capture_output=True, text=True, check=False)

    def test_standard_signer(self):
        result = self.verify(f"Signer #1 certificate SHA-256 digest: {DIGEST}", DIGEST)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_duplicate_canonical_uniffi_library_is_rejected(self):
        with zipfile.ZipFile(self.apk, "a") as apk:
            apk.writestr("lib/arm64-v8a/libactrium_core.so", "fixture")
        result = self.verify(f"Signer #1 certificate SHA-256 digest: {DIGEST}", DIGEST)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("duplicates libuniffi_actrium_core.so", result.stderr)

    def test_rotated_signer_format(self):
        output = f"Signer (minSdkVersion=33, maxSdkVersion=2147483647) certificate SHA-256 digest: {DIGEST}"
        result = self.verify(output, DIGEST)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_build_tools_37_signer_formats(self):
        for label in ("V2 Signer:", "V3.0 Signer:",
                      "V3.1 Signer: (minSdkVersion=33, maxSdkVersion=2147483647)"):
            with self.subTest(label=label):
                output = f"{label} certificate SHA-256 digest: {DIGEST}"
                result = self.verify(output, DIGEST)
                self.assertEqual(result.returncode, 0, result.stderr)

    def test_source_stamp_and_lineage_do_not_supply_signer(self):
        for label in ("Source Stamp Signer", "Signer #1 in lineage"):
            with self.subTest(label=label):
                output = f"{label} certificate SHA-256 digest: {DIGEST}"
                self.assertNotEqual(self.verify(output).returncode, 0)

    def test_source_stamp_and_lineage_are_not_checked_as_active_signers(self):
        output = (f"V3.0 Signer: certificate SHA-256 digest: {DIGEST}\n"
                  f"Source Stamp Signer: certificate SHA-256 digest: {'cd' * 32}\n"
                  f"Signer #1 in lineage certificate SHA-256 digest: {'ef' * 32}")
        result = self.verify(output, DIGEST)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_missing_signer_and_failed_verification_fail_closed(self):
        for output, status in (("Verifies", 0), ("DOES NOT VERIFY", 1)):
            with self.subTest(output=output):
                self.assertNotEqual(self.verify(output, status=status).returncode, 0)

    def test_every_reported_signer_must_match_expected(self):
        output = (f"Signer #1 certificate SHA-256 digest: {DIGEST}\n"
                  f"Signer #2 certificate SHA-256 digest: {'cd' * 32}")
        result = self.verify(output, DIGEST)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("signer certificate mismatch", result.stderr)

    def test_malformed_additional_signer_is_rejected(self):
        output = (f"Signer #1 certificate SHA-256 digest: {DIGEST}\n"
                  "Signer #2 certificate SHA-256 digest: invalid")
        result = self.verify(output, DIGEST)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unrecognized or malformed", result.stderr)


if __name__ == "__main__":
    unittest.main()
