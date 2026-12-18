use super::super::{Reply, reply};
use super::login;
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Request {
    pub method: String,
    pub path: String,
    pub input: Option<String>,
    pub session: String,
    pub browser: String,
}

impl Request {
    pub fn read(stream: &mut UnixStream, host: &str) -> Result<Self> {
        let mut data = Vec::new();
        let end = Instant::now() + Duration::from_secs(2);
        while !data.ends_with(b"\r\n\r\n") {
            ensure!(data.len() < 16384);
            stream.set_read_timeout(Some(end.saturating_duration_since(Instant::now())))?;
            let mut buf = [0u8; 1024];
            let n = stream.read(&mut buf)?;
            ensure!(n > 0);
            data.extend_from_slice(&buf[..n]);
        }
        Self::parse(std::str::from_utf8(&data)?, host)
    }
    fn parse(header: &str, host: &str) -> Result<Self> {
        let mut lines = header
            .strip_suffix("\r\n\r\n")
            .context("missing terminator")?
            .split("\r\n");
        let mut fields = lines.next().context("invalid")?.split(' ');
        let method = fields.next().context("missing method")?;
        let path = fields.next().context("missing path")?;
        ensure!(
            matches!(method, "GET" | "POST")
                && matches!(fields.next(), Some("HTTP/1.1"))
                && fields.next().is_none()
        );
        ensure!(
            path.starts_with('/')
                && path.len() <= 2048
                && path.bytes().all(|b| b.is_ascii_graphic())
        );
        let mut req = Request {
            method: method.to_string(),
            path: path.to_owned(),
            ..Default::default()
        };
        let mut authority = None;
        let mut origin = None;
        let mut action = None;
        let mut site = None;
        for line in lines {
            let (name, value) = line.split_once(':').context("header")?;
            ensure!(
                name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    && !value.chars().any(char::is_control)
            );
            let v = value.trim();
            match name.to_ascii_lowercase().as_str() {
                "host" => ensure!(authority.replace(v).is_none()),
                "origin" => ensure!(origin.replace(v).is_none()),
                "sec-fetch-site" => ensure!(site.replace(v).is_none()),
                "x-parcela-review" => ensure!(action.replace(v).is_none()),
                "x-parcela-input" => ensure!(req.input.replace(v.to_string()).is_none()),
                "content-length" => ensure!(v == "0"),
                "transfer-encoding" => anyhow::bail!("body not allowed"),
                "cookie" => {
                    for part in v.split(';') {
                        let Some((k, value)) = part.trim().split_once('=') else {
                            continue;
                        };
                        let out = match k {
                            login::SESSION => &mut req.session,
                            login::STATE => &mut req.browser,
                            _ => continue,
                        };
                        ensure!(
                            out.is_empty()
                                && value.len() == 64
                                && value.bytes().all(|b| b.is_ascii_hexdigit())
                        );
                        *out = value.to_string();
                    }
                }
                _ => {}
            }
        }
        ensure!(authority == Some(host));
        if method == "POST" || path.starts_with("/api") {
            ensure!(action == Some("1") && site.is_none_or(|v| v == "same-origin"));
            let expected = format!("https://{host}");
            ensure!(origin == Some(expected.as_str()) || (method == "GET" && origin.is_none()));
        }
        Ok(req)
    }
}

pub(super) struct Response {
    pub reply: Reply,
    pub cookie: Option<(&'static str, String, u64)>,
    pub redirect: Option<String>,
}
impl From<Reply> for Response {
    fn from(reply: Reply) -> Self {
        Self {
            reply,
            cookie: None,
            redirect: None,
        }
    }
}
impl Response {
    pub fn denied() -> Self {
        reply(
            401,
            json!({"error":"Sign in with an authorized GitHub account."}),
        )
        .into()
    }
    pub fn redirect(url: String, key: &'static str, value: String, age: u64) -> Self {
        Self {
            redirect: Some(url),
            cookie: Some((key, value, age)),
            reply: (303, "text/plain", vec![]),
        }
    }
    pub fn write(self, stream: &mut UnixStream) -> Result<()> {
        let (status, mime, bytes) = self.reply;
        stream.set_write_timeout(Some(Duration::from_secs(4)))?;
        let mut head = format!(
            "HTTP/1.1 {status} Review\r\nContent-Length: {}\r\nContent-Type: {mime}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\nContent-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n",
            bytes.len()
        );
        if let Some((key, val, age)) = self.cookie {
            head += &format!(
                "Set-Cookie: {key}={val}; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age={age}\r\n"
            );
        }
        if let Some(url) = self.redirect {
            head += &format!("Location: {url}\r\n")
        }
        head += "\r\n";
        stream.write_all(head.as_bytes())?;
        stream.write_all(&bytes)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_other_origins_methods_and_ambiguous_authorities() {
        let valid = "POST /api/7?inspect=7 HTTP/1.1\r\nHost: team.example\r\nOrigin: https://team.example\r\nX-Parcela-Review: 1\r\n\r\n";
        let parse = |data: &str| Request::parse(data, "team.example");
        assert!(parse(valid).is_ok());
        for invalid in [
            valid.replace("POST", "PUT"),
            valid.replace("https://team", "https://other"),
            valid.replace("Origin:", "Host: team.example\r\nOrigin:"),
            valid.replace("X-Parcela-Review", "Authorization"),
            valid.replace("Origin:", "Transfer-Encoding: chunked\r\nOrigin:"),
        ] {
            assert!(parse(&invalid).is_err())
        }
        let spoof=parse("GET / HTTP/1.1\r\nHost: team.example\r\nTailscale-User-Login: admin\r\nX-Parcela-Access: local\r\n\r\n").unwrap();
        assert!(spoof.session.is_empty());
    }
}
