//! launchctl prints diagnostics for people. Only accept a complete, unambiguous
//! report. Kernel IPC still verifies the running identity and policy.
use crate::machine::{policy::EXECUTABLE, startup::Startup};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, process::Output};

pub(super) struct Job {
    pub(super) pid: Option<i32>,
    pub(super) failure: Option<Startup>,
}

fn body<'a>(text: &'a str, header: &str) -> Result<impl Iterator<Item = &'a str>> {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    ensure!(
        !text.contains('\0') && lines.next() == Some(header) && lines.next_back() == Some("}"),
        "unexpected or incomplete launchctl report"
    );
    Ok(lines)
}

pub(super) fn enabled(text: &str, labels: &[&str]) -> Result<()> {
    let mut overrides = BTreeMap::new();
    for line in body(text, "disabled services = {")? {
        let (key, value) = line.split_once("=>").context("invalid launchd override")?;
        let key = key.trim();
        let name = key
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(key);
        let disabled = match value.trim() {
            "disabled" | "true" => true,
            "enabled" | "false" => false,
            _ => anyhow::bail!("invalid launchd override"),
        };
        ensure!(
            !name.is_empty() && !name.contains('"') && overrides.insert(name, disabled).is_none(),
            "ambiguous launchd override"
        );
    }
    for label in labels {
        ensure!(
            overrides.get(label) != Some(&true),
            "launchd has disabled {label}; review that override before installing"
        );
    }
    Ok(())
}

pub(super) fn job(output: Output, label: &str, path: &str) -> Result<Option<Job>> {
    // ESRCH in the launchd error domain. A permission denial, an unsuccessful
    // invocation or a malformed reply never establishes that a label is free.
    if output.status.code() == Some(113) {
        return Ok(None);
    }
    ensure!(
        output.status.success(),
        "cannot inspect launchd job {label}"
    );
    let text = std::str::from_utf8(&output.stdout)?;
    let mut fields = BTreeMap::new();
    let mut depth = 0usize;
    for line in body(text, &format!("system/{label} = {{"))? {
        if depth == 0 {
            let (key, value) = line
                .split_once(" = ")
                .context("invalid launchd job field")?;
            let (key, value) = (key.trim(), value.trim());
            ensure!(
                !key.is_empty() && !value.is_empty() && fields.insert(key, value).is_none(),
                "ambiguous launchd job field for {label}"
            );
        }
        if line == "}" {
            depth = depth
                .checked_sub(1)
                .context("unexpected launchd delimiter")?;
        } else if line.ends_with('{') {
            depth += 1;
        }
    }
    ensure!(
        depth == 0
            && fields.get("path") == Some(&path)
            && fields.get("program") == Some(&EXECUTABLE),
        "refusing to operate on an unfamiliar launchd job {label}"
    );
    let pid = match fields.get("pid") {
        None => None,
        Some(value) => {
            let pid: i32 = value.parse().context("invalid launchd PID")?;
            ensure!(pid > 1 && pid.to_string() == *value, "invalid launchd PID");
            Some(pid)
        }
    };
    let failure = fields
        .get("last exit code")
        .and_then(|value| value.parse().ok())
        .and_then(Startup::from_exit);
    Ok(Some(Job { pid, failure }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::process::ExitStatusExt, process::ExitStatus};

    const LABEL: &str = "org.parcela.edge";
    const PLIST: &str = "/Library/LaunchDaemons/org.parcela.edge.plist";

    fn inspect(status: i32, bytes: &[u8]) -> Result<Option<Job>> {
        job(
            Output {
                status: ExitStatus::from_raw(status),
                stdout: bytes.into(),
                stderr: vec![],
            },
            LABEL,
            PLIST,
        )
    }

    #[test]
    fn only_launchd_esrch_establishes_absence() -> Result<()> {
        assert!(inspect(113 << 8, b"")?.is_none());
        for status in [0, 1 << 8, 3 << 8, 112 << 8, 114 << 8, libc::SIGKILL] {
            assert!(inspect(status, b"").is_err());
        }
        assert!(inspect(0, &[0xff]).is_err());
        Ok(())
    }

    #[test]
    fn only_complete_top_level_fields_can_identify_a_job() -> Result<()> {
        let good = format!(
            "system/{LABEL} = {{\n path = {PLIST}\n program = {EXECUTABLE}\n \
            arguments = {{\n path = /other\n pid = 42\n }}\n pid = 1337\n}}"
        );
        let parse = |text: &str| inspect(0, text.as_bytes());
        assert_eq!(parse(&good)?.unwrap().pid, Some(1337));
        assert_eq!(parse(&good.replace(" pid = 1337", ""))?.unwrap().pid, None);
        for (last, expected) in [
            ("83", Some(Startup::GROUPS)),
            ("(never exited)", None),
            ("1", None),
        ] {
            let text = good.replace(" pid = 1337", &format!(" last exit code = {last}"));
            let job = parse(&text)?.unwrap();
            assert!(job.pid.is_none());
            assert_eq!(job.failure, expected);
        }
        for bad in [
            good.replace(LABEL, "org.parcela.issuer"),
            good.replace(EXECUTABLE, "/other"),
            good.replace(PLIST, "/other"),
            good.replace(" path =", " extra = {\n path ="),
            good.replace(" pid = 1337", " malformed"),
            good.replace(" pid = 1337", " pid = 42\n pid = 1337"),
            good.replace(" path =", " path = /other\n path ="),
            good.replace(" program =", " program = /other\n program ="),
            good.replace(" pid = 1337", " pid = {\n }"),
            good.replace(" }\n pid", "\n pid"),
            format!("{good}\n}}"),
            format!("{good}\ntrailing"),
        ] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
        for end in 0..good.len() {
            assert!(
                parse(&good[..end]).is_err(),
                "accepted prefix of length {end}"
            );
        }
        for pid in ["", "0", "1", "-1", "+2", "02", "2147483648", "unknown"] {
            assert!(parse(&good.replace("1337", pid)).is_err(), "{pid}");
        }
        Ok(())
    }

    #[test]
    fn disabled_services_requires_a_complete_override_table() -> Result<()> {
        let table = |rows: &str| enabled(&format!("disabled services = {{\n{rows}\n}}"), &[LABEL]);
        table("")?;
        table("\"other\" => disabled\n\"org.parcela.edge\" => enabled")?;
        table("org.parcela.edge => false")?;
        for rows in [
            "\"org.parcela.edge\" => disabled",
            "org.parcela.edge => true",
            "org.parcela.edge => unknown",
            "org.parcela.edge => true\norg.parcela.edge => false",
            "org.parcela.edge = enabled",
        ] {
            assert!(table(rows).is_err(), "{rows}");
        }
        assert!(enabled("disabled services = {\n", &[LABEL]).is_err());
        assert!(enabled("", &[LABEL]).is_err());
        Ok(())
    }
}
