#!/usr/bin/env python3
"""Regression tests for scripts/actrium/run-macos.sh."""

from __future__ import annotations

import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
RUN_MACOS = REPO_ROOT / "scripts/actrium/run-macos.sh"


def write_stub(directory: Path, name: str, body: str) -> Path:
    path = directory / name
    path.write_text(f"#!/usr/bin/env bash\nset -euo pipefail\n{body}\n", encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    return path


class RunMacosScriptTests(unittest.TestCase):
    def test_aborts_before_xcodebuild_when_patch_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            stub_bin = tmp_path / "bin"
            stub_bin.mkdir()
            log_root = tmp_path / "logs"
            xcodebuild_marker = tmp_path / "xcodebuild.called"

            write_stub(stub_bin, "swift", "exit 0")
            write_stub(stub_bin, "node", 'echo "Error: unrecognized anchor" >&2\nexit 3')
            write_stub(
                stub_bin,
                "xcodebuild",
                f'touch "{xcodebuild_marker}"\necho "** BUILD SUCCEEDED **"\nexit 0',
            )
            write_stub(stub_bin, "codesign", "exit 0")
            write_stub(stub_bin, "open", "exit 0")

            env = os.environ.copy()
            env["PATH"] = f"{stub_bin}:{env.get('PATH', '/usr/bin:/bin')}"
            env["ACTRIUM_LOG_ROOT"] = str(log_root)
            env.pop("APP_PROVISIONING_PROFILE", None)
            env.pop("RENDERER_PROVISIONING_PROFILE", None)

            result = subprocess.run(
                ["bash", str(RUN_MACOS)],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )

            self.assertNotEqual(result.returncode, 0)
            self.assertIn("React Native macOS patch failed", result.stderr)
            self.assertIn("unrecognized anchor", result.stderr)
            self.assertFalse(
                xcodebuild_marker.exists(),
                "xcodebuild must not run after patch-react-native-macos.js fails",
            )

    def test_help_flag_works_standalone_and_after_other_flags(self) -> None:
        for args in (["--help"], ["-h"], ["--manual-sign", "--help"]):
            with self.subTest(args=args):
                result = subprocess.run(
                    ["bash", str(RUN_MACOS), *args],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("Usage: scripts/actrium/run-macos.sh [--init] [--manual-sign]", result.stdout)


if __name__ == "__main__":
    unittest.main()
