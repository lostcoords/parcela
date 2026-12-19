//! Loopback HTTPS for synthetic review providers.
use super::{API, Client, OAUTH};
use anyhow::{Context, Result, ensure};
use hyper::HeaderMap;
use rustls::{
    ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

pub struct Server {
    pub listener: TcpListener,
    config: Arc<ServerConfig>,
}

pub struct Seen {
    pub sni: String,
    pub line: String,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

pub fn json(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

pub fn server() -> Result<(Server, Client)> {
    with_names(vec![API.into(), OAUTH.into()])
}

pub fn with_names(names: Vec<String>) -> Result<(Server, Client)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let pair = rcgen::generate_simple_self_signed(names)?;
    let root = pair.cert.der().clone();
    let client = Client::for_test(listener.local_addr()?, root.clone())?;
    let key = PrivatePkcs8KeyDer::from(pair.signing_key.serialize_der());
    Ok((Server::new(listener, vec![root], key.into())?, client))
}

impl Server {
    pub fn new(
        listener: TcpListener,
        chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> Result<Self> {
        ensure!(listener.local_addr()?.ip().is_loopback());
        let config = ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
        Ok(Self {
            listener,
            config: Arc::new(config),
        })
    }

    pub fn accept(&self) -> Result<TcpStream> {
        self.listener.set_nonblocking(true)?;
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            match self.listener.accept() {
                Ok((tcp, peer)) => {
                    ensure!(peer.ip().is_loopback());
                    tcp.set_nonblocking(false)?;
                    return Ok(tcp);
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < end =>
                {
                    thread::sleep(Duration::from_millis(1))
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub fn receive(&self) -> Result<(Seen, StreamOwned<ServerConnection, TcpStream>)> {
        let tcp = self.accept()?;
        tcp.set_read_timeout(Some(Duration::from_secs(3)))?;
        tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
        let tls = ServerConnection::new(self.config.clone())?;
        let mut io = BufReader::new(StreamOwned::new(tls, tcp));
        let mut line = String::new();
        io.read_line(&mut line)?;
        let mut headers = HeaderMap::new();
        loop {
            let mut field = String::new();
            io.read_line(&mut field)?;
            if field == "\r\n" {
                break;
            }
            let (name, value) = field.split_once(':').context("invalid fixture request")?;
            headers.append(
                name.parse::<hyper::header::HeaderName>()?,
                value.trim().parse()?,
            );
        }
        let size = headers
            .get("content-length")
            .map(|len| len.to_str()?.parse::<usize>().map_err(anyhow::Error::from))
            .transpose()?
            .unwrap_or(0);
        ensure!(size <= super::MAX_POST);
        let mut body = vec![0; size];
        io.read_exact(&mut body)?;
        let stream = io.into_inner();
        let sni = stream.conn.server_name().context("missing SNI")?.to_owned();
        Ok((
            Seen {
                sni,
                line: line.trim_end().into(),
                headers,
                body,
            },
            stream,
        ))
    }

    pub fn serve(self, replies: Vec<String>) -> thread::JoinHandle<Result<Vec<Seen>>> {
        thread::spawn(move || {
            replies
                .into_iter()
                .map(|reply| {
                    let (request, mut stream) = self.receive()?;
                    stream.write_all(reply.as_bytes())?;
                    stream.flush()?;
                    Ok(request)
                })
                .collect()
        })
    }
}
