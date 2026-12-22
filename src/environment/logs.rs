//! Private per-process logs for the run supervisor, CLI and dashboard.
use anyhow::{Context, Result, ensure};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// Where a run's processes write, under the environment's runtime directory.
pub fn directory(runtime: &Path) -> PathBuf {
    runtime.join("log/processes")
}

/// The file `name` writes to, opened for appending: a private regular file, never a link or FIFO.
pub fn open(directory: &Path, name: &str) -> Result<File> {
    ensure!(valid(name), "invalid process name {name:?}");
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(directory.join(format!("{name}.log")))
        .with_context(|| format!("open the log of {name}"))?;
    let metadata = file.metadata()?;
    // SAFETY: getuid has no pointers or failure case.
    ensure!(
        metadata.is_file() && metadata.uid() == unsafe { libc::getuid() },
        "the log of {name} must be a regular file you own"
    );
    Ok(file)
}

/// Empties the directory for a new run, so `logs` shows only processes of the latest one.
pub fn reset(directory: &Path) -> Result<()> {
    crate::state::private::directory(directory)?;
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// The processes with a log, sorted, so each keeps one color everywhere.
pub fn names(directory: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(names),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        if let Some(name) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_suffix(".log"))
            && valid(name)
            && entry.file_type()?.is_file()
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

#[cfg(test)]
pub(crate) fn tail(directory: &Path, name: &str, count: usize) -> Result<Vec<String>> {
    bounded_tail(directory, name, count, 64 * 1024)
}

/// A control response has a fixed budget even if the last line is unbounded.
/// Keep the end of a truncated line and clearly mark a partial result.
pub(crate) fn bounded_tail(
    directory: &Path,
    name: &str,
    count: usize,
    limit: usize,
) -> Result<Vec<String>> {
    ensure!(valid(name), "invalid process name");
    if count == 0 {
        return Ok(vec![]);
    }
    let mut file = read_private(&directory.join(format!("{name}.log")))?;
    let meta = file.metadata()?;
    // SAFETY: getuid takes no arguments.
    ensure!(
        meta.is_file()
            && meta.nlink() == 1
            && meta.uid() == unsafe { libc::getuid() }
            && meta.mode() & 0o077 == 0,
        "unsafe process log"
    );
    let start = meta.len().saturating_sub(limit as u64);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity(limit);
    file.take(limit as u64).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.lines().rev().take(count + 1).collect::<Vec<_>>();
    let truncated = start > 0 && lines.len() <= count;
    lines.truncate(count);
    let mut output = Vec::new();
    if truncated {
        output.push("[earlier output truncated]".to_owned());
    }
    output.extend(lines.into_iter().rev().map(clean));
    Ok(output)
}

fn read_private(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?)
}

/// Names are manifest keys or hooks: no path separators or dots.
fn valid(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// A line safe to print on a terminal: control characters and escape sequences are dropped,
/// except plain SGR colors, which are reset at the end so they never reach the next line. Process
/// output can carry anything a client sent, so nothing may move the cursor, set a title or reach
/// the clipboard.
fn clean(line: &str) -> String {
    clean_line(line, true)
}

pub(crate) fn clean_line(line: &str, keep_color: bool) -> String {
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.bytes().all(|b| matches!(b, b' '..=b'~' | b'\t')) {
        return line.to_owned();
    }
    let mut text = String::with_capacity(line.len());
    let mut colored = false;
    let mut chars = line.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if c != '\x1b' {
            if c == '\t' || !c.is_control() {
                text.push(c);
            }
            continue;
        }
        match chars.next() {
            // CSI: parameters 0x30-0x3F, intermediates 0x20-0x2F, one final byte 0x40-0x7E.
            Some((_, '[')) => {
                let mut sgr = keep_color;
                while let Some((_, c)) = chars.next_if(|(_, c)| ('\x30'..='\x3f').contains(c)) {
                    sgr &= c.is_ascii_digit() || c == ';' || c == ':';
                }
                while chars
                    .next_if(|(_, c)| ('\x20'..='\x2f').contains(c))
                    .is_some()
                {
                    sgr = false;
                }
                // A malformed sequence is dropped up to here; what follows is read as text.
                if let Some((end, 'm')) = chars.next_if(|(_, c)| ('\x40'..='\x7e').contains(c))
                    && sgr
                {
                    text.push_str(&line[start..=end]);
                    colored = true;
                }
            }
            // OSC, DCS, SOS, PM and APC strings run to BEL or ST.
            Some((_, ']' | 'P' | 'X' | '^' | '_')) => {
                while let Some((_, next)) = chars.next() {
                    if next == '\x07'
                        || (next == '\x1b' && chars.next_if(|(_, c)| *c == '\\').is_some())
                    {
                        break;
                    }
                }
            }
            // Two-character escapes, such as ESC 7 or ESC (.
            _ => {}
        }
    }
    if colored {
        text.push_str("\x1b[0m");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn lines_keep_colors_and_lose_titles_and_cursor_moves() {
        assert_eq!(clean("\x1b[32mok\x1b[0m\r"), "\x1b[32mok\x1b[0m\x1b[0m");
        assert_eq!(clean("\x1b]0;title\x07[setup]\tbroken"), "[setup]\tbroken");
        assert_eq!(clean("a\x1b[2Kb\x1b]2;t\x1b\\c"), "abc");
        // Sequences hidden inside a would-be color code never survive.
        assert_eq!(clean("\x1b[\x1b(0mx"), "0mx");
        assert_eq!(clean("\x1b[\x1b]52;;0000\x07mx"), "mx");
        assert_eq!(clean("\x1b[\r\x08mspoof"), "mspoof");
        assert_eq!(clean("a\x1b7b\u{9b}2Jc"), "ab2Jc");
        assert_eq!(clean("\x1bPq#0\x1b\\d"), "d");
    }

    #[test]
    fn only_plain_sgr_survives_between_multibyte_characters() {
        let line = "あ\x1b[38:2:1:2:3m🍂\x1b[?1m\x1b[2 mい";
        assert_eq!(clean(line), "あ\x1b[38:2:1:2:3m🍂い\x1b[0m");
        assert_eq!(clean_line(line, false), "あ🍂い");
        assert_eq!(clean(" ~\tplain\r"), " ~\tplain");
        assert_eq!(clean("a\x7fb\x00c"), "abc");
    }

    #[test]
    fn tail_bounds_long_lines_and_marks_truncation() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let directory = temp.path();
        let mut web = open(directory, "web")?;
        writeln!(web, "{}", "x".repeat(8192))?;
        write!(web, "partial")?;
        assert_eq!(
            bounded_tail(directory, "web", 2, 12)?,
            ["[earlier output truncated]", "xxxx", "partial"]
        );
        assert_eq!(bounded_tail(directory, "web", 1, 12)?, ["partial"]);
        Ok(())
    }
}
