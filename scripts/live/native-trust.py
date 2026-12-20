#!/usr/bin/python3 -I
"""Run only as the test service in the disposable Arch trust VM."""

import hashlib
import json
import os
from pathlib import Path
import shlex
import signal
import subprocess

if not (
    os.geteuid() == 0
    and os.getppid() == 1
    and __file__ == "/check"
    and "parcelavm" in Path("/proc/cmdline").read_text().split()
    and os.listdir("/sys/class/net") == ["lo"]
):
    raise SystemExit("requires the disposable Parcela VM")

os.environ.clear()
os.environ.update(PATH="/usr/local/bin:/usr/bin", HOME="/root", PARCELA_NO_TRUST="1", LC_ALL="C")
for directory in ("/var/tmp", "/var/log", "/var/lib", "/usr/local/bin"):
    Path(directory).mkdir(parents=True, exist_ok=True)
for directory in ("/tmp", "/var/tmp"):
    os.chmod(directory, 0o1777)
subprocess.run(["ip", "link", "set", "lo", "up"], check=True)
subprocess.run(["useradd", "-m", "tester"], check=True)
os.chmod("/usr/bin/sudo", 0o4755)  # Non-root package extraction drops setuid.
stage = "/opt/parcela/staging/parcela"
plan = json.loads(subprocess.check_output([
    stage, "--json", "install", "--account", "tester", "--port", "32443",
]))
digest = plan["trust"]["fingerprint"]
user = [
    "setpriv", "--reuid=tester", "--regid=tester", "--init-groups",
    "env", "HOME=/home/tester", "USER=tester",
]
cert = Path("/etc/parcela/root.crt")
trust = [*user, "parcela", "trust"]
assert subprocess.check_output([*trust, "--export"]) == cert.read_bytes()
der = subprocess.check_output(["openssl", "x509", "-in", cert, "-outform", "DER"])
assert hashlib.sha256(der).hexdigest() == digest
verify = ["openssl", "verify", str(cert)]


def terminal(command, answers=()):
    # script gives sudo a controlling terminal. Reply only after each
    # expected prompt, so an unexpected password request fails the test.
    signal.alarm(15)
    with subprocess.Popen(
        ["script", "-qefc", shlex.join(command), "/dev/null"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    ) as child:
        output = b""
        for prompt, answer in answers:
            while prompt not in output:
                chunk = child.stdout.read1()
                assert chunk, output
                output += chunk
            child.stdin.write(answer + b"\n")
            child.stdin.flush()
        tail, _ = child.communicate(timeout=10)
        signal.alarm(0)
        return subprocess.CompletedProcess(command, child.returncode, output + tail)


disabled = b"disabled by PARCELA_NO_TRUST"
for args in ([], ["--remove", digest]):
    result = terminal([*trust, *args])
    assert result.returncode and disabled in result.stdout, result
print("PASS exported the guest CA and refused terminal changes with PARCELA_NO_TRUST", flush=True)

# Only the guest test user's explicit trust commands can change the store.
# The host driver, installation and all other tests retain PARCELA_NO_TRUST.
trust = [*user, "env", "-u", "PARCELA_NO_TRUST", "parcela", "trust"]
password = b"disposable-vm-only"
subprocess.run(["chpasswd"], input=b"tester:" + password + b"\n", check=True)
prompt = b"password for tester:"
confirm = b"enter its final 12 digits"
suffix = digest[-12:].encode()
wrong_suffix = (b"0" if suffix[:1] != b"0" else b"1") + suffix[1:]
policy = Path("/etc/sudoers.d/parcela-test")
anchor = Path("/etc/ca-certificates/trust-source/anchors") / f"parcela-{digest}.crt"


def check_store(trusted):
    assert anchor.exists() == trusted
    if trusted:
        assert anchor.read_bytes() == cert.read_bytes()
    result = subprocess.run(verify, capture_output=True)
    if trusted:
        assert result.returncode == 0, result
    else:
        assert result.returncode and b"self-signed certificate" in result.stderr, result


check_store(False)
for tag in ("PASSWD", "NOPASSWD"):
    policy.write_text(
        "Defaults passwd_tries=1\n"
        f"tester ALL=(root) {tag}: /opt/parcela/bin/parcela _trust *\n"
    )
    policy.chmod(0o440)
    auth = [(prompt, password)] if tag == "PASSWD" else []
    if auth:
        denied = terminal(trust, [(prompt, b"incorrect")])
        assert denied.returncode and confirm not in denied.stdout, denied
        check_store(False)

    for installing in (True, False):
        command = trust if installing else [*trust, "--remove", digest]
        canceled = terminal(command, [*auth, (confirm, wrong_suffix)])
        assert canceled.returncode and b"trust change canceled" in canceled.stdout, canceled
        check_store(not installing)

        approved = terminal(command, [*auth, (confirm, suffix)])
        assert approved.returncode == 0 and digest.encode() in approved.stdout, approved
        assert approved.stdout.count(prompt) == len(auth), approved
        check_store(installing)

        repeated = terminal(command)
        assert repeated.returncode == 0, repeated
        assert confirm not in repeated.stdout and prompt not in repeated.stdout, repeated
        check_store(installing)
    print(f"PASS {tag} confirmation, cancellation, installation, removal and repeat", flush=True)

print("PARCELA-TRUST-COMPLETE", flush=True)
