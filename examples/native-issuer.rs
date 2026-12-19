//! Process fixture for tests/fixtures/hmr/check-issuer.mjs. The test harness
//! owns a disposable working directory and an explicit high loopback port.
//! All roles run under the fixture UID. This is not a machine installer.
use anyhow::{Result, bail, ensure};
use http_body_util::Full;
use hyper::{Response, body::Bytes, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use parcela::ingress::issuer::{
    Anchor, Certificates, Client, Signer, provision, rotate_intermediate,
};
use std::{
    convert::Infallible,
    fs::DirBuilder,
    net::Ipv4Addr,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::{TcpListener, UnixListener},
    time::timeout,
};
use tokio_rustls::TlsAcceptor;

use uuid::Uuid;

const BINDING: Uuid = Uuid::from_u128(42);
const NAME: &str = "shop-k4h7nv2q5z.localhost";

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let root = std::env::current_dir()?;
    let meta = root.metadata()?;
    // SAFETY: geteuid has no arguments or failure case.
    let uid = unsafe { libc::geteuid() };
    // SAFETY: getegid has no arguments or failure case.
    let gid = unsafe { libc::getegid() };
    ensure!(
        uid != 0 && meta.uid() == uid && meta.mode() & 0o077 == 0,
        "run in a private, unprivileged fixture directory"
    );
    let maintenance = root.join("maintenance");
    let signer = root.join("signer");
    let socket = root.join("issuer.sock");
    let public = root.join("root.pem");
    let mut commands = BufReader::new(tokio::io::stdin()).lines();
    match args.as_slice() {
        [role] if role == "init" => {
            for dir in [&maintenance, &signer] {
                DirBuilder::new().mode(0o700).create(dir)?;
            }
            provision(&maintenance, &signer, gid)?.write(&public)?;
        }
        [role] if role == "rotate" => {
            rotate_intermediate(&maintenance, &signer, gid)?.write(&public)?;
        }
        [role] if role == "sign" => {
            let issuer = Signer::open(&signer)?;
            let listener = UnixListener::bind(socket)?;
            println!("ready");
            tokio::select! {
                result = issuer.serve(listener, uid, |name, binding| Ok(name == NAME && binding == BINDING)) => result?,
                _ = commands.next_line() => (),
            }
        }
        [role, port] if role == "edge" => {
            let port: u16 = port.parse()?;
            ensure!(port >= 1024, "specify a high test port");
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
            let client = Client::new(socket, uid, Anchor::read(&public, uid)?);
            let certs = Arc::new(Certificates::default());
            let slot = certs.reserve(NAME, BINDING)?;
            #[allow(deprecated, reason = "fixture uses the configured TLS provider")]
            let provider = rustls::ServerConfig::builder().crypto_provider().clone();
            slot.renew(&client, &provider).await?;
            let config = rustls::ServerConfig::builder_with_provider(provider.clone())
                .with_safe_default_protocol_versions()?
                .with_no_client_auth()
                .with_cert_resolver(certs.clone());
            let tls = TlsAcceptor::from(Arc::new(config));
            println!("ready");
            loop {
                tokio::select! {
                    command = commands.next_line() => match command?.as_deref() {
                        Some("renew") => {
                            let _ = slot.renew(&client, &provider).await;
                            println!("{}", serde_json::to_string(&slot.status())?);
                        },
                        Some("retire") => {
                            ensure!(certs.remove(&slot), "missing fixture certificate");
                            println!("retired");
                        },
                        None => break,
                        _ => bail!("unexpected test command"),
                    },
                    result = listener.accept() => {
                        let (tcp, _) = result?;
                        let tls = tls.clone();
                        tokio::spawn(timeout(Duration::from_secs(5), async move {
                            let Ok(stream) = tls.accept(tcp).await else { return };
                            let service = service_fn(|_| async {
                                Ok::<_, Infallible>(Response::builder()
                                    .header("Cache-Control", "no-store")
                                    .header("Content-Type", "text/plain")
                                    .body(Full::new(Bytes::from_static(b"secure"))).unwrap())
                            });
                            let _ = http1::Builder::new().keep_alive(false)
                                .serve_connection(TokioIo::new(stream), service).await;
                        }));
                    }
                }
            }
        }
        _ => bail!("use the isolated check-issuer.mjs harness"),
    }
    Ok(())
}
