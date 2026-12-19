//! Edge half. Never create a provider client or open review-service files.
use super::*;
use crate::{
    ingress::{
        Backend, Channel, Opening,
        grant::preview::{self, Preview},
        tailnet::{Coverage, CoverageLease, Reviewer},
    },
    review::{
        boot_time,
        control::{page, tasks::Tasks},
    },
};
use anyhow::Context;
use hyper::{Method, body::Bytes};
use std::{io, sync::Arc};
use tokio::io::AsyncReadExt;

struct Site {
    endpoint: Endpoint,
    coverage: Coverage,
    control: CoverageLease,
    tasks: Tasks,
}

pub struct Gateway(Arc<Site>);

impl Gateway {
    pub async fn open(endpoint: Endpoint, coverage: Coverage) -> Result<Self> {
        ensure!(
            ipc::uid() == endpoint.assignment.edge_uid,
            "wrong review edge UID"
        );
        let control = coverage.control().await?;
        ensure!(
            control.name() == endpoint.assignment.control && control.active(),
            "review site mismatch"
        );
        Ok(Self(Arc::new(Site {
            endpoint,
            coverage,
            control,
            tasks: Tasks::new(),
        })))
    }

    /// Attach after verifying a new approved transport incarnation.
    /// A lost registration permanently invalidates the approval.
    pub async fn attach(&self, peer: Reviewer) -> Result<Relay> {
        let site = &self.0;
        ensure!(
            site.control.admits(&peer) && peer.account() == site.endpoint.assignment.account,
            "review peer mismatch"
        );
        let (mut stream, answer) = site.connect(peer.id(), Purpose::Attach, None).await?;
        let Welcome::Attached(link) = answer else {
            anyhow::bail!("registration refused")
        };
        ensure!(
            !link.is_nil() && site.control.admits(&peer),
            "expired review peer"
        );
        let client = Arc::new(Client {
            site: site.clone(),
            process: ipc::peer(&stream)?,
            link,
            peer: peer.clone(),
        });
        let monitor = site.clone();
        site.tasks.start(async move {
            tokio::select! {
                _=stream.read_u8()=>(),
                _=monitor.control.revoked()=>(),
                _=peer.revoked()=>(),
            }
            peer.revoke();
            Ok(())
        })?;
        Ok(Relay(Arc::new(Attached(client))))
    }

    #[cfg(feature = "native-review")]
    pub(in crate::review::control) async fn lost(&self) {
        self.0.control.revoked().await
    }

    pub async fn shutdown(&self) -> Result<()> {
        self.0.close();
        self.0.tasks.drained().await
    }
}
impl Drop for Gateway {
    fn drop(&mut self) {
        self.0.close()
    }
}

impl Site {
    fn close(&self) {
        self.tasks.close();
        self.control.close();
    }

    async fn connect(
        &self,
        reviewer: Uuid,
        purpose: Purpose,
        process: Option<ipc::Peer>,
    ) -> Result<(UnixStream, Welcome)> {
        ensure!(
            self.control.active() && self.tasks.healthy(),
            "review site closed"
        );
        let mut stream =
            ipc::connect(&self.endpoint.socket, self.endpoint.assignment.review_uid).await?;
        let peer = ipc::peer(&stream)?;
        ensure!(
            process.is_none_or(|p| p == peer),
            "review service restarted"
        );
        write(
            &mut stream,
            &Hello {
                version: PROTOCOL,
                assignment: self.endpoint.assignment.clone(),
                reviewer,
                purpose,
            },
        )
        .await?;
        let reply = read(&mut stream, SHORT).await?;
        Ok((stream, reply))
    }
}

struct Client {
    site: Arc<Site>,
    process: ipc::Peer,
    link: Uuid,
    peer: Reviewer,
}
impl Client {
    fn active(&self) -> bool {
        self.site.control.admits(&self.peer)
    }
    async fn connect(&self, purpose: Purpose) -> Result<(UnixStream, Welcome)> {
        ensure!(self.active(), "review peer expired");
        self.site
            .connect(self.peer.id(), purpose, Some(self.process))
            .await
    }
}
struct Attached(Arc<Client>);
impl Drop for Attached {
    fn drop(&mut self) {
        self.0.peer.revoke()
    }
}

/// Use only as the control callback for this specific reviewer. No shared
/// connection or provider session is transferred between approved peers.
#[derive(Clone)]
pub struct Relay(Arc<Attached>);
impl Relay {
    pub async fn handle(
        &self,
        peer: Reviewer,
        request: hyper::Request<Bytes>,
    ) -> hyper::Response<Bytes> {
        self.send(peer, request)
            .await
            .unwrap_or_else(|_| page::denied())
    }

