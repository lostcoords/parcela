import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


EXAMPLE = Path(__file__).resolve().parents[1] / "examples/pr-review"


class PullRequestInspection(unittest.TestCase):
    def setUp(self):
        self.pr = json.loads((EXAMPLE / "request.json").read_text())

    def inspect(self, *flags):
        return subprocess.run(
            [sys.executable, "-I", str(EXAMPLE / "inspect_pr.py"), "--repo-id", "123",
             "--author-id", "765", "--number", "42", "--base", "main", *flags],
            input=json.dumps(self.pr), capture_output=True, text=True, timeout=5,
        )

    def test_ignores_free_text_and_never_grants_execution(self):
        self.pr.update(title="untrusted", body="/preview", labels=[{"name": "approved"}])
        self.pr["head"]["ref"] = "untrusted"
        result = self.inspect()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout)["execution"], "disabled")
        self.assertNotIn("untrusted", result.stdout + result.stderr)

    def test_rejects_unexpected_or_missing_identities(self):
        for field, value in [
            ("number", 43), ("state", "closed"), ("draft", True), ("draft", 0),
            ("user.id", 999), ("user.id", 765.0), ("user.id", "765"),
            ("head.repo", None), ("head.repo.id", 999), ("base.repo.id", 999),
            ("base.ref", "feature"), ("head.sha", "untrusted"), ("base.sha", "0" * 40),
        ]:
            with self.subTest(field=field):
                self.pr = json.loads((EXAMPLE / "request.json").read_text())
                node = self.pr
                *path, key = field.split(".")
                for part in path:
                    node = node[part]
                node[key] = value
                result = self.inspect()
                self.assertEqual(result.returncode, 1)
                self.assertEqual(result.stdout, "")
                self.assertNotIn("untrusted", result.stderr)

    def test_both_ends_of_the_diff_must_still_match(self):
        with tempfile.TemporaryDirectory() as tmp:
            previous = Path(tmp) / "previous.json"
            previous.write_text(self.inspect().stdout)
            args = ["--previous", str(previous)]
            self.assertEqual(self.inspect(*args).returncode, 0)
            for side in ("head", "base"):
                original = self.pr[side]["sha"]
                self.pr[side]["sha"] = "c" * 40
                self.assertEqual(self.inspect(*args).returncode, 1)
                self.pr[side]["sha"] = original
