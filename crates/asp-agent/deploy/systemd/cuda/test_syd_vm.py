import copy
from pathlib import Path
import unittest, uuid
from syd_vm import context, prepare


class Test(unittest.TestCase):
    def test_context(self):
        unit = Path(f"/system.slice/asp-workload@{uuid.uuid4()}.service")
        policy = dict(
            package="1" * 64, driver="1", gpu="one", runtime_id="one", policy="test"
        )
        launch = dict(
            standard_cuda=policy["package"], cgroup=str(unit / "abc"), instance="abc"
        )
        a = context(launch, policy, unit)
        for k in ("driver", "gpu", "runtime_id", "policy"):
            self.assertNotEqual(a, context(launch, {**policy, k: "different"}, unit))
        with self.assertRaises(RuntimeError):
            context(launch, {**policy, "package": "2" * 64}, unit)

    def test_mount(self):
        c = dict(
            root=dict(readonly=True),
            linux=dict(
                namespaces=[dict(type="network"), dict(type="user")],
                resources=dict(memory=dict(limit=100)),
            ),
            mounts=[],
            process=dict(noNewPrivileges=True),
        )
        for ns in (
            [],
            [dict(type="network", path="/proc/1/ns/net"), dict(type="user")],
        ):
            d = copy.deepcopy(c)
            d["linux"]["namespaces"] = ns
            with self.assertRaises(RuntimeError):
                prepare(d, "/cache", 100)
        with self.assertRaises(RuntimeError):
            prepare(c, "/cache", 99)
        prepare(c, "/cache", 100)
        self.assertEqual(c["mounts"][0]["destination"], "/jit")
        self.assertEqual(c["hooks"]["createContainer"][0]["args"][-2:], ["lo", "up"])
        with self.assertRaises(RuntimeError):
            prepare(c, "/cache", 100)