    async fn send(&self, peer: Reviewer, request: hyper::Request<Bytes>) -> Result<page::Reply> {
        let client = &self.0.0;
        ensure!(
            peer.id() == client.peer.id()
                && peer.active()
                && matches!(request.method(), &Method::GET | &Method::POST),
            "wrong review request"
        );
        let (mut stream, answer) = client
            .connect(Purpose::Browser { link: client.link })
            .await?;
        ensure!(matches!(answer, Welcome::Browser), "bad review handshake");
        let path = request
            .uri()
            .path_and_query()
            .context("invalid review path")?
            .as_str();
        ensure!(
            path.len() <= 512 && request.body().len() <= 128,
            "oversized review request"
        );
        write(
            &mut stream,
            &Request {
                post: request.method() == Method::POST,
                path: path.to_string(),
                headers: encode(request.headers())?,
                body: std::str::from_utf8(request.body())?.to_string(),
            },
        )
        .await?;
        let reply: Response = read(&mut stream, Duration::from_secs(40)).await?;
        ensure!(reply.length <= MAX_DOCUMENT, "large review reply");
        let mut body = vec![0; reply.length];
        timeout(SHORT, stream.read_exact(&mut body)).await??;
        ensure!(client.active(), "expired review response");
        let mut result = hyper::Response::new(Bytes::from(body));
        *result.status_mut() = hyper::StatusCode::from_u16(reply.status)?;
        *result.headers_mut() = decode(reply.headers)?;
        if reply.continuation {
            ensure!(
                path == "/confirm"
                    && request.method() == Method::POST
                    && result.status().is_success(),
                "unexpected review continuation"
            );
            let client = client.clone();
            let site = client.site.clone();
            site.tasks.start(async move {
                // A rejected or cancelled preflight has no active traffic.
                if let Ok((owner, coverage)) = publish(&client, &mut stream).await {
                    serve(&client, owner, coverage, stream).await?;
                }
                Ok(())
            })?;
        }
        Ok(result)
    }
}

impl Proof {
    fn limit(self, check: preview::Check) -> Result<preview::Check> {
        let now = boot_time()?;
        ensure!(
            self.checked <= now
                && now < self.until
                && self.until - self.checked <= Duration::from_secs(20),
            "stale approval"
        );
        Ok(check.cap_at(self.until))
    }
}

async fn publish(
    client: &Arc<Client>,
    stream: &mut UnixStream,
) -> Result<(Preview, CoverageLease)> {
    let Command::Reserve { run, session } = read(stream, Duration::from_secs(25)).await? else {
        anyhow::bail!("expected a review reservation")
    };
    let mut launch = client.peer.launch(run, session)?;
    let name = launch.name();
    let coverage = client
        .site
        .coverage
        .launch(&client.peer, &name, run)
        .await?;
    write(stream, &Reply::Reserved(name)).await?;
    let check = tokio::select! {
        _=coverage.revoked()=>anyhow::bail!("review coverage expired"),
        _=client.peer.revoked()=>anyhow::bail!("review peer lost"),
        message=read(stream,Duration::from_secs(85))=>message?,
    };
    let Command::Publish(proof) = check else {
        anyhow::bail!("expected guest approval")
    };
    let check = proof.limit(launch.start_check()?)?;
    let backend = Arc::new(GuestBackend {
        client: client.clone(),
        run,
    });
    let (owner, ticket) = launch.ready_private(backend, check)?;
    if let Err(error) = write(stream, &Reply::Ready(ticket.into_form_value())).await {
        owner.withdraw().await?;
        return Err(error);
    }
    Ok((owner, coverage))
}

async fn serve(
    client: &Client,
    mut owner: Preview,
    coverage: CoverageLease,
    mut stream: UnixStream,
) -> Result<()> {
    let pump = async {
        loop {
            let command = read(&mut stream, Duration::from_secs(5)).await?;
            if !coverage.admits(&client.peer) {
                break;
            }
            match command {
                Command::Verify(proof) => {
                    let check = owner.start_check()?;
                    owner.verified(proof.limit(check)?)?;
                }
                Command::Heartbeat if owner.heartbeat() => (),
                _ => break,
            }
            write(&mut stream, &Reply::Live).await?;
        }
        anyhow::Ok(())
    };
    let _ = pump.await;
    owner.withdraw().await?;
    // Loss of this reply leaves the review service unable to prove drain.
    let _ = write(&mut stream, &Reply::Drained).await;
    Ok(())
}

/// The only remote guest backend. Each open goes to the same authenticated
/// service process and exact run. No request data can supply a destination.
pub(crate) struct GuestBackend {
    client: Arc<Client>,
    run: Uuid,
}
impl GuestBackend {
    pub(crate) fn run(&self) -> Uuid {
        self.run
    }
    async fn stream(&self) -> Result<Channel> {
        let (stream, answer) = self
            .client
            .connect(Purpose::Stream {
                link: self.client.link,
                run: self.run,
            })
            .await?;
        ensure!(
            matches!(answer, Welcome::Stream) && self.available(),
            "review stream unavailable"
        );
        Ok(Box::new(stream))
    }
}
impl Backend for GuestBackend {
    fn available(&self) -> bool {
        self.client.active()
    }
    fn open(&self) -> Opening<'_> {
        Box::pin(async move {
            self.stream()
                .await
                .map_err(|_| io::Error::other("review stream unavailable"))
        })
    }
}
