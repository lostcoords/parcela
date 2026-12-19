//! Small synchronous adapter for the review workers. Always authenticate the
//! two public GitHub origins with WebPKI. No URL, proxy, retry or redirect API.
#[cfg(test)]
pub(in crate::review) mod fixture;
pub(in crate::review) mod json;
#[cfg(test)]
mod tests;
mod window;
pub(in crate::review) use window::Window;

use super::github::{digest, segment};
use anyhow::{Context, Result, ensure};
use http_body_util::{BodyExt, Full};
use hyper::{
    HeaderMap, Method, Request, StatusCode,
    body::{Bytes, Incoming},
    client::conn::http1,
    header::{self, HeaderName, HeaderValue},
};
use hyper_util::rt::TokioIo;
use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
use std::{
    net::{SocketAddr, ToSocketAddrs},
    sync::{Arc, mpsc},
    thread,
};
use tokio::{io::AsyncReadExt, net::TcpStream, sync::Semaphore};
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

const API: &str = "api.github.com";
const OAUTH: &str = "github.com";
const VERSION: &str = "2026-03-10";
const HEADER_BYTES: usize = 32 * 1024;
const HEADER_COUNT: usize = 96;
const MAX_BODY: usize = 16 * 1024 * 1024;
const MAX_POST: usize = 16 * 1024;
const MAX_CALLS: usize = 8;
const FAILED: &str = "GitHub request failed";

// The caller needs to distinguish a locally interrupted read from a
// rejected or incomplete response. Keep that one bit across redaction.
#[derive(Debug)]
pub(super) struct Interrupted;

impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(FAILED)
    }
}
impl std::error::Error for Interrupted {}

pub(super) fn redacted(error: anyhow::Error, fallback: &'static str) -> anyhow::Error {
    if error.is::<Interrupted>() {
        Interrupted.into()
    } else {
        anyhow::anyhow!(fallback)
    }
}

pub(in crate::review) struct Client {
    tls: TlsConnector,
    #[cfg(test)]
    fixture: Option<(SocketAddr, Semaphore)>,
}

