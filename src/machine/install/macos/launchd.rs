//! The system domain owns two LaunchDaemons. Neither job runs as root.
//! Only the edge has sockets. A pending handover cannot start serving HTTPS.
use super::{
    identities::{EDGE, ISSUER},
    sockets,
};
use crate::machine::{
    install::files::{self, Documents},
    policy::{EXECUTABLE, Machine, admin_directory, admin_file, read_admin},
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

pub const EDGE_JOB: &str = "org.parcela.edge";
pub const ISSUER_JOB: &str = "org.parcela.issuer";
pub const JOBS: [&str; 2] = [EDGE_JOB, ISSUER_JOB];
const LEGACY: [&str; 2] = ["org.parcela.https", "org.parcela.lan"];
const UNITS: &str = "/Library/LaunchDaemons";
const TOOL: &str = "/bin/launchctl";

pub fn plist(label: &str) -> String {
    format!("{UNITS}/{label}.plist")
}

pub fn documents(machine: &Machine) -> Documents {
    let port = machine.local.port;
    let mut sockets = String::from("<key>Sockets</key><dict><key>HTTPS</key><array>\n");
    for (family, address) in [("IPv4", "127.0.0.1"), ("IPv6", "::1")] {
        sockets.push_str(&format!(
            r#"<dict>
<key>SockType</key><string>stream</string>
<key>SockProtocol</key><string>TCP</string>
<key>SockPassive</key><true/>
<key>SockFamily</key><string>{family}</string>
<key>SockNodeName</key><string>{address}</string>
<key>SockServiceName</key><integer>{port}</integer>
</dict>
"#
        ));
    }
    sockets.push_str("</array></dict>\n<key>KeepAlive</key><true/>");
    Documents::from([
        (plist(EDGE_JOB), service(EDGE_JOB, EDGE, "__edge", &sockets)),
        (
            plist(ISSUER_JOB),
            service(
                ISSUER_JOB,
                ISSUER,
                "__issuer",
                "<key>KeepAlive</key><true/>",
            ),
        ),
    ])
}

fn service(label: &str, account: &str, action: &str, behavior: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{label}</string>
<key>Program</key><string>{EXECUTABLE}</string>
<key>ProgramArguments</key><array><string>{EXECUTABLE}</string><string>{action}</string></array>
<key>UserName</key><string>{account}</string>
<key>GroupName</key><string>{account}</string>
<key>InitGroups</key><false/>
<key>WorkingDirectory</key><string>/</string>
<key>EnvironmentVariables</key><dict><key>PATH</key><string>/usr/bin:/bin:/usr/sbin:/sbin</string></dict>
<key>Umask</key><integer>23</integer>
<key>ThrottleInterval</key><integer>2</integer>
<key>HardResourceLimits</key><dict><key>Core</key><integer>0</integer></dict>
{behavior}
</dict></plist>
"#
    )
}

pub fn check_host() -> Result<()> {
    admin_directory(Path::new(UNITS))?;
    admin_directory(Path::new("/private/var/empty"))?;
    for path in [TOOL, "/usr/bin/false"] {
        ensure!(
            admin_file(Path::new(path))?.metadata()?.mode() & 0o100 != 0,
            "system tool {path} must be executable"
        );
    }
    Ok(())
}

fn invoke(args: &[&str]) -> Result<Output> {
    Command::new(TOOL)
        .args(args)
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LC_ALL", "C")
        .output()
        .context("execute launchctl")
}

