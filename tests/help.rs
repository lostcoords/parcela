use std::process::Command;

fn help(path: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .args(path)
        .arg(if path.is_empty() { "--help" } else { "-h" })
        .output()
        .unwrap();
    assert!(output.status.success(), "{path:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn short_help_prioritizes_daily_work_and_links_to_the_reference() {
    let output = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("-h")
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    for example in [
        "init",
        "up -d --no-share",
        "create NAME",
        "status",
        "logs",
        "ui",
        "down",
        "--help",
    ] {
        assert!(text.contains(&format!("parcela {example}")), "{text}");
    }
    assert!(!text.contains("relay"));
    assert!(help(&[]).contains("relay"));
}

/// Every listed command and option has a description, and help avoids internal vocabulary.
#[test]
fn every_command_and_flag_is_described_in_plain_words() {
    let mut pending = vec![Vec::<String>::new()];
    let mut seen = 0;
    while let Some(path) = pending.pop() {
        let argv: Vec<&str> = path.iter().map(String::as_str).collect();
        let text = help(&argv);
        seen += 1;
        let mut section = "";
        let mut lines = text.lines().peekable();
        while let Some(line) = lines.next() {
            if line.ends_with(':') && !line.starts_with(' ') {
                section = line;
                continue;
            }
            let entry = line.trim_start();
            if !line.starts_with("  ") || entry.is_empty() {
                continue;
            }
            if argv.is_empty() && section == "Options:" && !entry.starts_with('-') {
                continue;
            }
            if argv.is_empty() && section == "Commands:" {
                let (_, commands) = entry.split_once("  ").unwrap();
                pending.extend(commands.split_whitespace().map(|cmd| vec![cmd.into()]));
                continue;
            }
            let (name, description) = entry.split_once("  ").unwrap_or((entry, ""));
            // Clap puts root --help descriptions on the following indented line.
            let description = if argv.is_empty() && description.is_empty() {
                lines
                    .next_if(|line| line.starts_with("          "))
                    .unwrap_or_default()
            } else {
                description
            };
            assert!(
                !description.trim().is_empty() && !description.trim().starts_with('['),
                "{argv:?} {section} {name} has no description"
            );
            if section == "Commands:" && name != "help" {
                let mut child = path.clone();
                child.push(name.split(',').next().unwrap().to_owned());
                pending.push(child);
            }
        }
        for word in [
            "qualified",
            "generation",
            "native graph",
            "owner",
            "organizer",
            "ownership",
        ] {
            assert!(!text.to_lowercase().contains(word), "{argv:?} says {word}");
        }
    }
    assert!(seen > 17, "walked only {seen} help pages");
}

/// The bash script the CLI prints completes subcommands and their flags.
#[test]
fn bash_completion_completes_commands_and_flags() {
    let script = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .args(["completion", "bash"])
        .output()
        .unwrap();
    assert!(script.status.success());
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), &script.stdout).unwrap();
    let complete = |line: &str| {
        let output = Command::new("bash")
            .arg("-c")
            .arg(r#"source "$1"; COMP_LINE=$2; read -ra COMP_WORDS <<< "$COMP_LINE"; COMP_CWORD=$((${#COMP_WORDS[@]}-1)); COMP_POINT=${#COMP_LINE}; _parcela parcela "${COMP_WORDS[COMP_CWORD]}" "${COMP_WORDS[COMP_CWORD-1]}"; echo "${COMPREPLY[*]}""#)
            .args(["bash", file.path().to_str().unwrap(), line])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    assert_eq!(complete("parcela stat"), "status");
    assert_eq!(complete("parcela relay ins"), "install");
    assert_eq!(complete("parcela up --det"), "--detach");
}
