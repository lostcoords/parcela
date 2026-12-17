"""Single-use approval experiment for scripts/check-pr-vm's trusted fixture only.

No network, credentials, persistent grants, commands or real PR execution.
One process represents the trusted controller. Restarting it loses all grants.
"""
import hashlib
import json
import secrets
import sys
import threading
import time
from dataclasses import dataclass
from pathlib import Path

# -I ignores the checkout and PYTHONPATH. Import only the trusted sibling.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from inspect_pr import inspect


@dataclass(frozen=True)
class Plan:
    diff: bytes
    kernel: bytes
    initrd: bytes
    launcher: bytes
    policy: tuple


class Controller:
    """An authenticated maintainer is simulated by the fixed test driver."""

    def __init__(self):
        self.lock = threading.Lock()
        self.pending = None

    def confirm(self, reviewer, plan, *, confirmed):
        if confirmed is not True or type(reviewer) is not int or reviewer != 45:
            raise PermissionError("explicit maintainer approval required")
        with self.lock:
            ticket = secrets.token_urlsafe()
            self.pending = (ticket, reviewer, plan, time.clock_gettime(time.CLOCK_BOOTTIME) + 60)
            return ticket

    def consume(self, ticket, reviewer, plan, *, authorized):
        with self.lock:
            pending = self.pending
            if pending is None or not secrets.compare_digest(ticket, pending[0]):
                raise PermissionError("missing or spent approval")
            # Spend even on a mismatch. Reverting a push must not revive a grant.
            self.pending = None
            _, owner, reviewed, expiry = pending
            if (authorized is not True or type(reviewer) is not int
                    or reviewer != owner or plan != reviewed
                    or time.clock_gettime(time.CLOCK_BOOTTIME) >= expiry):
                raise PermissionError("review again")


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").digest()


def snapshot(staging, kernel):
    pr = json.loads((staging / "current.json").read_bytes())
    identity = inspect(pr, repo=123, author=765, number=42, base="main")
    if identity != json.loads((staging / "previous.json").read_bytes())["identity"]:
        raise PermissionError("review changed")
    scripts = Path(__file__).resolve().parents[2] / "scripts"
    return Plan(
        json.dumps(identity, sort_keys=True).encode(),
        digest(kernel), digest(staging / "root.cpio"),
        b"".join(digest(scripts / name) for name in (
            "check-pr-vm", "live/review_guard.py", "live/pr-check.sh",
            "live/arch-vm.sh", "live/pr-guest.sh",
        )) + digest(Path(__file__)) + digest(Path(__file__).with_name("inspect_pr.py")),
        ("web", "no-nic", "no-disk", 1, 3072, 20),
    )


if __name__ == "__main__":
    staging, kernel = map(Path, sys.argv[1:])
    controller = Controller()
    reviewed = snapshot(staging, kernel)
    ticket = controller.confirm(45, reviewed, confirmed=True)
    actual = snapshot(staging, kernel)
    controller.consume(ticket, 45, actual, authorized=True)
    try:
        controller.consume(ticket, 45, actual, authorized=True)
    except PermissionError:
        print("PASS one-use synthetic approval bound to diff, launcher, kernel and guest image")
    else:
        raise SystemExit("accepted a spent approval")
