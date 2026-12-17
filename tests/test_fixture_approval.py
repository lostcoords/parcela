"""Linux offline guest approval. No test launches a guest or contacts GitHub."""
import concurrent.futures
import importlib.util
import sys
import unittest
from dataclasses import replace
from pathlib import Path
from unittest.mock import patch

EXAMPLE = Path(__file__).resolve().parents[1] / "examples/pr-review"
spec = importlib.util.spec_from_file_location("fixture_approval", EXAMPLE / "fixture_approval.py")
gate = importlib.util.module_from_spec(spec)
with patch.object(sys, "path", sys.path.copy()):
    spec.loader.exec_module(gate)


@unittest.skipUnless(sys.platform == "linux", "guest controller requires CLOCK_BOOTTIME")
class Approval(unittest.TestCase):
    def setUp(self):
        self.controller = gate.Controller()
        self.plan = gate.Plan(b"commits", b"kernel", b"initrd", b"launcher", ("web", 20))

    def test_approval_is_explicit_and_fails_closed_on_changes(self):
        for user, choice in [(45, False), (765, True), (45, "true")]:
            with self.assertRaises(PermissionError):
                self.controller.confirm(user, self.plan, confirmed=choice)
        for change in [
            {"reviewer": 765}, {"authorized": False},
            *({"plan": replace(self.plan, **{key: b"other"})}
              for key in ("diff", "kernel", "initrd", "launcher")),
            {"plan": replace(self.plan, policy=("web", 21))},
        ]:
            ticket = self.controller.confirm(45, self.plan, confirmed=True)
            args = dict(reviewer=45, plan=self.plan, authorized=True)
            with self.assertRaises(PermissionError):
                self.controller.consume(ticket, **(args | change))
            with self.assertRaises(PermissionError):
                self.controller.consume(ticket, **args)

    def test_deadline_restart_and_concurrent_redemption(self):
        with patch.object(gate.time, "clock_gettime", side_effect=[10, 70]):
            ticket = self.controller.confirm(45, self.plan, confirmed=True)
            with self.assertRaises(PermissionError):
                self.controller.consume(ticket, 45, self.plan, authorized=True)
        ticket = self.controller.confirm(45, self.plan, confirmed=True)
        with self.assertRaises(PermissionError):
            gate.Controller().consume(ticket, 45, self.plan, authorized=True)

        def redeem(_):
            try:
                self.controller.consume(ticket, 45, self.plan, authorized=True)
                return True
            except PermissionError:
                return False

        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            self.assertEqual(sum(pool.map(redeem, range(12))), 1)
