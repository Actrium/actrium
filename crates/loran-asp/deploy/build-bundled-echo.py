#!/usr/bin/env python3
"""Build an ASP Echo catalog or unsigned Service and Front folders for AFP review."""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
PROTO = ROOT / "tests/e2e/actr/package-runtime-echo/proto/echo.proto"
WASM_SOURCE = ROOT / "tests/e2e/actr/polyglot-echo/services/wasm-rust"
FRONT = ROOT / "examples/actrium/echo/app"


def quote(value):
    return json.dumps(str(value))


def run(*args, **kwargs):
    subprocess.run([str(arg) for arg in args], check=True, **kwargs)


def file_table(root, path, role, media):
    data = (root / path).read_bytes()
    return f"""
[[files]]
path = {quote(path)}
role = {quote(role)}
media-type = {quote(media)}
size = {len(data)}
sha256 = "{hashlib.sha256(data).hexdigest()}"
"""


def release_fields(args):
    if args.unsigned:
        return "", ""
    return f"publisher = {quote(args.publisher)}", """[signature]
algorithm = "ed25519"
key-id = "placeholder"
"""


def dependency_lock(args, payload, target):
    output = subprocess.check_output(
        [args.actr, "registry", "fingerprint", "--proto", str(PROTO), "--format", "json"],
        text=True,
    )
    fingerprint = re.search(r'"fingerprint"\s*:\s*"semantic:([a-f0-9]{64})"', output)
    if not fingerprint:
        raise ValueError("actr did not return a Proto semantic fingerprint")
    proto_hash = fingerprint.group(1)
    # Match actr-service-compat's single-file service fingerprint.
    service_hash = hashlib.sha256(f"{PROTO.name}:{proto_hash}".encode()).hexdigest()
    timestamp = datetime.now(timezone.utc).isoformat()
    (payload / "manifest.lock.toml").write_text(f"""[metadata]
version = 2
generated_at = "{timestamp}"

[[dependency]]
alias = "service"
name = "EchoService"
actr_type = "{target}@{args.version}"
fingerprint = "service_semantic:{service_hash}"
cached_at = "{timestamp}"

[[dependency.files]]
path = "{PROTO.name}"
fingerprint = "semantic:{proto_hash}"
""")
    return file_table(payload, "manifest.lock.toml", "lock", "application/toml")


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
    privacy = ""
    if args.unsigned:
        release = f"$publisher/EchoService@{args.version}"
        (payload / "contracts/privacy.toml").write_text(f"""[privacy_contract]
schema_version = 2
release_id = "{release}"
contract_id = "{release}#privacy"

[[privacy_contract.actr_role]]
role = "service"
actr_type = "{release}"
""")
        privacy = file_table(payload, "contracts/privacy.toml", "contract", "application/toml")
    publisher, signature = release_fields(args)
    (payload / "manifest.toml").write_text(f"""format = "actr-package/2"
[actr]
{publisher}
name = "EchoService"
version = {quote(args.version)}
[workload]
profile = "actr.component/1"
entry = "workload/echo.wasm"
rpc-contract = "contracts/echo.proto"
[host]
profile = "actr.host/1"
api = "^1.0.0"
{signature}
""" + file_table(payload, "workload/echo.wasm", "workload", "application/wasm")
    + file_table(payload, "contracts/echo.proto", "contract", "text/plain") + privacy)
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
    target = (args.publisher or "$publisher") + "/" + service_name
    extras = ""
    if args.unsigned:
        shutil.copyfile(ROOT / "LICENSE", payload / "LICENSE")
        extras = dependency_lock(args, payload, target) + file_table(payload, "LICENSE", "resource", "text/plain")
    publisher, signature = release_fields(args)
    (payload / "manifest.toml").write_text(f"""format = "actr-package/2"
[actr]
{publisher}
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
required-capabilities = ["service.call", "ui.render"]
[extensions.actrium]
title = "Echo"
description = "Echo Service hosted by ASP"
[dependencies.service]
actr = {quote(target)}
version = {quote("=" + args.version)}
contract = "contracts/echo.proto"
required = true
{signature}
""" + file_table(payload, "workload/guest.js", "workload", "text/javascript")
    + file_table(payload, "workload/capabilities.json", "profile", "application/json")
    + file_table(payload, "contracts/echo.proto", "contract", "text/plain") + extras)
    return payload


def package(args, payload, output):
    run(args.actr, "pkg", "pack", "--manifest-path", payload / "manifest.toml",
        "--payload-root", payload, "--key", args.key, "--output", output)
    run(args.actr, "pkg", "verify", "--pubkey", args.public_key, "--package", output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--unsigned", action="store_true", help="retain two upload folders for AFP signing")
    parser.add_argument("--publisher")
    parser.add_argument("--version", required=True)
    parser.add_argument("--key", type=Path)
    parser.add_argument("--public-key", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--actr", default=os.environ.get("ACTR_BIN", "actr"))
    parser.add_argument("--stage", default="asp-stage-catalog")
    parser.add_argument("--oci-guest", type=Path)
    parser.add_argument("--oci-architecture", choices=("amd64", "arm64"), default="amd64")
    args = parser.parse_args()
    if args.unsigned:
        if args.publisher or args.key or args.public_key or args.oci_guest:
            parser.error("--unsigned builds the WASM pair without a Publisher, keys or OCI guest")
    elif not (args.key and args.public_key and args.publisher):
        parser.error("signed catalogs require --publisher, --key and --public-key")
    elif not re.fullmatch(r"[a-z0-9][a-z0-9.-]*[.][a-z0-9]+", args.publisher):
        parser.error("--publisher must be an AFP-verified DNS-style Publisher")
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", args.version):
        parser.error("--version must use major.minor.patch")
    if args.output.exists():
        parser.error("--output already exists")
    with tempfile.TemporaryDirectory(prefix="asp-echo-") as temporary:
        staging = Path(temporary)
        wasm = component(args, staging)
        if args.unsigned:
            guest = front(args, staging, "EchoService", "EchoFront")
            args.output.mkdir(parents=True)
            shutil.copytree(wasm, args.output / "service")
            shutil.copytree(guest, args.output / "front")
            return
        key = json.loads(args.public_key.read_text())["public_key"]
        variants = [("Echo (WASM)", "actr.component/1", "EchoService", "EchoFront", wasm)]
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
