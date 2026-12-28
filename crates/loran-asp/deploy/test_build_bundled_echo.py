"""Exercise the same Keel build and Front manifests as the ASP catalog builder."""

import argparse
import runpy
import tempfile
import tomllib
import unittest
from pathlib import Path


class BundledEchoTest(unittest.TestCase):
    def test_front_capabilities_match_echo(self):
        builder = runpy.run_path(str(Path(__file__).with_name("build-bundled-echo.py")))
        args = argparse.Namespace(publisher="echo.example.test", version="1.0.0")
        with (builder["FRONT"] / "manifest.toml").open("rb") as source:
            required = tomllib.load(source)["host"]["required-capabilities"]
        self.assertEqual(required, ["host:service.call", "ui.render"])

        for prefix in ("Echo", "EchoOci"):
            with self.subTest(prefix=prefix), tempfile.TemporaryDirectory() as directory:
                payload = builder["front"](args, Path(directory), prefix + "Service", prefix + "Front")
                with (payload / "manifest.toml").open("rb") as generated:
                    manifest = tomllib.load(generated)
                self.assertEqual(manifest["host"]["required-capabilities"], required)


if __name__ == "__main__":
    unittest.main()
