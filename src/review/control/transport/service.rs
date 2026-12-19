//! Review-service half. Endpoint and listener are provisioned outside any
//! checkout. A guest stream is possible only for the current live peer and
//! an exact, locally attached review channel.
use super::*;
use crate::{
    ingress::Backend,
    review::{authority::Revocation, channel::ReviewChannel, control::State, sandbox::Guest},
    state::private::Lock,
};
use anyhow::Context;
use hyper::{Method, body::Bytes};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
    sync::{Semaphore, oneshot},
};

pub(in crate::review::control) struct Registry {
    // Remain the sole owner of the role after the listener stops. The last
    // provider or teardown worker still holds its Arc<State> and registry.
    _ownership: Lock,
    assignment: Assignment,
    peers: Mutex<HashMap<Uuid, Peer>>,
}

struct Registration {
    reviewer: Uuid,
    process: ipc::Peer,
    link: Uuid,
    revoked: Revocation,
    guest: Mutex<Weak<ReviewChannel>>,
}
#[derive(Clone)]
pub(in crate::review::control) struct Peer(Arc<Registration>);
impl Peer {
    /// The service's login identity is fresh on every registration, even
    /// if a subsequent edge connection presents the same reviewer UUID.
    pub fn id(&self) -> Uuid {
        self.0.link
    }
    pub fn active(&self) -> bool {
        !self.0.revoked.ended()
    }
    pub async fn revoked(&self) {
        self.0.revoked.revoked().await
    }
    fn register(&self, channel: &Arc<ReviewChannel>) -> Result<()> {
        let mut slot = self.0.guest.lock().expect("review channel");
        ensure!(
            self.active() && slot.upgrade().is_none_or(|g| !g.available()),
            "guest already registered"
        );
        *slot = Arc::downgrade(channel);
        Ok(())
    }
    async fn stream(&self, mut stream: UnixStream, run: Uuid) -> Result<()> {
        let guest = self
            .0
            .guest
            .lock()
            .expect("review channel")
            .upgrade()
            .context("missing review guest")?;
        ensure!(
            guest.launch() == run && self.active() && guest.available(),
            "wrong review guest"
        );
        let mut channel = timeout(SHORT, guest.open()).await??;
        ensure!(
            self.active() && guest.available(),
            "guest lost during admission"
        );
        write(&mut stream, &Welcome::Stream).await?;
        tokio::select! {
            _=self.revoked()=>(),
            _=tokio::io::copy_bidirectional(&mut stream,&mut channel)=>(),
        }
        Ok(())
    }
}

impl Registry {
    pub async fn listen(
        endpoint: Endpoint,
        account: Uuid,
        control: &str,
    ) -> Result<(Self, UnixListener)> {
        let assignment = endpoint.assignment;
        ensure!(
            assignment.account == account
                && assignment.control == control
                && ipc::uid() == assignment.review_uid,
            "wrong review enrollment"
        );
        let ownership = Lock::acquire(&endpoint.socket.with_extension("lock"))?;
        let listener = ipc::bind(&endpoint.socket, 0o660).await?;
        Ok((
            Self {
                _ownership: ownership,
                assignment,
                peers: Mutex::default(),
            },
            listener,
        ))
    }

    pub fn host(&self) -> &str {
        &self.assignment.control
    }

    pub fn admits(&self, peer: &Peer) -> bool {
        self.peers
            .lock()
            .expect("review peers")
            .get(&peer.0.reviewer)
            .is_some_and(|p| Arc::ptr_eq(&p.0, &peer.0))
            && peer.active()
    }

    fn lookup(&self, reviewer: Uuid, caller: ipc::Peer, link: Uuid) -> Result<Peer> {
        self.peers
            .lock()
            .expect("review peers")
            .get(&reviewer)
            .filter(|p| p.0.process == caller && p.0.link == link && p.active())
            .cloned()
            .context("review peer not attached")
    }

    async fn attach(
        &self,
        mut stream: UnixStream,
        caller: ipc::Peer,
        reviewer: Uuid,
        state: &State,
    ) -> Result<()> {
        let closed = &state.closed;
        let peer = Peer(Arc::new(Registration {
            reviewer,
            process: caller,
            link: Uuid::new_v4(),
            revoked: Revocation::new(),
            guest: Mutex::default(),
        }));
        {
            let mut peers = self.peers.lock().expect("review peers");
            ensure!(
                peers.len() < 32 && !peers.contains_key(&reviewer) && !closed.ended(),
                "duplicate or unavailable peer"
            );
            peers.insert(reviewer, peer.clone());
        }
        if write(&mut stream, &Welcome::Attached(peer.0.link))
            .await
            .is_ok()
        {
            tokio::select! {
                _=closed.revoked()=>(),
                _=stream.read_u8()=>(),
            }
        }
        peer.0.revoked.revoke();
        state.authority.expire_peer(peer.id());
        self.peers.lock().expect("review peers").remove(&reviewer);
        Ok(())
    }
}

