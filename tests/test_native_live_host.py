"""Offline checks for the opt-in live dashboard fixture. No key or network required."""
from contextlib import contextmanager
import importlib.util
import io
import json
import os
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "live_host", Path(__file__).resolve().parents[1] / "scripts/live/native-live-host.py")
host = importlib.util.module_from_spec(spec)
spec.loader.exec_module(host)


def guest_module():
    # Load only the test helpers normally copied to the guest's initrd.
    directory = Path(host.__file__).parent
    with patch.dict(sys.modules):
        for name in ("accounts", "device", "live-device"):
            spec = importlib.util.spec_from_file_location(name, directory / f"native-{name}.py")
            module = sys.modules[name] = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(module)
    module.send = lambda *args, **values: None
    module.wait = lambda *args: {}
    return module


class DeviceProofTest(unittest.TestCase):
    def test_only_a_single_private_regular_input_is_read(self):
        with tempfile.TemporaryDirectory() as tmp:
            key = Path(tmp) / "auth"
            sample = "tskey-auth-" + "fixture" * 4
            key.write_text(sample + "\n")
            key.chmod(0o600)
            self.assertEqual(host.read_key(key), sample)
            key.chmod(0o640)
            with self.assertRaises(AssertionError):
                host.read_key(key)
            key.chmod(0o600)
            other = key.with_name("other")
            other.symlink_to(key)
            with self.assertRaises(OSError):
                host.read_key(other)
            other.unlink()
            other.hardlink_to(key)
            with self.assertRaises(AssertionError):
                host.read_key(key)
            other.unlink()
            for value in ("", "short", sample + "\n" + sample, sample + "x" * 500):
                key.write_text(value)
                with self.assertRaises(AssertionError):
                    host.read_key(key)

    def test_dedicated_tag_must_be_unused_before_enrollment_and_unique_after(self):
        tag = "tag:fixture"
        peer = dict(ID="device", Tags=[tag], DNSName="approved.example", TailscaleIPs=[])
        status = dict(BackendState="Running", CurrentTailnet=dict(Name="test", StableID="test-id"),
                      Self=dict(Online=True, ID="browser", UserID=12), Peer={})
        def observe(node):
            output = io.StringIO()
            with patch("subprocess.check_output", return_value=json.dumps(status).encode()), \
                    patch("sys.stdin", io.StringIO(json.dumps([node, tag]))), patch("sys.stdout", output):
                exec(host.STATUS, {})
            return json.loads(output.getvalue())

        self.assertNotIn("match", observe(None))
        status["Peer"]["one"] = peer
        with self.assertRaises(AssertionError):
            observe(None)
        self.assertEqual(observe("device")["match"]["host"], "approved.example")
        status["Peer"]["two"] = dict(peer, ID="another")
        with self.assertRaises(AssertionError):
            observe("device")

    def test_receipt_requires_both_clients_to_agree_on_the_enrollment(self):
        name = "parcela-" + "a" * 16
        me = dict(name="test", stable="test-id", node="browser", user=12)
        opts = SimpleNamespace(tag="tag:fixture")
        device = dict(node="guest", fqdn=name + ".test.ts.net", tailnet="test-id", ips=["100.64.77.1"])
        receipt = dict(name=name, device=device)
        match = dict(host=device["fqdn"], ips=device["ips"], tags=[opts.tag])
        with patch.object(host, "status", return_value=dict(me, match=match)) as status:
            host.verify_receipt(opts, me, receipt)
            status.assert_called_once_with(opts, device["node"])
        for seen in [dict(me, node="different", match=match), dict(me, match=dict(match, tags=[])),
                     dict(me, match=dict(match, tags=[opts.tag, "tag:extra"])),
                     dict(me, match=dict(match, ips=["100.64.77.2"])),
                     dict(me, match=dict(match, host="another.test.ts.net"))]:
            with patch.object(host, "status", return_value=seen), self.assertRaises(AssertionError):
                host.verify_receipt(opts, me, receipt)

    def test_changed_disk_and_receipt_block_cleanup(self):
        with tempfile.TemporaryDirectory() as tmp:
            opts = SimpleNamespace(state=Path(tmp))
            disk = opts.state / "disk"
            with patch.object(host, "DISK", 24):
                umask = os.umask(0o077)
                try:
                    for i in range(2):
                        with disk.open("xb") as f:
                            f.truncate(24)
                            if i == 0:
                                host.check_disk(opts, disk, f.fileno(), True)
                                disk.rename(opts.state / "original")
                            else:
                                with self.assertRaises(AssertionError):
                                    host.check_disk(opts, disk, f.fileno(), False)
                    record = opts.state / "receipt"
                    host.pin(record, {"name": "first"}, True)
                    with self.assertRaises(AssertionError):
                        host.pin(record, {"name": "second"}, False)
                finally:
                    os.umask(umask)

    def test_retry_pending_removal_never_enters_enrollment(self):
        guest = guest_module()
        pending = dict(name="pinned", device={"node": "guest"}, logout="unconfirmed")
        for outcome in ("logged_out", "unconfirmed", "operator_confirmed"):
            with (patch.object(guest, "operator") as enroll,
                  patch.object(guest, "uninstall", side_effect=[pending, dict(pending, logout=outcome)])):
                if outcome == "logged_out":
                    self.assertEqual(guest.retire(), "signed_out")
                else:
                    with self.assertRaises(AssertionError):
                        guest.retire()
                enroll.assert_not_called()

    def test_retirement_recovers_only_the_pinned_record_without_input(self):
        guest = guest_module()
        attempt = dict(name="pinned", device=None)
        recovered = dict(name="pinned", device={"node": "guest"})
        with (patch.object(guest, "operator", return_value=recovered) as enroll,
              patch.object(guest, "uninstall", side_effect=[attempt, recovered, dict(recovered, logout="logged_out")])):
            self.assertEqual(guest.retire(), "signed_out")
            enroll.assert_called_once_with("--enroll-tailnet")
        with (patch.object(guest, "operator", return_value=dict(recovered, name="another")),
              patch.object(guest, "uninstall", return_value=attempt) as remove, self.assertRaises(AssertionError)):
            guest.retire()
        remove.assert_called_once_with("--plan")

    def test_lost_receipt_retires_same_disk_without_retrying_key(self):
        opts = SimpleNamespace(key_file="unused")
        actions = []

        @contextmanager
        def fake_boot(opts, mode):
            actions.append(mode)

            def receive(action):
                actions.append(action)
                if action == "receipt":
                    raise EOFError()

            yield lambda action, **_: actions.append(action), receive

        with (patch.object(host, "boot", fake_boot), patch.object(host, "retire") as retire,
              patch.object(host, "read_key", return_value="fixture") as read):
            with self.assertRaises(EOFError):
                host.exercise(opts, self.fail, {})
            self.assertEqual(actions, ["install", "local", "install", "receipt"])
            retire.assert_called_once_with(opts)
            read.assert_called_once()
            retire.reset_mock()
            read.side_effect = PermissionError
            with self.assertRaises(PermissionError):
                host.exercise(opts, self.fail, {})
            retire.assert_not_called()
