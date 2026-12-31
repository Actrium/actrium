#!/usr/bin/python3 -I
"""Opt-in OCI runtime adapter for a single-service, dedicated GPU pool."""
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import uuid


def require(value, msg):
    if not value:
        raise RuntimeError(msg)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def context(launch, policy, parent):
    service = uuid.UUID(
        parent.name.removeprefix("asp-workload@").removesuffix(".service")
    )
    require(parent.name == f"asp-workload@{service}.service", "not a workload unit")
    expected = policy["package"]
    require(
        re.fullmatch("[0-9a-f]{64}", expected) and launch["standard_cuda"] == expected,
        "unapproved release",
    )
    require(launch["cgroup"] == str(parent / launch["instance"]), "unexpected cgroup")
    return str(service), digest(json.dumps(policy, sort_keys=True).encode())


def prepare(config, cache, limit):
    require("hooks" not in config, "unexpected OCI hook")
    require(
        config["root"]["readonly"] and config["process"]["noNewPrivileges"],
        "mutable guest or privilege escalation",
    )
    ns = config["linux"]["namespaces"]
    require(
        [n for n in ns if n["type"] == "network"] == [{"type": "network"}],
        "isolated network required",
    )
    require(
        [n for n in ns if n["type"] == "user"] == [{"type": "user"}],
        "private user namespace required",
    )
    require(
        config["linux"]["resources"]["memory"]["limit"] == limit,
        "unexpected memory limit",
    )
    require(
        not any(m["destination"].rstrip("/") == "/jit" for m in config["mounts"]),
        "JIT already mounted",
    )
    config["mounts"].append(
        {
            "type": "bind",
            "source": str(cache),
            "destination": "/jit",
            "options": ["bind", "rw", "nodev", "nosuid"],
        }
    )
    config["hooks"] = {
        "createContainer": [
            {
                "path": "/usr/sbin/ip",
                "args": ["ip", "link", "set", "dev", "lo", "up"],
                "env": ["PATH=/usr/bin:/usr/sbin"],
                "timeout": 2,
            }
        ]
    }


def main(args):
    rules = Path(__file__).with_name("release.json")
    require(
        rules.stat().st_uid == 0 and not rules.stat().st_mode & 0o022,
        "operator configuration required",
    )
    policy = json.loads(rules.read_bytes())
    runtime = policy["runtime"]
    require(
        Path(runtime).resolve() == Path(runtime)
        and Path(runtime).stat().st_uid == 0
        and not Path(runtime).stat().st_mode & 0o022,
        "untrusted runtime",
    )
    if args == ["--version"]:
        os.execv(runtime, [runtime, *args])
    require(
        len(args) >= 4
        and args[0] == "--root"
        and args[2] in ("create", "start", "state", "kill", "delete"),
        "unexpected command",
    )
    instance = args[-2] if args[2] == "kill" else args[-1]
    require(re.fullmatch(r"actr-[0-9a-f]{32}", instance), "bad instance")
    bundle = Path(policy["state"]) / instance
    require(
        bundle.resolve() == bundle and Path(args[1]) == bundle / "state",
        "unexpected bundle",
    )
    if args[2] in ("create", "start"):
        launch = json.loads((bundle / "launch.json").read_bytes())
        parent = Path(launch["cgroup"]).parent
        service, key = context(launch, policy, parent)
        credentials = Path("/run/credentials") / parent.name / "deployment.json"
        deployment = json.loads(credentials.read_bytes())
        require(
            deployment["package"]["service"]["sha256"] == policy["package"]
            and deployment.get("pool_package_file"),
            "local service binding required",
        )
        require(
            launch["instance"] == instance and launch["bundle"] == str(bundle),
            "wrong instance",
        )
        here = Path(
            "/sys/fs/cgroup"
            + Path("/proc/self/cgroup").read_text().strip().split("::")[1]
        )
        require(here == parent / "supervisor", "wrong supervisor cgroup")
        require(
            digest((bundle / "config/syd/oci/default.syd-3").read_bytes())
            == policy["policy"],
            "unreviewed policy",
        )
        limit = policy["memory"]
        require(
            int((parent / "memory.max").read_text()) == limit, "unit limit mismatch"
        )
        if args[2] == "create":
            require(
                args[3:-1] == ["--bundle", str(bundle)], "unexpected create options"
            )
            root = Path(policy["cache"])
            require(
                root.resolve() == root and root.is_mount(),
                "dedicated cache volume missing",
            )
            stat = os.statvfs(root)
            require(
                0 < stat.f_blocks * stat.f_frsize <= policy["cache_bytes"],
                "cache volume quota",
            )
            cache = root / (service + "-" + key)
            cache.mkdir(mode=0o700, exist_ok=True)
            require(
                cache.resolve() == cache
                and cache.stat().st_uid == os.geteuid()
                and not cache.stat().st_mode & 0o077,
                "unsafe cache",
            )
            path = bundle / "config.json"
            config = json.loads(path.read_bytes())
            require(
                Path("/sys/fs/cgroup" + config["linux"]["cgroupsPath"])
                == parent / instance,
                "bad OCI cgroup",
            )
            prepare(config, cache, limit)
            image = Path(config["root"]["path"])
            require(
                image.resolve() == image and image.parent == Path(policy["images"]),
                "unexpected image",
            )
            dest = image / "jit"
            dest.mkdir(exist_ok=True)
            require(not dest.is_symlink() and dest.is_dir(), "bad mountpoint")
            with tempfile.NamedTemporaryFile(dir=bundle, delete=False, mode="w") as out:
                json.dump(config, out)
            os.replace(out.name, path)
        else:
            require(
                int((parent / instance / "memory.max").read_text()) == limit,
                "guest limit mismatch",
            )
    os.execv(runtime, [runtime, *args])


if __name__ == "__main__":
    main(sys.argv[1:])
