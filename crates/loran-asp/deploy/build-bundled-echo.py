#!/usr/bin/env python3
"""Build signed Echo Service and Front artifacts for an ASP image."""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
PROTO = ROOT / "tests/e2e/actr/package-runtime-echo/proto/echo.proto"
WASM_SOURCE = ROOT / "tests/e2e/actr/polyglot-echo/services/wasm-rust"
FRONT = ROOT / "examples/actrium/echo/app"


def quote(value):
    return json.dumps(str(value))


def run(*args, **kwargs):
    subprocess.run([str(arg) for arg in args], check=True, **kwargs)


def file_table(path, role, media):
    return f"""
[[files]]
path = {quote(path)}
role = {quote(role)}
media-type = {quote(media)}
size = 0
sha256 = "{'0' * 64}"
"""


def component(args, staging):
    source = staging / "guest"
    shutil.copytree(WASM_SOURCE, source, ignore=shutil.ignore_patterns("target", "generated", "Cargo.lock"))
    manifest = source / "Cargo.toml"
    text = manifest.read_text()
    for crate in ("actr-framework", "actr-protocol"):
        text = text.replace(quote(f"../../../../../../crates/{crate}"), quote(ROOT / "crates" / crate))
    manifest.write_text(text)
    shutil.copyfile(ROOT / "Cargo.lock", source / "Cargo.lock")
    target = staging / "target"
    run("cargo", "build", "--manifest-path", manifest, "--release", "--target", "wasm32-wasip2", "--target-dir", target)
    payload = staging / "wasm-payload"
    (payload / "workload").mkdir(parents=True)
    (payload / "contracts").mkdir()
    shutil.copyfile(target / "wasm32-wasip2/release/polyglot_echo_wasm_rust.wasm", payload / "workload/echo.wasm")
    shutil.copyfile(PROTO, payload / "contracts/echo.proto")
    (payload / "manifest.toml").write_text(f"""format = "actr-package/2"
[actr]
publisher = {quote(args.publisher)}
name = "EchoService"
version = {quote(args.version)}
[workload]
profile = "actr.component/1"
entry = "workload/echo.wasm"
rpc-contract = "contracts/echo.proto"
[host]
profile = "actr.host/1"
api = "^1.0.0"
[signature]
algorithm = "ed25519"
key-id = "placeholder"
""" + file_table("workload/echo.wasm", "workload", "application/wasm")
    + file_table("contracts/echo.proto", "contract", "text/plain"))
    return payload


def oci(args, staging):
    payload = staging / "oci-payload"
    run(sys.executable, ROOT / "tests/e2e/actr/oci/make-layout.py", args.oci_guest, payload,
        "--architecture", args.oci_architecture)
    manifest = payload / "manifest.toml"
    text = manifest.read_text()
    text = text.replace('publisher = "local"', "publisher = " + quote(args.publisher))
    text = text.replace('name = "OciEcho"', 'name = "EchoOciService"')
    text = text.replace('version = "1.0.0"', "version = " + quote(args.version))
    manifest.write_text(text)
    shutil.copyfile(PROTO, payload / "contracts/echo.proto")
    return payload


def front(args, staging, service_name, front_name):
    with (FRONT / "manifest.toml").open("rb") as source:
        required_capabilities = tomllib.load(source)["host"]["required-capabilities"]
    payload = staging / front_name
    (payload / "workload").mkdir(parents=True)
    (payload / "contracts").mkdir()
    run(
        "bun", ROOT / "packages/keel/src/cli/bin.ts", "build",
        FRONT / "src/realm-app.tsx",
        "--contract", FRONT / "src/realm-app.contract.ts",
        "--outfile", "workload/guest.js",
        "--v1-capability-manifest", "workload/capabilities.json",
        cwd=payload,
    )
    shutil.copyfile(PROTO, payload / "contracts/echo.proto")
    (payload / "manifest.toml").write_text(f"""format = "actr-package/2"
[actr]
publisher = {quote(args.publisher)}
name = {quote(front_name)}
version = {quote(args.version)}
[workload]
profile = "keel.guest/1"
entry = "workload/guest.js"
[workload.keel]
runtime = "js"
guest-api = "keel.guest/1"
capabilities = "workload/capabilities.json"
[host]
profile = "actr.host/1"
api = "^1.0.0"
required-capabilities = {json.dumps(required_capabilities)}
[extensions.actrium]
title = "Echo"
description = "Echo Service hosted by ASP"
[dependencies.service]
actr = {quote(args.publisher + "/" + service_name)}
version = {quote("=" + args.version)}
contract = "contracts/echo.proto"
required = true
[signature]
algorithm = "ed25519"
key-id = "placeholder"
""" + file_table("workload/guest.js", "workload", "text/javascript")
    + file_table("workload/capabilities.json", "profile", "application/json")
    + file_table("contracts/echo.proto", "contract", "text/plain"))
    return payload


def package(args, payload, output):
    run(args.actr, "pkg", "pack", "--manifest-path", payload / "manifest.toml",
        "--payload-root", payload, "--key", args.key, "--output", output)
    run(args.actr, "pkg", "verify", "--pubkey", args.public_key, "--package", output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--publisher", required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--key", type=Path, required=True)
    parser.add_argument("--public-key", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--actr", default=os.environ.get("ACTR_BIN", "actr"))
    parser.add_argument("--stage", default="asp-stage-catalog")
    parser.add_argument("--oci-guest", type=Path)
    parser.add_argument("--oci-architecture", choices=("amd64", "arm64"), default="amd64")
    args = parser.parse_args()
    if not re.fullmatch(r"[a-z0-9][a-z0-9.-]*[.][a-z0-9]+", args.publisher):
        parser.error("--publisher must be an AFP-verified DNS-style Publisher")
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", args.version):
        parser.error("--version must use major.minor.patch")
    if args.output.exists():
        parser.error("--output already exists")
    key = json.loads(args.public_key.read_text())["public_key"]
    with tempfile.TemporaryDirectory(prefix="asp-echo-") as temporary:
        staging = Path(temporary)
        variants = [("Echo (WASM)", "actr.component/1", "EchoService", "EchoFront", component(args, staging))]
        if args.oci_guest:
            variants.append(("Echo (OCI)", "actr.container/1", "EchoOciService", "EchoOciFront", oci(args, staging)))
        catalog = []
        for index, (name, profile, service, front_name, payload) in enumerate(variants):
            service_file = staging / f"{index}-service.actr"
            front_file = staging / f"{index}-front.actr"
            package(args, payload, service_file)
            package(args, front(args, staging, service, front_name), front_file)
            catalog.append({"name": name, "profile": profile,
                            "service": {"path": str(service_file), "public_key": key},
                            "front": {"path": str(front_file), "public_key": key}})
        document = staging / "catalog-source.json"
        document.write_text(json.dumps(catalog))
        run(args.stage, "--manifest", document, "--output", args.output)


if __name__ == "__main__":
    main()
