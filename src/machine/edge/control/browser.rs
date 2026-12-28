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

const MAX_CODE_ATTEMPTS: u8 = 5;

#[derive(Debug)]
struct AlreadyPaired;

impl std::fmt::Display for AlreadyPaired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("device already has an approval for this account")
    }
}

impl std::error::Error for AlreadyPaired {}

impl Invitation {
    fn check_claim(&mut self, claim: &PairingClaim) -> Result<()> {
        ensure!(
            self.selected.is_none() && ipc::stamp()? < self.ends,
            UNAVAILABLE
        );
        let claims = self.claims.as_ref().context(UNAVAILABLE)?;
        let valid = match claim {
            PairingClaim::Link(link) => claims.link == *link,
            PairingClaim::Code(code) => {
                ensure!(self.code_attempts < MAX_CODE_ATTEMPTS, UNAVAILABLE);
                self.code_attempts += 1;
                claims.code == *code
            }
        };
        ensure!(valid, UNAVAILABLE);
        Ok(())
    }

    // Called under the same lock as check_claim, only for an eligible peer.
    fn select(&mut self, visitor: Uuid) {
        self.claims = None;
        self.selected = Some(visitor);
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
        if let Request::Register { claim } = request {
            let invite = live.invitation.as_mut().context(UNAVAILABLE)?;
            invite.check_claim(claim)?;
            let session = invite.session;
            if let Some(owner) = owner {
                ensure!(
                    live.accounts
                        .get(&owner)
                        .and_then(Weak::upgrade)
                        .is_some_and(|account| account.session == session && account.rpc.live()),
                    UNAVAILABLE
                );
                return Err(AlreadyPaired.into());
            }
        }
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
                    (None, Request::Register { .. }) => {
                        let ticket = Ticket::new(account.session, verified);
                        let id = ticket.visitor.id;
                        live.invitation.as_mut().context(UNAVAILABLE)?.select(id);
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
                match broker.browser(conn, authority, request).await {
                    Ok(reply) => reply,
                    Err(error) if error.is::<AlreadyPaired>() => Reply::AlreadyPaired,
                    Err(_) => Reply::Denied,
                }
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
    use crate::machine::control::{new_pairing_code, pairing_code_claim, pairing_link_claim};

    fn invitation(ends: u64) -> (Invitation, [u8; 32], [u8; 32]) {
        let link = pairing_link_claim(Uuid::new_v4());
        let code = pairing_code_claim(&new_pairing_code()).unwrap();
        (
            Invitation {
                session: Session {
                    epoch: Uuid::new_v4(),
                    id: Uuid::new_v4(),
                },
                id: Uuid::new_v4(),
                ends,
                selected: None,
                claims: Some(PairingClaims { link, code }),
                code_attempts: 0,
                compared: false,
            },
            link,
            code,
        )
    }

    #[test]
    fn pairing_requires_the_live_one_use_claim_to_select_a_visitor() -> Result<()> {
        let (mut invite, link, code) = invitation(0);
        assert!(invite.check_claim(&PairingClaim::Link(link)).is_err());
        invite.ends = ipc::stamp()?.saturating_add(10_000);
        assert!(invite.check_claim(&PairingClaim::Link([0; 32])).is_err());
        assert_eq!(invite.selected, None);
        invite.check_claim(&PairingClaim::Link(link))?;
        let intended = Uuid::new_v4();
        invite.select(intended);
        assert!(invite.check_claim(&PairingClaim::Link(link)).is_err());
        assert!(invite.check_claim(&PairingClaim::Code(code)).is_err());
        assert_eq!(invite.selected, Some(intended));
        Ok(())
    }

    #[test]
    fn short_code_attempts_are_bounded_without_locking_the_link() -> Result<()> {
        let (mut invite, link, code) = invitation(ipc::stamp()?.saturating_add(10_000));
        invite.check_claim(&PairingClaim::Code(code))?;
        for _ in 1..MAX_CODE_ATTEMPTS {
            assert!(invite.check_claim(&PairingClaim::Code([0; 32])).is_err());
        }
        assert!(invite.check_claim(&PairingClaim::Code(code)).is_err());
        assert_eq!(invite.selected, None);
        invite.check_claim(&PairingClaim::Link(link))?;
        Ok(())
    }
}
