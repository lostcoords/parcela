//! A TLS connection may begin unassigned. Its first approved operation
//! pins the entire connection, including every H2 stream, to one live
//! incarnation, enrollment and verifier epoch.
use super::*;
use crate::{ingress::Channel as Stream, machine::control::serve_https};

#[derive(Clone, Copy)]
enum Expected {
    Challenge,
    Compare,
    Login,
    Logout,
    Data,
}

impl Invitation {
    fn select(&mut self, claim: &[u8; 32], visitor: Uuid) -> Result<()> {
        ensure!(
            self.selected.is_none()
                && self.claim.as_ref() == Some(claim)
                && ipc::stamp()? < self.ends,
            UNAVAILABLE
        );
        self.claim = None;
        self.selected = Some(visitor);
        Ok(())
    }
}

impl Ticket {
    fn new(session: Session, verified: &Authority) -> Self {
        Self {
            session,
            verified: verified.clone(),
            visitor: Visitor {
                id: Uuid::new_v4(),
                node: verified.binding.node.clone(),
                user: verified.binding.user.get(),
                incarnation: verified.incarnation.get(),
            },
            retired: watch::channel(()).0,
            challenge: None,
            sessions: VecDeque::new(),
        }
    }

    fn accept(&mut self, action: &Request) -> Result<Expected> {
        match action {
            Request::Register { .. } | Request::Login => {
                self.challenge = None;
                Ok(Expected::Challenge)
            }
            Request::Prove { cookie, .. } | Request::Assert { cookie, .. } => {
                let hash = digest(cookie.as_bytes());
                ensure!(self.challenge.as_ref() == Some(&hash), UNAVAILABLE);
                self.challenge = None;
                Ok(if matches!(action, Request::Prove { .. }) {
                    Expected::Compare
                } else {
                    Expected::Login
                })
            }
            Request::Manage {
                session,
                path,
                post,
            } => {
                let hash = digest(session.as_bytes());
                let index = self
                    .sessions
                    .iter()
                    .position(|id| id == &hash)
                    .context(UNAVAILABLE)?;
                Ok(if path == "/api/logout" && post.is_some() {
                    self.sessions.remove(index);
                    Expected::Logout
                } else {
                    Expected::Data
                })
            }
        }
    }

    fn received(&mut self, expected: Expected, reply: &Reply) -> Result<()> {
        match (expected, reply) {
            (_, Reply::Denied | Reply::Failure)
            | (Expected::Data, Reply::Data(_))
            | (Expected::Compare, Reply::Compare(_))
            | (Expected::Logout, Reply::SignedOut) => Ok(()),
            (Expected::Challenge, Reply::Challenge { cookie, .. }) => {
                let token = cookie
                    .strip_prefix(parcela_browser::COOKIE)
                    .and_then(|v| v.strip_prefix('='))
                    .and_then(|v| v.split(';').next())
                    .context(UNAVAILABLE)?;
                self.challenge = Some(digest(token.as_bytes()));
                Ok(())
            }
            (Expected::Login, Reply::Session(secret)) => {
                if self.sessions.len() >= 32 {
                    self.sessions.pop_front();
                }
                self.sessions.push_back(digest(secret.as_bytes()));
                Ok(())
            }
            _ => bail!(UNAVAILABLE),
        }
    }
}

struct Target {
    account: Arc<Account>,
    visitor: Visitor,
    expected: Expected,
    revoked: watch::Receiver<()>,
}

#[derive(Default)]
struct Connection {
    ticket: tokio::sync::OnceCell<(Uuid, watch::Receiver<()>)>,
    active: tokio::sync::Notify,
}

impl Connection {
    async fn pin(&self, target: &Target) -> Result<()> {
        let id = target.visitor.id;
        let (previous, _) = self
            .ticket
            .get_or_init(|| async { (id, target.revoked.clone()) })
            .await;
        self.active.notify_one();
        ensure!(id == *previous, UNAVAILABLE);
        Ok(())
    }

    async fn cancelled(&self) {
        self.active.notified().await;
        if let Some((_, closed)) = self.ticket.get() {
            let _ = closed.clone().changed().await;
        }
    }
}

