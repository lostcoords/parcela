//! One request per authenticated Unix connection. A tightly bounded frame
//! carries a version, a one-byte name length, the name and a DER SPKI.
//! The response contains only a status, the leaf and the intermediate.
use super::{Anchor, Certificate, Signer, local_name};
use anyhow::{Context, Result, ensure};
use rcgen::{KeyPair, PublicKeyData};
use rustls::crypto::CryptoProvider;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use time::OffsetDateTime;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::{OnceCell, Semaphore},
    task::{JoinSet, spawn_blocking},
    time::timeout,
};

const VERSION: u8 = 1;
const ISSUED: u8 = 0;
const DENIED: u8 = 1;
const FAILED: u8 = 2;
const MAX_JOBS: usize = 16;
const MAX_PER_SECOND: u32 = 32;
const MAX_REQUEST: usize = 512;
const MAX_RESPONSE: usize = 8 * 1024;

async fn receive(stream: &mut UnixStream, limit: usize) -> Result<Vec<u8>> {
    let mut frame = Vec::new();
    stream
        .take((limit + 1) as u64)
        .read_to_end(&mut frame)
        .await?;
    ensure!(
        frame.len() <= limit && frame.len() >= 2 && frame[0] == VERSION,
        "invalid issuer frame"
    );
    Ok(frame)
}

impl Signer {
    /// Bind the socket under the signer identity in its protected runtime
    /// directory. 'authorized' performs an independent read of the machine
    /// reservation and current enrollment, never a claim from the request.
    pub async fn serve(
        self,
        listener: UnixListener,
        edge_uid: u32,
        authorized: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Result<()> {
        let signer = Arc::new(self);
        let authorized = Arc::new(authorized);
        let jobs = Arc::new(Semaphore::new(MAX_JOBS));
        let mut tasks = JoinSet::new();
        let mut window = Instant::now();
        let mut requests = 0;
        loop {
            while tasks.try_join_next().is_some() {}
            let (mut stream, _) = listener.accept().await?;
            if !stream
                .peer_cred()
                .is_ok_and(|credentials| credentials.uid() == edge_uid)
            {
                continue;
            }
            if window.elapsed() >= Duration::from_secs(1) {
                window = Instant::now();
                requests = 0;
            }
            if requests >= MAX_PER_SECOND {
                continue;
            }
            let Ok(permit) = jobs.clone().try_acquire_owned() else {
                continue;
            };
            requests += 1;
            let authorized = authorized.clone();
            let signer = signer.clone();
            tasks.spawn(async move {
                let request = async {
                    let frame = receive(&mut stream, MAX_REQUEST).await?;
                    let name_len = frame[1] as usize;
                    ensure!(frame.len() > 2 + name_len, "short certificate request");
                    let (name, spki) = frame[2..].split_at(name_len);
                    let name = std::str::from_utf8(name)?;
                    local_name(name)?;
                    let name = name.to_owned();
                    let spki = spki.to_owned();
                    // Keep the permit even when a blocked reservation lookup
                    // outlives the IPC deadline. Signing never blocks Tokio.
                    let (response, _permit) = spawn_blocking(move || {
                        let response = if !authorized(&name) {
                            vec![VERSION, DENIED]
                        } else if let Ok([leaf, issuer]) =
                            signer.sign(&name, &spki, OffsetDateTime::now_utc())
                        {
                            let mut bytes = vec![VERSION, ISSUED];
                            bytes.extend_from_slice(&(leaf.len() as u16).to_be_bytes());
                            bytes.extend_from_slice(&leaf);
                            bytes.extend_from_slice(&issuer);
                            bytes
                        } else {
                            vec![VERSION, FAILED]
                        };
                        (response, permit)
                    })
                    .await?;
                    ensure!(response.len() <= MAX_RESPONSE, "oversized issuer response");
                    stream.write_all(&response).await?;
                    stream.shutdown().await?;
                    Ok::<_, anyhow::Error>(())
                };
                let _ = timeout(Duration::from_secs(1), request).await;
            });
        }
    }
}

type Job = OnceCell<Result<Option<Certificate>, String>>;

/// The private key is generated at the edge and never sent to the signer.
/// Authenticate the service before writing, then verify the returned chain
/// against independently installed trust and the exact requested DNS name.
pub struct Client {
    socket: PathBuf,
    issuer_uid: u32,
    pub(super) anchor: Anchor,
    jobs: Mutex<HashMap<String, Weak<Job>>>,
}

impl Client {
    pub fn new(socket: PathBuf, issuer_uid: u32, anchor: Anchor) -> Self {
        Self {
            socket,
            issuer_uid,
            anchor,
            jobs: Mutex::default(),
        }
    }

    pub async fn issue(&self, name: &str, provider: &CryptoProvider) -> Result<Certificate> {
        self.authorized(name, provider)
            .await?
            .context("certificate name is not reserved")
    }

    // Distinguish a revoked reservation from a temporary issuer outage.
    pub(super) async fn authorized(
        &self,
        name: &str,
        provider: &CryptoProvider,
    ) -> Result<Option<Certificate>> {
        local_name(name)?;
        let job = {
            let mut jobs = self
                .jobs
                .lock()
                .map_err(|_| anyhow::anyhow!("issuer queue unavailable"))?;
            jobs.retain(|_, value| value.strong_count() > 0);
            if let Some(job) = jobs.get(name).and_then(Weak::upgrade) {
                job
            } else {
                ensure!(jobs.len() < MAX_JOBS, "issuer queue full");
                let job = Arc::new(Job::new());
                jobs.insert(name.to_owned(), Arc::downgrade(&job));
                job
            }
        };
        job.get_or_init(|| async {
            timeout(Duration::from_secs(2), self.request(name, provider))
                .await
                .context("issuer timeout")
                .and_then(|result| result)
                .map_err(|err| err.to_string())
        })
        .await
        .clone()
        .map_err(anyhow::Error::msg)
    }

    async fn request(&self, name: &str, provider: &CryptoProvider) -> Result<Option<Certificate>> {
        let mut stream = UnixStream::connect(&self.socket)
            .await
            .context("issuer unavailable")?;
        ensure!(
            stream.peer_cred()?.uid() == self.issuer_uid,
            "wrong issuer identity"
        );
        let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        stream.write_all(&[VERSION, name.len().try_into()?]).await?;
        stream.write_all(name.as_bytes()).await?;
        stream.write_all(&key.subject_public_key_info()).await?;
        stream.shutdown().await?;
        let bytes = receive(&mut stream, MAX_RESPONSE).await?;
        if bytes[1] == DENIED {
            return Ok(None);
        }
        ensure!(
            bytes[1] == ISSUED && bytes.len() >= 4,
            "issuer refused request"
        );
        let n = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
        ensure!(n != 0 && bytes.len() > 4 + n, "invalid issuer chain");
        let (leaf, intermediate) = bytes[4..].split_at(n);
        Certificate::local(
            name,
            [leaf.to_owned().into(), intermediate.to_owned().into()],
            key.into(),
            &self.anchor,
            provider,
        )
        .map(Some)
    }
}