impl Client {
    pub(in crate::review) fn new() -> Result<Self> {
        Self::with_roots(RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))
    }

    fn with_roots(roots: RootCertStore) -> Result<Self> {
        let config = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        Ok(Self {
            tls: TlsConnector::from(Arc::new(config)),
            #[cfg(test)]
            fixture: None,
        })
    }

    #[cfg(test)]
    pub(in crate::review) fn for_test(
        address: SocketAddr,
        root: rustls::pki_types::CertificateDer<'static>,
    ) -> Result<Self> {
        ensure!(
            address.ip().is_loopback() && address.port() >= 1024,
            "invalid test address"
        );
        let mut roots = RootCertStore::empty();
        roots.add(root)?;
        let mut client = Self::with_roots(roots)?;
        client.fixture = Some((address, Semaphore::new(MAX_CALLS)));
        Ok(client)
    }

    fn capacity(&self) -> &Semaphore {
        static CALLS: Semaphore = Semaphore::const_new(MAX_CALLS);
        // Loopback authorities in separate tests do not belong to the
        // same installation. Exercise the same bound independently.
        #[cfg(test)]
        if let Some((_, calls)) = &self.fixture {
            return calls;
        }
        &CALLS
    }

    pub(super) fn exchange(&self, form: Vec<u8>, deadline: Window) -> Result<Vec<u8>> {
        self.send(Endpoint::Exchange, None, form, MAX_POST, deadline)
    }

    pub(in crate::review) fn get(
        &self,
        path: &str,
        bearer: &str,
        limit: usize,
        deadline: Window,
    ) -> Result<Vec<u8>> {
        self.send(
            Endpoint::Get(path),
            Some(bearer),
            Vec::new(),
            limit,
            deadline,
        )
    }

    // The source reader owns installation credentials. No reviewer handle
    // or installation credential is retained by the transport.
    pub(in crate::review) fn post(
        &self,
        path: &str,
        bearer: &str,
        json: Vec<u8>,
        limit: usize,
        deadline: Window,
    ) -> Result<Vec<u8>> {
        self.send(Endpoint::Install(path), Some(bearer), json, limit, deadline)
    }

    pub(in crate::review) fn revoke(&self, bearer: &str, deadline: Window) -> Result<()> {
        self.send(Endpoint::Revoke, Some(bearer), Vec::new(), 0, deadline)?;
        Ok(())
    }

    fn send(
        &self,
        endpoint: Endpoint<'_>,
        bearer: Option<&str>,
        body: Vec<u8>,
        limit: usize,
        deadline: Window,
    ) -> Result<Vec<u8>> {
        let body = Zeroizing::new(body);
        let _slot = self
            .capacity()
            .try_acquire()
            .map_err(|_| anyhow::anyhow!(FAILED))?;
        deadline.check()?;
        let issuing = matches!(&endpoint, Endpoint::Install(_));
        let (host, method, path, expected) = endpoint.route().context(FAILED)?;
        ensure!(
            bearer.is_some() == (host == API)
                && limit <= MAX_BODY
                && (limit == 0) == (expected == StatusCode::NO_CONTENT)
                && body.len() <= MAX_POST
                && (method == Method::POST) != body.is_empty(),
            FAILED
        );
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, host)
            .header(
                header::USER_AGENT,
                concat!("Parcela/", env!("CARGO_PKG_VERSION")),
            )
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::CACHE_CONTROL, "no-cache, no-store")
            .header(header::CONNECTION, "close");
        if let Some(token) = bearer {
            ensure!(valid_bearer(token), FAILED);
            let value = Zeroizing::new(format!("Bearer {token}"));
            let mut auth = HeaderValue::from_str(&value).map_err(|_| anyhow::anyhow!(FAILED))?;
            auth.set_sensitive(true);
            req = req
                .header(header::ACCEPT, "application/vnd.github+json")
                .header("x-github-api-version", VERSION)
                .header(header::AUTHORIZATION, auth);
        } else {
            req = req.header(header::ACCEPT, "application/json");
        }
        if !body.is_empty() {
            let media = if host == OAUTH {
                "application/x-www-form-urlencoded"
            } else {
                "application/json"
            };
            req = req.header(header::CONTENT_TYPE, media);
        }
        let request = req
            .body(Full::new(Bytes::from_owner(body)))
            .map_err(|_| anyhow::anyhow!(FAILED))?;

        #[cfg(test)]
        let addresses = match &self.fixture {
            Some((addr, _)) => vec![*addr],
            None => resolve(host, &deadline)?,
        };
        #[cfg(not(test))]
        let addresses = resolve(host, &deadline)?;

        // A worker may itself run under Tokio. Keep the private I/O driver
        // outside any ambient runtime. Dropping it cancels the HTTP driver,
        // including on timeouts, with no outstanding blocking DNS job.
        let tls = self.tls.clone();
        let active = deadline.clone();
        let worker = thread::Builder::new()
            .name("review-https".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                runtime.block_on(async {
                    let connect = async {
                        active.check()?;
                        let tcp = TcpStream::connect(addresses.as_slice()).await?;
                        // Also bound wire overhead (TLS, interim responses and chunk framing).
                        let (rx, tx) = tcp.into_split();
                        let wire_limit = (128 * 1024 + limit + limit / 16) as u64;
                        let tcp = tokio::io::join(rx.take(wire_limit), tx);
                        let stream = tls.connect(ServerName::try_from(host)?, tcp).await?;
                        let (sender, connection) = http1::Builder::new()
                            .max_buf_size(HEADER_BYTES)
                            .max_headers(HEADER_COUNT)
                            .handshake(TokioIo::new(stream))
                            .await?;
                        tokio::spawn(connection);
                        anyhow::Ok(sender)
                    };
                    let mut sender = tokio::select! {
                        biased;
                        _ = active.expired() => anyhow::bail!(Interrupted),
                        result = connect => result?,
                    };
                    // No token can exist before dispatch. From here on an
                    // interrupted POST may have succeeded at the provider.
                    active.check()?;
                    let response = sender.send_request(request);
                    let transfer = async {
                        let response = response.await?;
                        ensure!(response.status() == expected, FAILED);
                        response_body(response, limit).await
                    };
                    let window = if issuing {
                        active.finish_issuance()
                    } else {
                        active.clone()
                    };
                    tokio::select! {
                        biased;
                        _=window.expired()=>Err(anyhow::anyhow!(Interrupted)),
                        result=transfer=>result,
                    }
                })
            })
            .map_err(|_| anyhow::anyhow!(FAILED))?;
        // Never propagate provider bytes, headers, paths or library errors.
        let body = worker
            .join()
            .ok()
            .context(FAILED)?
            .map_err(|error| redacted(error, FAILED))?;
        if !issuing {
            deadline.check()?;
        }
        Ok(body)
    }
}