impl Broker {
    fn target(&self, verified: &Authority, request: &Request) -> Result<Target> {
        self.expire()?;
        let mut live = self.live()?;
        let owner = self
            .registry
            .lookup(&self.tailnet, &monitor(&verified.binding))?;
        let (account, id) = match (owner, request) {
            (None, Request::Register { .. } | Request::Prove { .. }) => {
                let invite = live.invitation.as_ref().context(UNAVAILABLE)?;
                let account = live
                    .accounts
                    .values()
                    .filter_map(Weak::upgrade)
                    .find(|a| a.session == invite.session)
                    .context(UNAVAILABLE)?;
                let id = match (invite.selected, request) {
                    (None, Request::Register { claim }) => {
                        let ticket = Ticket::new(account.session, verified);
                        let id = ticket.visitor.id;
                        live.invitation
                            .as_mut()
                            .context(UNAVAILABLE)?
                            .select(claim, id)?;
                        live.tickets.insert(id, ticket);
                        id
                    }
                    (Some(id), Request::Prove { .. }) if !invite.compared => id,
                    _ => bail!(UNAVAILABLE),
                };
                (account, id)
            }
            (Some(owner), Request::Login | Request::Assert { .. } | Request::Manage { .. }) => {
                let account = live
                    .accounts
                    .get(&owner)
                    .and_then(Weak::upgrade)
                    .context(UNAVAILABLE)?;
                let id = if let Some(ticket) = live
                    .tickets
                    .values()
                    .find(|t| t.session == account.session && t.verified == *verified)
                {
                    ticket.visitor.id
                } else {
                    ensure!(matches!(request, Request::Login), UNAVAILABLE);
                    live.tickets
                        .retain(|_, t| t.verified.binding != verified.binding);
                    let ticket = Ticket::new(account.session, verified);
                    let id = ticket.visitor.id;
                    live.tickets.insert(id, ticket);
                    id
                };
                (account, id)
            }
            _ => bail!(UNAVAILABLE),
        };
        let ticket = live.tickets.get_mut(&id).context(UNAVAILABLE)?;
        ensure!(
            ticket.session == account.session && &ticket.verified == verified && account.rpc.live(),
            UNAVAILABLE
        );
        let expected = ticket.accept(request)?;
        Ok(Target {
            account,
            visitor: ticket.visitor.clone(),
            expected,
            revoked: ticket.retired.subscribe(),
        })
    }

    fn receive(&self, target: &Target, reply: &Reply) -> Result<()> {
        self.current(&target.account, target.visitor.id)?;
        let mut live = self.live()?;
        let ticket = live
            .tickets
            .get_mut(&target.visitor.id)
            .context(UNAVAILABLE)?;
        ticket.received(target.expected, reply)?;
        if matches!(reply, Reply::Compare(_)) {
            let invite = live.invitation.as_mut().context(UNAVAILABLE)?;
            ensure!(
                invite.session == target.account.session
                    && invite.selected == Some(target.visitor.id)
                    && ipc::stamp()? < invite.ends,
                UNAVAILABLE
            );
            invite.compared = true;
        }
        Ok(())
    }

    async fn browser(
        self: Arc<Self>,
        connection: Arc<Connection>,
        proof: Authority,
        request: Request,
    ) -> Result<Reply> {
        let edge = self.clone();
        let permit = self.workers.clone().try_acquire_owned()?;
        let (target, request) = timeout(
            SHORT,
            spawn_blocking(move || {
                let _permit = permit;
                let target = edge.target(&proof, &request)?;
                edge.current(&target.account, target.visitor.id)?;
                Ok::<_, anyhow::Error>((target, request))
            }),
        )
        .await???;
        let _work = target.account.limit.clone().try_acquire_owned()?;
        connection.pin(&target).await?;
        let message = Delivery::Browser {
            visitor: target.visitor.clone(),
            request,
        };
        let mut revoked = target.revoked.clone();
        let result = tokio::select! {
            biased;
            _=revoked.changed()=>bail!(UNAVAILABLE),
            result=target.account.rpc.call(message,Duration::from_secs(120))=>result?,
        };
        let permit = self.workers.clone().try_acquire_owned()?;
        timeout(
            SHORT,
            spawn_blocking(move || {
                let _permit = permit;
                self.receive(&target, &result)?;
                Ok::<_, anyhow::Error>(result)
            }),
        )
        .await??
    }

    pub async fn serve(self: Arc<Self>, io: Stream, h2: bool, authority: Authority) {
        if self.slot.current().is_none() {
            return;
        }
        let connection = Arc::new(Connection::default());
        let client = connection.clone();
        let certificate = self.slot.clone();
        let http = serve_https(io, h2, self.fqdn.clone(), move |request| {
            let broker = self.clone();
            let conn = client.clone();
            let authority = authority.clone();
            async move {
                if broker.slot.current().is_none() {
                    return Reply::Denied;
                }
                broker
                    .browser(conn, authority, request)
                    .await
                    .unwrap_or(Reply::Denied)
            }
        });
        let expiry = async {
            while certificate.current().is_some() {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        tokio::select! {
            biased;
            _=connection.cancelled()=>{},
            _=expiry=>{},
            _=http=>{},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::control::pairing_claim;

    #[test]
    fn pairing_requires_the_live_one_use_claim_to_select_a_visitor() -> Result<()> {
        let code = pairing_claim(Uuid::new_v4());
        let mut invitation = Invitation {
            session: Session {
                epoch: Uuid::new_v4(),
                id: Uuid::new_v4(),
            },
            id: Uuid::new_v4(),
            ends: 0,
            selected: None,
            claim: Some(code),
            compared: false,
        };
        let intended = Uuid::new_v4();
        let other = Uuid::new_v4();
        assert!(invitation.select(&code, intended).is_err());
        invitation.ends = ipc::stamp()?.saturating_add(10_000);
        assert!(
            invitation
                .select(&pairing_claim(Uuid::new_v4()), other)
                .is_err()
        );
        assert_eq!(invitation.selected, None);
        invitation.select(&code, intended)?;
        assert!(invitation.claim.is_none());
        assert!(invitation.select(&code, other).is_err());
        assert_eq!(invitation.selected, Some(intended));
        Ok(())
    }
}
