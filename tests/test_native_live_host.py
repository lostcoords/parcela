"""Offline checks for the opt-in live dashboard fixture. No key or network required."""
from contextlib import contextmanager
import importlib.util
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "live_host", Path(__file__).resolve().parents[1] / "scripts/live/native-live-host.py")
host = importlib.util.module_from_spec(spec)
spec.loader.exec_module(host)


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