enum Endpoint<'a> {
    Exchange,
    Get(&'a str),
    Install(&'a str),
    Revoke,
}

impl<'a> Endpoint<'a> {
    fn route(self) -> Option<(&'static str, Method, &'a str, StatusCode)> {
        match self {
            Self::Exchange => Some((
                OAUTH,
                Method::POST,
                "/login/oauth/access_token",
                StatusCode::OK,
            )),
            Self::Get(path) if read_path(path) => Some((API, Method::GET, path, StatusCode::OK)),
            Self::Install(path)
                if path
                    .strip_prefix("/app/installations/")?
                    .strip_suffix("/access_tokens")
                    .is_some_and(number) =>
            {
                Some((API, Method::POST, path, StatusCode::CREATED))
            }
            Self::Revoke => Some((
                API,
                Method::DELETE,
                "/installation/token",
                StatusCode::NO_CONTENT,
            )),
            _ => None,
        }
    }
}

fn number(s: &str) -> bool {
    s.parse::<u64>()
        .is_ok_and(|id| super::github::safe_id(id) && s == id.to_string())
}

fn read_path(path: &str) -> bool {
    if path == "/user" {
        return true;
    }
    if path.len() > 512 {
        return false;
    }
    let parts = path.split('/').collect::<Vec<_>>();
    let ["", "repos", owner, repo, tail @ ..] = parts.as_slice() else {
        return false;
    };
    segment(owner)
        && segment(repo)
        && match tail {
            [] => true,
            ["collaborators", user, "permission"] => segment(user),
            ["pulls?state=open&per_page=100"] => true,
            ["pulls", id] | ["pulls", id, "reviews?per_page=100"] => number(id),
            ["git", "commits" | "trees" | "blobs", sha] => digest(sha, 40),
            _ => false,
        }
}

pub(in crate::review) fn valid_bearer(value: &str) -> bool {
    let data = value.trim_end_matches('=');
    !data.is_empty()
        && value.len() <= 4096
        && data.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'~' | b'+' | b'/')
        })
}

fn resolve(host: &'static str, deadline: &Window) -> Result<Vec<SocketAddr>> {
    resolve_with(deadline, move || {
        (host, 443)
            .to_socket_addrs()
            .ok()
            .map(|addresses| addresses.take(8).collect())
    })
}

// A libc lookup may outlive the caller. Only public hostnames enter this
// thread. Bound *outstanding* lookups, even after a timeout, with no queue.
fn resolve_with(
    deadline: &Window,
    lookup: impl FnOnce() -> Option<Vec<SocketAddr>> + Send + 'static,
) -> Result<Vec<SocketAddr>> {
    static RESOLVERS: Semaphore = Semaphore::const_new(2);
    let slot = RESOLVERS
        .try_acquire()
        .map_err(|_| anyhow::anyhow!(FAILED))?;
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("review-dns".into())
        .spawn(move || {
            let result = lookup();
            drop(slot);
            let _ = tx.send(result);
        })
        .map_err(|_| anyhow::anyhow!(FAILED))?;
    loop {
        match rx.recv_timeout(deadline.slice()?) {
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Ok(Some(addrs)) if !addrs.is_empty() => {
                deadline.check()?;
                return Ok(addrs);
            }
            _ => anyhow::bail!(FAILED),
        }
    }
}

fn single(headers: &HeaderMap, name: HeaderName) -> Result<Option<&str>> {
    let mut values = headers.get_all(name).iter();
    let value = values.next().map(HeaderValue::to_str).transpose()?;
    ensure!(values.next().is_none(), FAILED);
    Ok(value)
}

async fn response_body(response: hyper::Response<Incoming>, limit: usize) -> Result<Vec<u8>> {
    let headers = response.headers();
    // Hyper can complete a header in the read that crossed its buffer
    // threshold. Bound the parsed fields independently of socket reads.
    let bytes = headers
        .iter()
        .map(|(name, value)| name.as_str().len() + value.as_bytes().len() + 4)
        .sum::<usize>();
    ensure!(
        headers.len() <= HEADER_COUNT && bytes <= HEADER_BYTES,
        FAILED
    );
    ensure!(
        ![
            header::LINK,
            header::CONTENT_RANGE,
            header::TRAILER,
            header::CONTENT_ENCODING
        ]
        .iter()
        .any(|name| headers.contains_key(name)),
        FAILED
    );
    let length = single(headers, header::CONTENT_LENGTH)?;
    let encoding = single(headers, header::TRANSFER_ENCODING)?;
    if limit == 0 {
        ensure!(length.is_none() && encoding.is_none(), FAILED);
        return Ok(Vec::new());
    }
    let content = single(headers, header::CONTENT_TYPE)?.context(FAILED)?;
    let mut parts = content.split(';').map(str::trim);
    let kind = parts.next().context(FAILED)?;
    ensure!(
        parts
            .next()
            .is_none_or(|s| s.eq_ignore_ascii_case("charset=utf-8"))
            && parts.next().is_none(),
        FAILED
    );
    ensure!(
        kind.eq_ignore_ascii_case("application/json")
            || kind.eq_ignore_ascii_case("application/vnd.github+json"),
        FAILED
    );
    // Require explicit framing. A close-delimited response could be
    // truncated even when the bytes already form a complete JSON value.
    match (length, encoding) {
        (Some(len), None) => ensure!(len.parse::<usize>()? <= limit, FAILED),
        (None, Some(te)) if te.eq_ignore_ascii_case("chunked") => {}
        _ => anyhow::bail!(FAILED),
    }
    let mut body = response.into_body();
    let mut bytes = Vec::new();
    while let Some(frame) = body.frame().await {
        let data = frame?.into_data().map_err(|_| anyhow::anyhow!(FAILED))?;
        ensure!(data.len() <= limit - bytes.len(), FAILED);
        bytes.extend_from_slice(&data);
    }
    Ok(bytes)
}
