//! Separately scoped GitHub App reads and best-effort checks. A launch emits at most three events,
//! independent of the guest's lifetime and the number of browser inputs.
use super::Github;
use crate::{process, state::private};
use serde::Deserialize;
use std::{
    cell::OnceCell,
    io::Read,
    num::NonZeroU64,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        OnceLock,
        mpsc::{self, Receiver, SyncSender},
    },
    time::Duration,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct App {
    repository: String,
    app_id: NonZeroU64,
    installation_id: NonZeroU64,
    key_file: PathBuf,
}

impl App {
    fn load(path: &Path, pin: &str) -> Option<Self> {
        let file = private::credential(path).ok()?;
        if file.metadata().ok()?.len() > 4096 {
            return None;
        }
        let app: Self = serde_json::from_reader(file.take(4097)).ok()?;
        (app.repository == pin && app.key_file.is_absolute()).then_some(app)
    }

    fn publish(&self, head: &str, event: &str, run: Option<NonZeroU64>) -> Option<NonZeroU64> {
        let mut args = vec![head, event];
        let run = run.map(|id| id.to_string());
        if let Some(id) = &run {
            args.push(id);
        }
        let bytes = self.call(&args, 512)?;
        std::str::from_utf8(&bytes).ok()?.trim().parse().ok()
    }

    fn call(&self, args: &[&str], limit: usize) -> Option<Vec<u8>> {
        let key = private::credential(&self.key_file).ok()?;
        if key.metadata().ok()?.len() > 16384 {
            return None;
        }
        // The installation token and JWT never leave the isolated helper.
        let mut cmd = Command::new("/usr/bin/python3");
        #[cfg(not(test))]
        let script = include_str!("checks.py");
        // Test builds can never send a check to GitHub, even if the test
        // process happens to run under a configured account.
        #[cfg(test)]
        let script = concat!(
            include_str!("checks_fixture.py"),
            "\n",
            include_str!("checks.py")
        );
        cmd.current_dir("/")
            .env_clear()
            .args([
                "-IB",
                "-c",
                script,
                &self.app_id.to_string(),
                &self.installation_id.to_string(),
                &self.repository,
            ])
            .args(args);
        let output =
            process::capture_with_input(&mut cmd, Duration::from_secs(20), limit, key.into())
                .ok()?;
        if !output.status.success() {
            return None;
        }
        Some(output.stdout)
    }
}

pub(super) fn inbox(path: &Path, pin: &str) -> Option<Vec<u8>> {
    App::load(path, pin)?.call(&["inbox", super::QUERY], 256 * 1024)
}

// The worker owns the check ID. A browser can neither choose it nor send
// free-form titles, actions or external links.
fn lifecycle(
    events: Receiver<&'static str>,
    mut publish: impl FnMut(&str, Option<NonZeroU64>) -> Option<NonZeroU64>,
) -> Option<()> {
    let id = publish("starting", None)?;
    let mut event = events
        .recv_timeout(Duration::from_secs(360))
        .unwrap_or("failed");
    if event == "ready" {
        // Even a lost intermediate update should not prevent finalization.
        let _ = publish(event, Some(id));
        event = events
            .recv_timeout(Duration::from_secs(310))
            .unwrap_or("failed");
    }
    publish(event, Some(id))?;
    Some(())
}

/// A second preview can launch before the previous terminal PATCH completes.
/// Serialize launches and bound the backlog during outages. Never wait for
/// GitHub on the thread that enforces the guest lease.
struct Launch {
    path: PathBuf,
    pin: String,
    head: String,
    events: Receiver<&'static str>,
}

fn reporter() -> Option<&'static SyncSender<Launch>> {
    static REPORTER: OnceLock<Option<SyncSender<Launch>>> = OnceLock::new();
    REPORTER
        .get_or_init(|| {
            let (sender, launches) = mpsc::sync_channel::<Launch>(1);
            std::thread::Builder::new()
                .name("parcela-check".into())
                .spawn(move || launches.into_iter().for_each(Launch::run))
                .ok()?;
            Some(sender)
        })
        .as_ref()
}

impl Launch {
    fn run(self) {
        let sent = App::load(&self.path, &self.pin)
            .and_then(|app| lifecycle(self.events, |event, id| app.publish(&self.head, event, id)));
        if sent.is_none() {
            eprintln!(
                "parcela: GitHub check unavailable. Check the App configuration and network."
            );
        }
    }
}

#[derive(Default)]
pub(super) struct Report(OnceCell<SyncSender<&'static str>>);

impl Report {
    pub(super) fn begin(&self, config: &Github, head: &str) {
        let (Some(path), Some(pin)) = (&config.checks_file, &config.repository) else {
            return;
        };
        let (sender, events) = mpsc::sync_channel(2);
        let launch = Launch {
            path: path.clone(),
            pin: pin.clone(),
            head: head.to_owned(),
            events,
        };
        if reporter().is_some_and(|worker| worker.try_send(launch).is_ok()) {
            let _ = self.0.set(sender);
        } else {
            eprintln!("parcela: GitHub check skipped. Reporter busy or unavailable.");
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(super) fn ready(&self) {
        self.notify("ready");
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(super) fn ended(&self) {
        self.notify("ended");
    }

    pub(super) fn captured(&self) {
        self.notify("captured");
    }

    // Dropping without a terminal event reports a failed preview.
    fn notify(&self, event: &'static str) {
        if let Some(sender) = self.0.get() {
            let _ = sender.try_send(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_must_be_private_and_pinned() {
        let dir = tempfile::Builder::new()
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir()
            .unwrap();
        let path = dir.path().join("app.json");
        let valid =
            br#"{"repository":"a/b#1","app_id":2,"installation_id":3,"key_file":"/test/app.pem"}"#;
        private::write_bytes(&path, valid).unwrap();
        assert!(App::load(&path, "a/b#1").is_some());
        assert!(App::load(&path, "a/b#4").is_none());
        assert!(App::load(&path, "x/y#1").is_none());
        std::fs::hard_link(&path, dir.path().join("alias")).unwrap();
        assert!(App::load(&path, "a/b#1").is_none());
    }

    #[test]
    fn no_credential_needed_when_reporting_disabled() {
        let report = Report::default();
        report.begin(&Github::default(), "unused");
        report.captured();
        assert!(report.0.get().is_none());
    }

    #[test]
    fn lifecycle_only_updates_the_original_check_and_survives_lost_ready() {
        for (input, expected) in [
            (vec!["ready", "ended"], vec!["starting", "ready", "ended"]),
            (vec!["captured"], vec!["starting", "captured"]),
            (vec!["ready"], vec!["starting", "ready", "failed"]),
            (vec![], vec!["starting", "failed"]),
        ] {
            let (tx, rx) = mpsc::sync_channel(2);
            for event in input {
                tx.try_send(event).unwrap();
            }
            drop(tx);
            let mut sent = Vec::new();
            let id = NonZeroU64::new(53);
            lifecycle(rx, |event, run| {
                assert_eq!(run, if sent.is_empty() { None } else { id });
                sent.push(event.to_owned());
                if event == "ready" { None } else { id }
            })
            .unwrap();
            assert_eq!(sent, expected);
        }
    }
}
