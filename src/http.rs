//! Bounded readiness probe on a verified application socket.
use anyhow::{Context, Result, ensure};
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};
fn request_head(host: &str, path: &str) -> Result<String> {
    ensure!(
        !path.contains(['\r', '\n', ' ']) && !host.contains(['\r', '\n', ' ']),
        "invalid HTTP request target"
    );
    Ok(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n"))
}

/// Use the public authority and HTTPS scheme of the native ingress probe.
/// The supervisor already checked this socket. Never reconnect by port.
pub(crate) fn status_on(stream: TcpStream, host: &str, path: &str) -> Result<u16> {
    let mut request = request_head(host, path)?;
    let client = stream.local_addr()?.ip();
    request.push_str(&format!(
        "X-Forwarded-Host: {host}\r\nX-Forwarded-Proto: https\r\nX-Forwarded-For: {client}\r\n"
    ));
    response_status(
        stream,
        &request,
        std::time::Instant::now() + Duration::from_millis(500),
    )
}

fn response_status(
    mut stream: TcpStream,
    request: &str,
    deadline: std::time::Instant,
) -> Result<u16> {
    stream.set_write_timeout(Some(Duration::from_millis(300)))?;
    write!(stream, "{request}Connection: close\r\n\r\n")?;
    let mut head = Vec::new();
    let mut buffer = [0u8; 256];
    // Up to the first line feed; some servers end lines with a bare LF, or close right away.
    while !head.contains(&b'\n') {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        ensure!(
            !left.is_zero() && head.len() < 4096,
            "no HTTP status line in time"
        );
        stream.set_read_timeout(Some(left))?;
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            ensure!(
                !head.is_empty(),
                "connection closed before the HTTP status line"
            );
            break;
        }
        head.extend_from_slice(&buffer[..count]);
    }
    let line = String::from_utf8_lossy(&head);
    let mut fields = line
        .lines()
        .next()
        .context("missing HTTP status")?
        .split_ascii_whitespace();
    ensure!(
        matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1")),
        "invalid HTTP status line"
    );
    let code = fields.next().context("missing HTTP status")?;
    ensure!(
        code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()),
        "invalid HTTP status"
    );
    Ok(code.parse()?)
}
