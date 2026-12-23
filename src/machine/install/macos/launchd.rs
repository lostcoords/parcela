//! The system domain owns two LaunchDaemons. Neither job runs as root.
//! Only the edge has sockets. A pending handover cannot start serving HTTPS.
mod report;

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
const OUTPUT_LIMIT: usize = 1 << 20;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

pub fn plist(label: &str) -> String {
    format!("{UNITS}/{label}.plist")
}

pub fn documents(machine: &Machine) -> Documents {
    let mut sockets = String::from("<key>Sockets</key><dict><key>HTTPS</key><array>\n");
    for port in machine.local.ports() {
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
    }
    // Browser requests wait on this job for every byte, including reused
    // connections. TCP and Unix sockets don't trigger adaptive XPC boosts.
    // Keep launchd's standard resource policy for the separate issuer.
    sockets.push_str("</array></dict>\n<key>KeepAlive</key><true/>\n<key>ProcessType</key><string>Interactive</string>");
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
<key>InitGroups</key><true/>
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

fn invoke(args: &[&str], deadline: Instant) -> Result<Output> {
    crate::process::capture_until(
        Command::new(TOOL)
            .args(args)
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("LC_ALL", "C"),
        deadline,
        OUTPUT_LIMIT,
    )
    .with_context(|| format!("execute launchctl {}", args[0]))
}

fn command(args: &[&str], deadline: Instant) -> Result<String> {
    let output = invoke(args, deadline)?;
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

fn loaded(name: &str, deadline: Instant) -> Result<Option<report::Job>> {
    let output = invoke(&["print", &target(name)], deadline)?;
    report::job(output, name, &plist(name))
}

pub fn verify_unit_paths() -> Result<()> {
    admin_directory(Path::new(UNITS))?;
    let deadline = deadline();
    let disabled = command(&["print-disabled", "system"], deadline)?;
    report::enabled(&disabled, &JOBS)?;
    for name in JOBS {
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
            files::inspect(Path::new(&plist(name)))?.is_none() && loaded(name, deadline)?.is_none(),
            "legacy job {name} requires separate removal"
        );
    }
    Ok(())
}

#[derive(Default)]
pub struct Jobs(BTreeMap<&'static str, report::Job>);

impl Jobs {
    pub fn load(managed: bool) -> Result<Self> {
        Self::load_until(managed, deadline())
    }

    pub(super) fn load_until(managed: bool, deadline: Instant) -> Result<Self> {
        let mut jobs = Self::default();
        for label in JOBS {
            if let Some(job) = loaded(label, deadline)? {
                ensure!(
                    managed,
                    "existing launchd job {label} is not owned by this installation"
                );
                jobs.0.insert(label, job);
            }
        }
        Ok(jobs)
    }

    pub fn check_port(&self, port: u16, owned: &[crate::machine::policy::Local]) -> Result<bool> {
        let managed = self.0.contains_key(EDGE_JOB)
            && owned.iter().any(|local| local.ports().any(|p| p == port));
        sockets::reserved(port, managed)
    }

    pub fn pid(&self, label: &str) -> Option<i32> {
        self.0.get(label).and_then(|job| job.pid)
    }

    pub(super) fn require_pid(&self, label: &str) -> Result<i32> {
        let job = self
            .0
            .get(label)
            .with_context(|| format!("missing launchd job {label}"))?;
        job.pid.with_context(|| match job.failure {
            Some(step) => format!("{label} {step}"),
            None => format!("{label} has no running process"),
        })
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
            let deadline = deadline();
            command(&["bootout", &target(label)], deadline)?;
            while loaded(label, deadline)?.is_some() {
                let remaining = deadline.saturating_duration_since(Instant::now());
                ensure!(!remaining.is_zero(), "launchd did not release {label}");
                thread::sleep(Duration::from_millis(100).min(remaining));
            }
        }
        Ok(())
    }

    pub fn start(&self, label: &str, restart: bool) -> Result<()> {
        if !self.0.contains_key(label) {
            bootstrap(label)?;
        } else if restart {
            command(&["kickstart", "-k", &target(label)], deadline())?;
        } else if self.pid(label).is_none() {
            command(&["kickstart", &target(label)], deadline())?;
        }
        Ok(())
    }
}

pub fn bootstrap(label: &str) -> Result<()> {
    command(&["bootstrap", "system", &plist(label)], deadline())?;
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
            local: Local::default(),
            backend: Backend::default(),
            lan: None,
            accounts: vec![],
        }
    }

    #[test]
    fn property_lists_have_explicit_roles_and_only_the_exact_loopback_pair() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut policy = machine();
        for (port, dashboard_443) in [
            (443, false),
            (1443, false),
            (38436, false),
            (443, true),
            (1443, true),
        ] {
            policy.local = Local {
                port,
                dashboard_443,
            };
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
                assert_eq!(plist["InitGroups"], true);
                assert_eq!(plist["Program"], EXECUTABLE);
                assert_eq!(
                    plist["ProgramArguments"][1],
                    if edge { "__edge" } else { "__issuer" }
                );
                if !edge {
                    assert!(plist.get("ProcessType").is_none());
                    assert!(plist.get("Sockets").is_none());
                    continue;
                }
                assert_eq!(plist["ProcessType"], "Interactive");
                assert_eq!(plist["HardResourceLimits"]["Core"], 0);
                assert_eq!(plist["Sockets"].as_object().unwrap().len(), 1);
                let sockets = plist["Sockets"]["HTTPS"].as_array().unwrap();
                assert_eq!(
                    sockets.len(),
                    if port != 443 && dashboard_443 { 4 } else { 2 }
                );
                for (index, entry) in sockets.iter().enumerate() {
                    let (family, addr) = [("IPv4", "127.0.0.1"), ("IPv6", "::1")][index % 2];
                    assert_eq!(entry["SockNodeName"], addr);
                    assert_eq!(entry["SockFamily"], family);
                    assert_eq!(entry["SockProtocol"], "TCP");
                    assert_eq!(entry["SockServiceName"], if index < 2 { port } else { 443 });
                    assert_eq!(entry["SockPassive"], true);
                    assert!(entry.get("Bonjour").is_none());
                }
            }
        }
        Ok(())
    }
}
