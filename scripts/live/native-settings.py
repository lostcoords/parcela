"""Owner defaults and resource continuity, only in the signed install guest."""
from concurrent.futures import ThreadPoolExecutor
import importlib
import json
import os
from pathlib import Path
import pwd
import subprocess

if not (__debug__ and __name__ == "__main__" and Path(__file__) == Path("/native-settings.py")
        and pwd.getpwuid(os.getuid()).pw_name == "alice" and Path.home() == Path("/home/alice")
        and "parcelavm" in Path("/proc/cmdline").read_text().split()):
    raise SystemExit("Run only as Alice in the disposable install guest")

guest = importlib.import_module("native-worktrees")
home = Path.home()
config = home / ".config/parcela/config.yaml"
config.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
assert not config.exists() and not config.is_symlink()


def write_config(text):
    with config.open("w") as stream:
        os.fchmod(stream.fileno(), 0o600)
        stream.write("version: 1\n" + text)


def checkout(name):
    folder = home / name
    folder.mkdir(mode=0o700)
    (folder / "parcela.yaml").write_text(guest.MANIFEST.replace("project: moved", "project: " + name))
    return folder


def start(folder):
    result = subprocess.run([guest.CLI, "--json", "-C", str(folder), "up"],
                            capture_output=True, text=True, timeout=28)
    return folder, result.returncode, json.loads(result.stderr if result.returncode else result.stdout)


def stop(row):
    result = guest.cli("-w", row["workspace"], "down", "--if-run", row["run"])
    assert result["state"] == "stopped" and not result["active"]


def data_dir(row):
    record = home / ".local/share/parcela/resources" / (row["workspace"] + ".json")
    return Path(json.loads(record.read_text())["data"])


assert guest.cli("doctor")["account_settings"]["status"] == "default"
a, b = checkout("settings-a"), checkout("settings-b")
write_config("data_location: home\nmax_runs: 1\n")
diagnosis = guest.cli("doctor")
assert diagnosis["max_runs"] == 2 and diagnosis["account_settings"]["max_runs"] == 1
assert diagnosis["account_settings"]["reserved_runs"] == 0
with ThreadPoolExecutor(max_workers=2) as pool:
    results = list(pool.map(start, [a, b]))
winner, = [r for r in results if not r[1]]
loser, = [r for r in results if r[1]]
assert "personal_run_limit" in loser[2]["error"], loser
folder, _, running = winner
guest.check_https(running)
full = guest.cli("doctor")
assert full["account_settings"]["reserved_runs"] == 1
assert "pending, active and closing" in full["next"]
uid, run = running["workspace"], running["run"]
data = home / ".local/share/parcela/workspaces" / uid / "data"
assert running["data_location"] == "home" and data_dir(running) == data
assert not (Path(running["environment_file"]).parent / "data").exists()
assert (data / "count").read_text() == "started\n"
(data / "owner-file").write_text("keep")

write_config("max_runs: 3\n")
invalid = guest.cli("doctor")
assert not invalid["ready"] and invalid["reason"] == "account_config_invalid"
assert "max_runs" in invalid["account_settings"]["error"]
same = guest.cli("-C", folder, "up")
assert same["owner_pid"] == running["owner_pid"] and same["run"] == run
guest.check_https(same)
guest.cli("-C", loser[0], "up", failure="account_config")
stop(same)
write_config("data_location: installation\n")
resumed = guest.cli("-C", folder, "up")
assert resumed["workspace"] == uid and resumed["run"] != run
assert resumed["data_location"] == "home" and data_dir(resumed) == data
assert (data / "owner-file").read_text() == "keep" and (data / "count").read_text() == "started\n"
fresh = guest.cli("-C", checkout("settings-fresh"), "up")
assert fresh["data_location"] == "installation"
assert data_dir(fresh) == Path(fresh["environment_file"]).parent / "data"
assert (data_dir(fresh) / "count").read_text() == "started\n"
guest.check_https(resumed)
guest.check_https(fresh)
stop(fresh)
stop(resumed)
config.unlink()
assert guest.cli("doctor")["account_settings"]["status"] == "default"
print("PASS personal run limits serialize concurrent starts, invalid defaults preserve live runs, home data survives changes")
