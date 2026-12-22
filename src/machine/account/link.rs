//! One flight at a time on an authenticated, replaceable control channel.
//! A failed write or cancellation drops the transport. Reconnecting creates a
//! new epoch-bound data capability and never replays a launch automatically.
use crate::machine::{
    edge::{
        protocol::{Action, Applied, Hello, Purpose, Request, Response, Session, Welcome},
        store,
    },
    ipc,
    policy::{Account, EDGE_SOCKET, Machine},
};
use anyhow::{Context, Result, bail, ensure};
use std::{io, os::fd::AsRawFd, path::Path, time::Duration};
use tokio::{
    net::UnixStream,
    sync::{Mutex, watch},
    time::timeout,
};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub struct Peer {
    pub session: Session,
    pub proof: Uuid,
    pub identity: ipc::Peer,
}

struct Connection {
    stream: UnixStream,
    auth: Peer,
    revision: u64,
    sequence: u64,
    active: watch::Sender<Option<Peer>>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.active.send_replace(None);
    }
}

// The edge sends one reply per request and no unsolicited frames. Between
// requests, a readable channel means EOF or an invalid frame. Check the
// kernel directly so a restart is visible even before the next agent pulse
// or Tokio readiness notification.
pub(super) fn reusable(stream: &UnixStream) -> bool {
    let mut event = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: poll receives one valid pollfd for the borrowed stream.
        let count = unsafe { libc::poll(&raw mut event, 1, 0) };
        if count >= 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return count == 0;
        }
    }
}

pub struct Link {
    account: Account,
    installation: Uuid,
    current: Mutex<Option<Connection>>,
    active: watch::Sender<Option<Peer>>,
}

pub(super) async fn check(
    machine: &Machine,
    account: &Account,
    proof: String,
) -> Result<crate::machine::edge::protocol::Health> {
    let mut stream = ipc::connect(Path::new(EDGE_SOCKET), machine.edge_uid).await?;
    let challenge = Uuid::new_v4();
    ipc::send(
        &mut stream,
        &Hello {
            protocol: ipc::VERSION,
            installation: machine.id,
            account: account.id,
            proof,
            purpose: Purpose::Check { challenge },
        },
    )
    .await?;
    let response: crate::machine::edge::protocol::Health = ipc::read(&mut stream).await?;
    ensure!(
        response.challenge == challenge && response.protocol == ipc::VERSION,
        "incompatible_edge"
    );
    ensure!(response.revision == machine.revision, "edge_policy_changed");
    if let Some(name) = &response.dashboard {
        ensure!(
            store::valid_assignment(account.id, name.binding, &name.hostname, true),
            "invalid_dashboard"
        );
    }
    Ok(response)
}

impl Link {
    pub fn new(account: &Account, installation: Uuid) -> Self {
        Self {
            account: account.clone(),
            installation,
            current: Mutex::new(None),
            active: watch::channel(None).0,
        }
    }

    #[cfg(test)]
    pub(super) fn fixture_session(&self, peer: Peer) {
        self.active.send_replace(Some(peer));
    }

    pub fn watch(&self) -> watch::Receiver<Option<Peer>> {
        self.active.subscribe()
    }

    fn policy(&self) -> Result<Machine> {
        let m = Machine::load()?;
        ensure!(
            m.id == self.installation && m.account(self.account.uid)?.id == self.account.id,
            "account_changed"
        );
        Ok(m)
    }

    async fn connect(&self) -> Result<Connection> {
        let m = self.policy()?;
        let mut stream = ipc::connect(Path::new(EDGE_SOCKET), m.edge_uid)
            .await
            .context("edge_unavailable")?;
        let identity = ipc::peer(&stream)?;
        let data_proof = Uuid::new_v4();
        ipc::send(
            &mut stream,
            &Hello {
                protocol: ipc::VERSION,
                installation: m.id,
                account: self.account.id,
                proof: self.account.proof()?,
                purpose: Purpose::Serve { data_proof },
            },
        )
        .await?;
        let welcome: Welcome = ipc::read(&mut stream)
            .await
            .context("enrollment_rejected")?;
        ensure!(
            welcome.protocol == ipc::VERSION
                && !welcome.session.epoch.is_nil()
                && !welcome.session.id.is_nil(),
            "incompatible_edge"
        );
        store::endorse(&self.account, m.issuer_uid, &welcome.dashboard, true)?;
        let auth = Peer {
            session: welcome.session,
            proof: data_proof,
            identity,
        };
        self.active.send_replace(Some(auth));
        Ok(Connection {
            stream,
            auth,
            active: self.active.clone(),
            revision: welcome.revision,
            sequence: 0,
        })
    }

    pub async fn request(&self, action: Action) -> Result<Applied> {
        let mut slot = self.current.lock().await;
        // Reconnect only before constructing the request. A disconnect
        // during the exchange still fails without replaying the operation.
        let mut conn = match slot.take().filter(|conn| reusable(&conn.stream)) {
            Some(conn) => conn,
            None => timeout(Duration::from_secs(3), self.connect())
                .await
                .context("edge_handshake_timeout")??,
        };
        // A mutation can be the first request following an administrator
        // change. Use the current revision before sending it. If an update
        // races this read, fail explicitly without replaying the operation.
        let revision = if matches!(action, Action::Pulse { .. }) {
            conn.revision
        } else {
            let revision = self.policy()?.revision;
            ensure!(revision >= conn.revision, "policy_changed");
            revision
        };
        conn.sequence = conn.sequence.checked_add(1).context("reconnect_required")?;
        let req = Request {
            session: conn.auth.session,
            revision,
            sequence: conn.sequence,
            operation: Uuid::new_v4(),
            observed: ipc::stamp()?,
            action,
        };
        let reply: Response = timeout(Duration::from_secs(3), async {
            ipc::send(&mut conn.stream, &req).await?;
            ipc::read(&mut conn.stream).await
        })
        .await
        .context("edge_timeout")??;
        ensure!(
            reply.operation == req.operation && reply.revision >= req.revision,
            "invalid_edge_response"
        );
        conn.revision = reply.revision;
        *slot = Some(conn);
        match reply.result {
            Ok(response) => Ok(response),
            Err(reason) => bail!("{reason}"),
        }
    }

    pub async fn finish(&self, run: Uuid) -> Result<()> {
        ensure!(
            matches!(self.request(Action::Finish(run)).await?, Applied::Done),
            "finish_pending"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn idle_edge_must_still_be_connected_and_quiet() -> io::Result<()> {
        let (agent, edge) = UnixStream::pair()?;
        assert!(reusable(&agent));
        // A concurrent fork can hold the socket until exec, even with
        // CLOEXEC. Model the extra descriptor and shut down the socket
        // itself to make EOF visible without a reactor turn.
        let edge = edge.into_std()?;
        let inherited = edge.try_clone()?;
        drop(edge);
        assert!(reusable(&agent));
        inherited.shutdown(std::net::Shutdown::Write)?;
        assert!(!reusable(&agent));

        // An ordinary process exit closes the last descriptor eventually.
        let (agent, edge) = UnixStream::pair()?;
        drop(edge);
        timeout(Duration::from_secs(3), agent.readable()).await??;
        assert!(!reusable(&agent));

        let (agent, mut edge) = UnixStream::pair()?;
        edge.write_all(b"unexpected").await?;
        assert!(!reusable(&agent));
        Ok(())
    }
}
