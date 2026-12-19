//! Native loopback ingress under test. The CLI still uses the existing server.
//! Only trusted in-process code can reserve a name or publish a backend here.
mod forward;
mod lease;
mod policy;

use anyhow::{Result, ensure};
use hyper::{
    server::conn::{http1, http2},
    service::service_fn,
};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use lease::Reservation;
pub use lease::{Lease, Publication};
use rustls::{ServerConfig, server::ResolvesServerCertUsingSni, sign::CertifiedKey};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddrV4},
    num::NonZeroU16,
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, sync::Semaphore, task::JoinSet, time::timeout};
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

/// An exact local name and its machine-assigned owner. The certificate and
/// stopped-page reservation stay valid across route changes.
pub struct Binding {
    pub hostname: String,
    pub account: Uuid,
    pub certificate: CertifiedKey,
}

#[derive(Clone)]
pub struct Registry {
    port: u16,
    names: Arc<HashMap<String, Arc<Reservation>>>,
}

impl Registry {
    /// Transitional loopback adapter for verified HTTP backends. No wire API
    /// accepts a dial target. Machine enrollment must supply account channels.
    pub fn publish(
        &self,
        hostname: &str,
        account: Uuid,
        publication: Publication,
        port: NonZeroU16,
    ) -> Result<Lease> {
        ensure!(port.get() != self.port, "cannot proxy to the listener");
        self.names
            .get(hostname)
            .ok_or_else(|| anyhow::anyhow!("unreserved hostname"))?
            .publish(
                account,
                publication,
                SocketAddrV4::new(Ipv4Addr::LOCALHOST, port.get()),
            )
    }
}

pub struct Listener {
    // The only sender. Dropping the listener also closes detached upgrades.
    _lifetime: tokio::sync::watch::Sender<()>,
    socket: TcpListener,
    tls: TlsAcceptor,
    routes: Registry,
}

impl Listener {
    pub fn new(
        socket: TcpListener,
        bindings: impl IntoIterator<Item = Binding>,
        provider: Arc<rustls::crypto::CryptoProvider>,
    ) -> Result<(Self, Registry)> {
        let local = socket.local_addr()?;
        ensure!(
            local.ip() == Ipv4Addr::LOCALHOST,
            "local listener requires 127.0.0.1"
        );
        let (lifetime, stopped) = tokio::sync::watch::channel(());
        let mut certs = ResolvesServerCertUsingSni::new();
        let mut names = HashMap::new();
        for Binding {
            hostname,
            account,
            certificate,
        } in bindings
        {
            ensure!(policy::valid_name(&hostname), "invalid local hostname");
            ensure!(!names.contains_key(&hostname), "duplicate hostname");
            certificate.keys_match()?;
            certs.add(&hostname, certificate)?;
            names.insert(
                hostname,
                Arc::new(Reservation::new(account, stopped.clone())),
            );
        }
        ensure!(!names.is_empty(), "no local bindings");
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(certs));
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let routes = Registry {
            port: local.port(),
            names: Arc::new(names),
        };
        Ok((
            Self {
                _lifetime: lifetime,
                socket,
                tls: TlsAcceptor::from(Arc::new(config)),
                routes: routes.clone(),
            },
            routes,
        ))
    }

    pub async fn run(self) -> std::io::Result<()> {
        let capacity = Arc::new(Semaphore::new(256));
        let mut tasks = JoinSet::new();
        loop {
            while tasks.try_join_next().is_some() {}
            let (tcp, peer) = self.socket.accept().await?;
            let Ok(permit) = capacity.clone().try_acquire_owned() else {
                continue;
            };
            let tls = self.tls.clone();
            let routes = self.routes.clone();
            tasks.spawn(async move {
                let permit = Arc::new(permit);
                let Ok(Ok(stream)) = timeout(Duration::from_secs(5), tls.accept(tcp)).await else {
                    return;
                };
                let negotiated = stream.get_ref().1;
                let Some(name) = negotiated.server_name().map(str::to_ascii_lowercase) else {
                    return;
                };
                let Some(reservation) = routes.names.get(&name).cloned() else {
                    return;
                };
                let h2 = negotiated.alpn_protocol() == Some(b"h2");
                let svc = service_fn(move |req| {
                    forward::handle(
                        req,
                        name.clone(),
                        routes.port,
                        peer.ip(),
                        reservation.clone(),
                        permit.clone(),
                    )
                });
                let io = TokioIo::new(stream);
                if h2 {
                    let _ = http2::Builder::new(TokioExecutor::new())
                        .max_concurrent_streams(64)
                        .max_header_list_size(64 * 1024)
                        .serve_connection(io, svc)
                        .await;
                } else {
                    let _ = http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(Duration::from_secs(10))
                        .max_headers(100)
                        .max_buf_size(64 * 1024)
                        .serve_connection(io, svc)
                        .with_upgrades()
                        .await;
                }
            });
        }
    }
}
