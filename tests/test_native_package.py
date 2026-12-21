"""The local candidate verifier must never trust an archive's own path names."""
import importlib.machinery
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[1] / "scripts/package-native"
loader = importlib.machinery.SourceFileLoader("package_native", str(SCRIPT))
package = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
loader.exec_module(package)
LINUX = "x86_64-unknown-linux-gnu"
MAC = "aarch64-apple-darwin"
REVISION = "a" * 40


class Candidate(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.path = self.root / "candidate.tar.gz"
        self.files = {name: name.encode() for name in package.FILES}
        record = dict(schema=1, version="0.14.0", cli_version="0.14.0-native.2",
                      target=LINUX, profile="release", features=["native"], revision=REVISION,
                      inputs={name: "b" * 64 for name in package.inputs(["native"])},
                      tools={"cargo_about": "cargo-about 0.9.2"},
                      source="jj", sha256={n: package.sha256(b) for n, b in self.files.items()})
        self.files[package.MANIFEST] = json.dumps(record).encode()

    def test_valid_files_are_reproducible_and_bound_to_the_requested_build(self):
        package.write_archive(self.path, self.files)
        other = self.root / "other.tar.gz"
        package.write_archive(other, self.files)
        self.assertEqual(self.path.read_bytes(), other.read_bytes())
        self.assertEqual(package.verify(self.path, LINUX, ["native"], REVISION), self.files)
        for target, features, revision in [(MAC, ["native"], REVISION),
                                           (LINUX, ["native", "native-lan"], REVISION),
                                           (LINUX, ["native"], "b" * 40)]:
            with self.subTest(target=target, features=features), self.assertRaises(ValueError):
                package.verify(self.path, target, features, revision)

    def mac_archive(self, name, revision, binary):
        path = self.root / name
        files = dict(self.files, parcela=binary)
        record = json.loads(files[package.MANIFEST])
        record.update(target=MAC, revision=revision)
        record["sha256"]["parcela"] = package.sha256(binary)
        files[package.MANIFEST] = json.dumps(record).encode()
        package.write_archive(path, files)
        return path

    def test_macos_guest_stages_both_builds_in_order_and_only_the_two_fixtures(self):
        previous = self.mac_archive("previous build", REVISION, b"first")
        new = self.mac_archive("new build", "c" * 40, b"second")
        dest = self.root / "guest"
        args = [str(SCRIPT), "--macos-guest", str(previous), str(new), "--extract-to", str(dest)]
        # Exercise the real fixture compiler on the builder's own architecture.
        run = package.run

        def compile_fixture(*cmd):
            self.assertEqual(cmd[:5], ("rustc", "--edition=2024", "-O", "--target", MAC))
            self.assertEqual(cmd[5], SCRIPT.parent / "live/native-macos-app.rs")
            if sys.platform == "darwin" and os.uname().machine == "arm64":
                return run(*cmd)
            return run(*cmd[:3], *cmd[5:])

        with (patch.object(sys, "argv", args), patch.object(sys, "stdout", new_callable=io.StringIO) as out,
              patch.object(package.os, "geteuid", return_value=1000),
              patch.object(package, "host", return_value=MAC),
              patch.object(package, "run", side_effect=compile_fixture)):
            package.main()
        report = json.loads(out.getvalue())
        self.assertEqual(report["revisions"], {"parcela": REVISION, "parcela-next": "c" * 40})
        self.assertEqual((dest / "parcela").read_bytes(), b"first")
        self.assertEqual((dest / "parcela-next").read_bytes(), b"second")
        self.assertEqual((dest / "native-macos-guest.sh").read_bytes(),
                         (SCRIPT.parent / "live/native-macos-guest.sh").read_bytes())
        self.assertEqual({p.name for p in dest.iterdir()},
                         {"parcela", "parcela-next", "native-macos-guest.sh", "native-macos-app"})
        self.assertEqual(report["sha256"], {p.name: package.sha256(p.read_bytes()) for p in dest.iterdir()})
        for path in dest.iterdir():
            self.assertEqual(path.stat().st_mode & 0o777, 0o755)

    def test_macos_guest_rejects_wrong_host_duplicate_or_changed_build_before_compiling(self):
        previous = self.mac_archive("previous", REVISION, b"first")
        other = self.mac_archive("other", "c" * 40, b"first")
        dest = self.root / "guest"
        package.write_archive(self.path, self.files)
        with patch.object(package, "run") as compile_fixture:
            for target, second, reason in [(LINUX, other, "Apple silicon"),
                                           (MAC, self.path, "provenance"),
                                           (MAC, other, "distinct")]:
                with self.subTest(reason=reason), self.assertRaisesRegex(ValueError, reason):
                    package.macos_guest([previous, second], dest, target)
            other.write_bytes(b"damaged")
            with self.assertRaisesRegex(ValueError, "checksum"):
                package.macos_guest([previous, other], dest, MAC)
            compile_fixture.assert_not_called()
        self.assertFalse(dest.exists())

    def test_checks_both_file_and_archive_digests(self):
        self.files["parcela"] = b"substitution"
        package.write_archive(self.path, self.files)
        with self.assertRaisesRegex(ValueError, "digest"):
            package.verify(self.path, LINUX, ["native"])
        self.path.write_bytes(self.path.read_bytes() + b"changed")
        with self.assertRaisesRegex(ValueError, "checksum"):
            package.verify(self.path, LINUX, ["native"])

    def test_rejects_extra_duplicate_traversal_and_symlink_members(self):
        for index, (extra, kind) in enumerate([
            ("guest.der", tarfile.REGTYPE), ("parcela", tarfile.REGTYPE),
            ("../parcela", tarfile.REGTYPE), ("parcela", tarfile.SYMTYPE)
        ]):
            with self.subTest(extra=extra, kind=kind):
                path = self.root / f"broken-{index}.tar.gz"
                with tarfile.open(path, "w:gz") as bundle:
                    for name, data in [*self.files.items(), (extra, b"x")]:
                        info = tarfile.TarInfo(name)
                        info.mode, info.size = package.mode(name), len(data)
                        if name == "parcela":
                            info.type = kind
                        bundle.addfile(info, io.BytesIO(data))
                digest = package.sha256(path.read_bytes())
                Path(f"{path}.sha256").write_text(f"{digest}  {path.name}\n")
                with self.assertRaises(ValueError):
                    package.verify(path, LINUX, ["native"])

    def test_rejects_fixture_features_and_optional_mac_builds(self):
        for feature in ["", "private-ingress", "tailnet-fixture", "native,native", "native-lan,"]:
            with self.assertRaises(ValueError):
                package.select_features(LINUX, feature)
        with self.assertRaises(ValueError):
            package.select_features(MAC, "native-tailnet")
        self.assertEqual(package.select_features(LINUX, "native-tailnet,native-lan"),
                         ["native", "native-lan", "native-tailnet"])

    def test_core_archive_has_no_cargo_feature_switch(self):
        core = package.select_features(LINUX, "native")
        self.assertEqual(core, ["native"])
        options = package.cargo_options(LINUX, core)
        self.assertNotIn("--features", options)
        private = package.select_features(LINUX, "native-tailnet,native-lan")
        self.assertEqual(package.cargo_options(LINUX, private),
                         options + ["--features", "native-lan,native-tailnet"])

    def test_build_refuses_the_actual_vm_substitution_and_guest_key(self):
        edge = self.root / "src/machine/edge"
        transport = self.root / "transport/tsnet"
        edge.mkdir(parents=True)
        transport.mkdir(parents=True)
        (edge / "device.rs").touch()
        (transport / "build.tags").write_text("ts_omit_logtail")
        build = transport / "build.rs"
        build.write_bytes((package.ROOT / "tests/fixtures/embedded/build.rs").read_bytes())
        with patch.object(package, "ROOT", self.root):
            with self.assertRaisesRegex(ValueError, "synthetic SDK"):
                package.check_sources()
            build.write_text("")
            (edge / "guest.der").touch()
            with self.assertRaisesRegex(ValueError, "guest issuer"):
                package.check_sources()

    def test_cli_rejects_invalid_input_before_build_or_extraction(self):
        for args in [["--extract-to", str(self.root / "output")], ["--revision", "main"],
                     ["--features", "tailnet-fixture"], ["--target", LINUX]]:
            with self.subTest(args=args):
                attempt = subprocess.run([sys.executable, SCRIPT, *args], capture_output=True)
                self.assertNotEqual(attempt.returncode, 0)
                self.assertNotIn(b"Traceback", attempt.stderr)
        self.assertFalse((self.root / "output").exists())

    def test_no_overwrite_or_execution_when_extracting(self):
        dest = self.root / "unpacked"
        package.write_archive(self.path, self.files)
        args = [str(SCRIPT), "--verify", str(self.path), "--extract-to", str(dest)]
        with (patch.object(sys, "argv", args), patch.object(sys, "stdout"),
              patch.object(package.os, "geteuid", return_value=1000),
              patch.object(package, "host", return_value=LINUX)):
            package.main()
            self.assertEqual({f.name: f.read_bytes() for f in dest.iterdir()}, self.files)
            self.assertEqual((dest / "parcela").stat().st_mode & 0o777, 0o755)
            (dest / "parcela").write_text("keep")
            with self.assertRaises(FileExistsError):
                package.main()
            self.assertEqual((dest / "parcela").read_text(), "keep")

    @unittest.skipUnless(sys.platform == "linux" and os.geteuid() != 0,
                         "Linux VM checks require an unprivileged builder")
    def test_vm_runners_bind_the_release_variant_before_guest_setup(self):
        # An absent kernel stops even a valid invocation before staging a guest.
        # Run outside the checkout so relative archive paths have to survive.
        env = dict(os.environ, KERNEL=str(self.root / "absent"), TMPDIR=str(self.root),
                   vm_archive="ambient", core_archive="ambient", candidate="ambient", archive="1")

        def check(name, args, message, digest=None):
            result = subprocess.run([SCRIPT.parent / f"check-{name}-vm", *args],
                                    env=env, cwd=self.root, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(message, result.stderr)
            if digest:
                self.assertIn(digest, result.stdout)
            else:
                self.assertEqual(result.stdout, "")

        core = self.path
        optional = self.root / "optional archive.tar.gz"
        record = json.loads(self.files[package.MANIFEST])
        record["target"] = package.host()
        for path, features in [(core, ["native"]), (optional, ["native", "native-lan", "native-tailnet"])]:
            record["features"] = features
            record["inputs"] = {name: "b" * 64 for name in package.inputs(features)}
            if "native-tailnet" in features:
                record["tools"]["go"] = "test"
            self.files[package.MANIFEST] = json.dumps(record).encode()
            package.write_archive(path, self.files)

        packages = ["bootstrap", "python", "openssl"]
        stopped = "Need a readable KERNEL"
        for name, args, expected in [
            ("native-core", [SCRIPT, *packages], core),
            ("native-browser", ["--late", *packages], core),
            ("native-budget", packages, core),
            ("native-suspend", packages, core),
            ("native-cutover", ["--browsers", SCRIPT, *packages, "sudo"], core),
            ("install", packages, optional),
            ("native-lan", ["--browsers", *packages, "avahi", "libdaemon", "expat"], optional),
            ("native-live-device", packages, optional),
        ]:
            with self.subTest(runner=name):
                prefix = "build" if name == "native-live-device" else "--archive"
                other = optional if expected == core else core
                check(name, [prefix, expected.name, *args], stopped, package.sha256(expected.read_bytes()))
                check(name, [prefix, other.name, *args], "candidate provenance")
                if prefix == "--archive":
                    check(name, args, stopped)

        previous = self.root / "previous native"
        previous.write_bytes(self.files["parcela"])
        previous.chmod(0o755)
        upgrade = ["--archive", core.name, previous.name, *packages]
        headless = ["--archive", optional.name, "--headless", previous.name, *packages]
        check("native-lifecycle", headless, "previous native binary must differ")
        check("native-lifecycle", upgrade, "previous native binary must differ")
        previous.write_bytes(b"earlier candidate")
        check("native-lifecycle", upgrade, stopped, package.sha256(core.read_bytes()))
        check("native-lifecycle", headless, stopped, package.sha256(optional.read_bytes()))
        check("native-lifecycle", ["--archive", core.name, "--headless", previous.name, *packages], "candidate provenance")
        check("native-lifecycle", ["--archive", optional.name, previous.name, *packages], "candidate provenance")
        check("native-lifecycle", ["--archive", core.name, *packages], "PREVIOUS_NATIVE_BINARY")
        check("native-lifecycle", ["--archive", core.name, "--headless", *packages], "PREVIOUS_NATIVE_BINARY")
        check("native-lifecycle", ["--headless", *upgrade], "use --archive PATH")
        check("native-lifecycle", packages, stopped)
        check("native-lifecycle", ["--headless", *packages], stopped)
        check("install", ["--tailnet-archive", *packages], "use --archive PATH")
        check("install", ["--archive", "", *packages], "--archive requires")
        check("native-browser", ["--late", "--archive", core.name, *packages], "use --archive PATH")
        check("native-lan", ["--browsers", "--archive", optional.name, *packages], "use --archive PATH")
        core.write_bytes(core.read_bytes() + b"changed")
        check("native-lifecycle", upgrade, "checksum mismatch")
        check("native-budget", ["--archive", core.name, *packages], "checksum mismatch")

    def test_notices_include_exact_source_and_complete_upstream_attributions(self):
        (self.root / "LICENSE").write_text("component copyright")
        (self.root / "NOTICE").write_text("complete attribution")
        crate = dict(name="aws-lc-sys", version="0.48.0", id="crate",
                     source="registry+https://github.com/rust-lang/crates.io-index",
                     manifest_path=str(self.root / "Cargo.toml"))
        report = dict(crates=[{"package": crate}], licenses=[
            dict(name="ISC License", id="ISC", text="terms", used_by=[{"crate": crate}])])
        text = package.rust_notices(report)
        for expected in ["terms", "component copyright", "complete attribution",
                         "https://crates.io/api/v1/crates/aws-lc-sys/0.48.0/download"]:
            self.assertIn(expected, text)
        self.assertNotIn(str(self.root), text)
        crate["source"] = None
        with self.assertRaisesRegex(ValueError, "exact upstream source"):
            package.rust_notices(report)