fn command(args: &[&str]) -> Result<String> {
    let output = invoke(args)?;
    ensure!(
        output.status.success(),
        "launchctl {} failed: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn target(name: &str) -> String {
    format!("system/{name}")
}

fn loaded(name: &str) -> Result<Option<String>> {
    let output = invoke(&["print", &target(name)])?;
    if output.status.code() == Some(113) {
        // ESRCH in the launchd error domain. Other failures, including a
        // permission denial, are never interpreted as an available label.
        return Ok(None);
    }
    ensure!(output.status.success(), "cannot inspect launchd job {name}");
    Ok(Some(String::from_utf8(output.stdout)?))
}

pub fn verify_unit_paths() -> Result<()> {
    admin_directory(Path::new(UNITS))?;
    let disabled = command(&["print-disabled", "system"])?;
    for name in JOBS {
        ensure!(
            !disabled.lines().any(|line| {
                let Some((key, value)) = line.trim().split_once("=>") else {
                    return false;
                };
                key.trim().trim_matches('"') == name && !matches!(value.trim(), "enabled" | "false")
            }),
            "launchd has disabled {name}; review that override before installing"
        );
        ensure!(
            files::inspect(
                &Path::new("/System/Library/LaunchDaemons").join(format!("{name}.plist"))
            )?
            .is_none(),
            "reserved launchd job {name} already exists"
        );
    }
    for name in LEGACY {
        ensure!(
            files::inspect(Path::new(&plist(name)))?.is_none() && loaded(name)?.is_none(),
            "legacy job {name} requires separate removal"
        );
    }
    Ok(())
}

#[derive(Default)]
pub struct Jobs(BTreeMap<&'static str, Option<i32>>);

fn process(text: &str, label: &str) -> Result<Option<i32>> {
    // launchctl's human-readable diagnostic is used only to reject unknown
    // jobs. The running identity and policy are verified by kernel IPC.
    let mut lines = text.lines();
    ensure!(
        lines.next().map(str::trim) == Some(format!("{} = {{", target(label)).as_str()),
        "unexpected launchd service identity for {label}"
    );
    let mut fields = BTreeMap::new();
    let mut depth = 1;
    for line in lines {
        let line = line.trim();
        if line == "}" {
            depth -= 1;
            if depth == 0 {
                break;
            }
        } else if line.ends_with('{') {
            depth += 1;
        } else if depth == 1
            && let Some((k, v)) = line.split_once(" = ")
        {
            fields.insert(k, v);
        }
    }
    ensure!(
        fields.get("path").copied() == Some(plist(label).as_str())
            && fields.get("program").copied() == Some(EXECUTABLE),
        "refusing to operate on an unfamiliar launchd job {label}"
    );
    Ok(fields
        .get("pid")
        .and_then(|pid| pid.parse().ok())
        .filter(|pid| *pid > 0))
}

impl Jobs {
    pub fn load(managed: bool) -> Result<Self> {
        let mut jobs = Self::default();
        for label in JOBS {
            if let Some(output) = loaded(label)? {
                ensure!(
                    managed,
                    "existing launchd job {label} is not owned by this installation"
                );
                jobs.0.insert(label, process(&output, label)?);
            }
        }
        Ok(jobs)
    }

    pub fn check_port(&self, port: u16, owned: &[u16]) -> Result<bool> {
        sockets::reserved(port, owned.contains(&port) && self.0.contains_key(EDGE_JOB))
    }

    pub fn pid(&self, label: &str) -> Option<i32> {
        self.0.get(label).copied().flatten()
    }

    pub fn ready(&self, machine: &Machine) -> bool {
        use crate::machine::policy::{EDGE_SOCKET, ISSUER_SOCKET};
        [
            (EDGE_JOB, EDGE_SOCKET, machine.edge_uid),
            (ISSUER_JOB, ISSUER_SOCKET, machine.issuer_uid),
        ]
        .iter()
        .all(|(label, path, uid)| {
            self.pid(label).is_some()
                && fs::symlink_metadata(path)
                    .is_ok_and(|m| m.file_type().is_socket() && m.uid() == *uid)
        })
    }

    pub fn stop(&self, label: &str) -> Result<()> {
        if self.0.contains_key(label) {
            command(&["bootout", &target(label)])?;
            let deadline = Instant::now() + Duration::from_secs(10);
            while loaded(label)?.is_some() {
                ensure!(Instant::now() < deadline, "launchd did not release {label}");
                thread::sleep(Duration::from_millis(100));
            }
        }
        Ok(())
    }

    pub fn start(&self, label: &str, restart: bool) -> Result<()> {
        if !self.0.contains_key(label) {
            bootstrap(label)?;
        } else if restart {
            command(&["kickstart", "-k", &target(label)])?;
        } else if self.pid(label).is_none() {
            command(&["kickstart", &target(label)])?;
        }
        Ok(())
    }
}

pub fn bootstrap(label: &str) -> Result<()> {
    command(&["bootstrap", "system", &plist(label)])?;
    Ok(())
}

pub fn snapshot() -> Result<Documents> {
    let mut saved = Documents::new();
    for label in JOBS {
        let path = plist(label);
        if files::inspect(Path::new(&path))?.is_some() {
            saved.insert(path.clone(), read_admin(Path::new(&path))?);
        }
    }
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::policy::{Backend, Local, ServiceIds};
    use serde_json::Value;
    use uuid::Uuid;

    pub(super) fn machine() -> Machine {
        Machine {
            schema: 1,
            id: Uuid::new_v4(),
            revision: 1,
            edge_uid: 498,
            issuer_uid: 497,
            service_ids: ServiceIds::new(),
            local: Local { port: 1443 },
            backend: Backend::default(),
            lan: None,
            accounts: vec![],
        }
    }

    #[test]
    fn property_lists_have_explicit_roles_and_only_the_exact_loopback_pair() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut policy = machine();
        for port in [443, 1443, 38436] {
            policy.local.port = port;
            for (path, data) in documents(&policy) {
                let file = dir.path().join(Path::new(&path).file_name().unwrap());
                fs::write(&file, data)?;
                let result = Command::new("/usr/bin/plutil")
                    .arg("-lint")
                    .arg(&file)
                    .output()?;
                assert!(result.status.success());
                let result = Command::new("/usr/bin/plutil")
                    .args(["-convert", "json", "-o", "-"])
                    .arg(&file)
                    .output()?;
                assert!(result.status.success());
                let plist: Value = serde_json::from_slice(&result.stdout)?;
                let edge = plist["Label"] == EDGE_JOB;
                let expected = if edge { EDGE } else { ISSUER };
                assert_eq!(plist["UserName"], expected);
                assert_eq!(plist["GroupName"], expected);
                assert_eq!(plist["InitGroups"], false);
                assert_eq!(plist["Program"], EXECUTABLE);
                assert_eq!(
                    plist["ProgramArguments"][1],
                    if edge { "__edge" } else { "__issuer" }
                );
                if !edge {
                    assert!(plist.get("Sockets").is_none());
                    continue;
                }
                assert_eq!(plist["Sockets"].as_object().unwrap().len(), 1);
                let sockets = plist["Sockets"]["HTTPS"].as_array().unwrap();
                assert_eq!(sockets.len(), 2);
                for (entry, (family, addr)) in
                    sockets.iter().zip([("IPv4", "127.0.0.1"), ("IPv6", "::1")])
                {
                    assert_eq!(entry["SockNodeName"], addr);
                    assert_eq!(entry["SockFamily"], family);
                    assert_eq!(entry["SockProtocol"], "TCP");
                    assert_eq!(entry["SockServiceName"], port);
                    assert_eq!(entry["SockPassive"], true);
                    assert!(entry.get("Bonjour").is_none());
                }
            }
        }
        Ok(())
    }

    #[test]
    fn never_adopt_a_job_by_name_or_nested_fields_alone() -> Result<()> {
        let good = format!(
            "system/{EDGE_JOB} = {{\n path = {}\n program = {EXECUTABLE}\n pid = 1337\n}}",
            plist(EDGE_JOB)
        );
        assert_eq!(process(&good, EDGE_JOB)?, Some(1337));
        assert!(process(&good.replace(EXECUTABLE, "/untrusted"), EDGE_JOB).is_err());
        assert!(process(&good.replace(" path =", " extra = {\n path ="), EDGE_JOB).is_err());
        assert!(process(&good, ISSUER_JOB).is_err());
        Ok(())
    }
}