impl State {
    pub(in crate::review::control) async fn accept(
        self: Arc<Self>,
        socket: UnixListener,
    ) -> Result<()> {
        // 32 monitored peers, the review connection pool, and the single
        // guest's parallel app streams have independent upper bounds.
        let slots = Arc::new(Semaphore::new(96));
        loop {
            let (stream, _) = tokio::select! {
                biased;
                _=self.closed.revoked()=>return Ok(()),
                incoming=socket.accept()=>incoming?,
            };
            let Ok(caller) = ipc::peer(&stream) else {
                continue;
            };
            if caller.uid != self.links.assignment.edge_uid {
                continue;
            }
            let Ok(permit) = slots.clone().try_acquire_owned() else {
                continue;
            };
            let worker = self.clone();
            if self
                .tasks
                .start(async move {
                    let _permit = permit;
                    let _ = worker.dispatch(stream, caller).await;
                    Ok(())
                })
                .is_err()
            {
                return Ok(());
            }
        }
    }
    async fn dispatch(self: Arc<Self>, mut stream: UnixStream, caller: ipc::Peer) -> Result<()> {
        let hello: Hello = read(&mut stream, SHORT).await?;
        ensure!(
            hello.version == PROTOCOL
                && hello.assignment == self.links.assignment
                && !hello.reviewer.is_nil()
                && !self.closed.ended(),
            "wrong review assignment"
        );
        match hello.purpose {
            Purpose::Attach => {
                self.links
                    .attach(stream, caller, hello.reviewer, &self)
                    .await
            }
            Purpose::Stream { link, run } => {
                self.links
                    .lookup(hello.reviewer, caller, link)?
                    .stream(stream, run)
                    .await
            }
            Purpose::Browser { link } => {
                let peer = self.links.lookup(hello.reviewer, caller, link)?;
                write(&mut stream, &Welcome::Browser).await?;
                let request: Request = read(&mut stream, SHORT).await?;
                ensure!(
                    request.path.starts_with('/')
                        && request.path.len() <= 512
                        && request.body.len() <= 128,
                    "invalid review form"
                );
                let mut input = hyper::Request::builder()
                    .method(if request.post {
                        Method::POST
                    } else {
                        Method::GET
                    })
                    .uri(request.path)
                    .body(Bytes::from(request.body))?;
                *input.headers_mut() = decode(request.headers)?;
                let (give, take) = oneshot::channel();
                let reply = self.handle(peer, input, take).await;
                let length = reply.body().len();
                ensure!(length <= MAX_DOCUMENT, "oversized review document");
                let continuation = !give.is_closed();
                write(
                    &mut stream,
                    &Response {
                        status: reply.status().as_u16(),
                        headers: encode(reply.headers())?,
                        length,
                        continuation,
                    },
                )
                .await?;
                timeout(SHORT, stream.write_all(reply.body())).await??;
                if continuation {
                    let _ = give.send(stream);
                }
                Ok(())
            }
        }
    }
}

/// A continuation belongs to one confirmed operation. Every transition is
/// request/reply. Dropping an unacknowledged publication retains its audit.
pub(in crate::review::control) struct Portal {
    stream: UnixStream,
    pub name: String,
    run: Uuid,
    published: bool,
    drained: bool,
}

impl Portal {
    pub async fn reserve(mut stream: UnixStream, run: Uuid, session: Uuid) -> Result<Self> {
        write(&mut stream, &Command::Reserve { run, session }).await?;
        let Reply::Reserved(name) = read(&mut stream, Duration::from_secs(6)).await? else {
            anyhow::bail!("review preflight failed")
        };
        ensure!(
            name.len() <= 253
                && name
                    .split('.')
                    .all(|s| crate::project::config::dns_label(s).is_ok())
                && name.starts_with("pr-")
                && name.contains('.'),
            "invalid preview site"
        );
        Ok(Self {
            stream,
            name,
            run,
            published: false,
            drained: false,
        })
    }
    pub async fn lost(&mut self) {
        let _ = self.stream.read_u8().await;
    }
    pub fn active(&self) -> bool {
        self.published && !self.drained
    }
    fn approval(guest: &Guest) -> Proof {
        Proof {
            checked: guest.decision().checked_at(),
            until: guest.valid_until(),
        }
    }
    pub async fn publish(&mut self, peer: &Peer, guest: &Guest) -> Result<String> {
        ensure!(
            self.run == guest.decision().run()
                && guest.decision().peer() == peer.id()
                && !self.published,
            "wrong review grant"
        );
        peer.register(&guest.channel()?)?;
        self.published = true;
        write(&mut self.stream, &Command::Publish(Self::approval(guest))).await?;
        let Reply::Ready(ticket) = read(&mut self.stream, SHORT).await? else {
            anyhow::bail!("review admission failed")
        };
        ensure!(
            ticket.len() == 64 && ticket.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid admission ticket"
        );
        Ok(ticket)
    }
    pub async fn heartbeat(&mut self, renew: Option<&Guest>) -> Result<bool> {
        if !self.active() {
            return Ok(false);
        }
        let update = renew.map_or(Command::Heartbeat, |g| Command::Verify(Self::approval(g)));
        write(&mut self.stream, &update).await?;
        match read(&mut self.stream, SHORT).await? {
            Reply::Live => Ok(true),
            Reply::Drained => {
                self.drained = true;
                Ok(false)
            }
            _ => anyhow::bail!("invalid review heartbeat"),
        }
    }
    pub async fn withdraw(mut self) -> Result<()> {
        if !self.active() {
            return Ok(());
        }
        write(&mut self.stream, &Command::Withdraw).await?;
        ensure!(
            matches!(
                read(&mut self.stream, Duration::from_secs(8)).await?,
                Reply::Drained
            ),
            "unconfirmed guest drain"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;
