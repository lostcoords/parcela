//! Presentation only. Protocol values, exported files and shell inputs bypass this module.
use crate::paint::{Paint, terminal_width};
use std::io::{self, IsTerminal};
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy)]
pub(in crate::machine) struct View {
    pub width: usize,
    pub color: bool,
}

/// An account can contain names, paths and log messages supplied by a checkout.
/// Keep an untrusted string on one line without allowing terminal or bidi controls.
pub(in crate::machine) fn safe(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => text.extend(ch.escape_unicode()),
            c if c.is_control() => text.extend(c.escape_debug()),
            _ => text.push(ch),
        }
    }
    text
}

// Cells contain escaped text and only the SGR codes emitted by Paint.
pub(super) fn columns(value: &str) -> usize {
    let mut parts = value.split("\x1b[");
    let first = parts.next().unwrap_or("").width();
    first
        + parts
            .map(|part| part.split_once('m').map_or(part, |(_, s)| s).width())
            .sum::<usize>()
}

impl View {
    pub fn stdout() -> Self {
        Self::for_stream(
            io::stdout().is_terminal(),
            libc::STDOUT_FILENO,
            Paint::stdout(),
        )
    }
    pub fn stderr() -> Self {
        Self::for_stream(
            io::stderr().is_terminal(),
            libc::STDERR_FILENO,
            Paint::stderr(),
        )
    }
    fn for_stream(tty: bool, fd: libc::c_int, paint: Paint) -> Self {
        let width = if tty { terminal_width(fd) } else { 100 };
        Self {
            width,
            color: paint.color,
        }
    }

    fn paint(self, code: &str, text: &str) -> String {
        Paint { color: self.color }.paint(code, text)
    }
    pub fn title(self, text: &str) -> String {
        self.paint("1", text)
    }
    pub fn dim(self, text: &str) -> String {
        self.paint("2", text)
    }
    pub fn accent(self, text: &str) -> String {
        self.paint("36", text)
    }
    pub fn good(self, text: &str) -> String {
        self.paint("32", text)
    }
    pub fn warn(self, text: &str) -> String {
        self.paint("33", text)
    }
    pub fn bad(self, text: &str) -> String {
        self.paint("1;31", text)
    }

    /// Pad by display cells, not bytes. A narrow view gets a different layout,
    /// never a truncated URL, workspace name or ID.
    pub(super) fn table<const N: usize>(
        self,
        headings: [&str; N],
        rows: &[[String; N]],
    ) -> Option<String> {
        let mut widths = headings.map(columns);
        for row in rows {
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = (*width).max(columns(cell));
            }
        }
        if widths.iter().sum::<usize>() + 2 * N > self.width {
            return None;
        }
        let line = |cells: [&str; N]| {
            let mut out = "  ".to_owned();
            for (index, cell) in cells.iter().enumerate() {
                out.push_str(cell);
                if index + 1 < N {
                    out.push_str(&" ".repeat(widths[index] - columns(cell) + 2));
                }
            }
            out.truncate(out.trim_end().len());
            out
        };
        let mut text = self.dim(&line(headings));
        for row in rows {
            text.push('\n');
            text.push_str(&line(row.each_ref().map(String::as_str)));
        }
        Some(text)
    }

    /// Preserve words, spacing inside values and copyable long tokens. When a
    /// value doesn't fit beside its label, it can use the width of the next line.
    pub fn fields(self, fields: &[(&str, String)]) -> String {
        let key = fields.iter().map(|(k, _)| columns(k)).max().unwrap_or(0);
        let mut lines = Vec::new();
        for (name, value) in fields {
            let mut row = format!("  {}", self.dim(name));
            let inline = key + 4;
            let remaining = self.width.saturating_sub(inline);
            let wide = value.split(' ').any(|word| columns(word) > remaining);
            let offset = if wide || remaining < 16 {
                lines.push(row);
                row = "    ".to_owned();
                4
            } else {
                row.push_str(&" ".repeat(key + 2 - columns(name)));
                inline
            };
            let mut used = offset;
            for word in value.split(' ') {
                let n = columns(word);
                if used > offset && used + n + 1 > self.width {
                    lines.push(row);
                    row = " ".repeat(offset);
                    used = offset;
                }
                if used > offset {
                    row.push(' ');
                    used += 1;
                }
                row.push_str(word);
                used += n;
            }
            lines.push(row);
        }
        lines.join("\n")
    }

    pub(super) fn list<const N: usize>(self, labels: [&str; N], rows: &[[String; N]]) -> String {
        self.table(labels, rows).unwrap_or_else(|| {
            rows.iter()
                .map(|row| {
                    let fields = labels
                        .into_iter()
                        .zip(row.iter().cloned())
                        .collect::<Vec<_>>();
                    self.fields(&fields)
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_and_non_latin_cells_have_display_width() {
        for color in [true, false] {
            let view = View { width: 40, color };
            let rows = [
                [view.good("東京"), "Ready".into()],
                ["cafe\u{301}".into(), "Ready".into()],
            ];
            let rendered = view.table(["Name", "State"], &rows).unwrap();
            assert_eq!(rendered.contains('\x1b'), color);
            for row in rendered.lines().skip(1) {
                assert_eq!(columns(row.split_once("Ready").unwrap().0), 8);
            }
        }
    }

    #[test]
    fn controls_cannot_forge_a_status_row() {
        let name = safe("東京\r\nReady \x1b[2J\u{9b}a\u{202e}b");
        assert_eq!(name, "東京\\r\\nReady \\u{1b}[2J\\u{9b}a\\u{202e}b");
    }

    #[test]
    fn stacked_values_preserve_the_complete_url() {
        let view = View {
            width: 30,
            color: false,
        };
        let url = "https://shop-a123.localhost:1443";
        let row = ["checkout".into(), url.into()];
        let text = view.list(["Name", "URL"], &[row]);
        assert!(text.contains(&format!("URL\n    {url}")));
    }
}
