//! Only this enrolled account stores public keys and browser sessions. An
//! independent authenticated socket carries remote work. Closing it drops
//! the verifier channel before waiting for any in-progress disk operation.
mod devices;
mod owner;
mod terminal;
pub(in crate::machine) use terminal::pair;

use super::{Agent, browser, ipc, policy};
use crate::machine::{
    control::{Answer, Check, Delivery, Edge, Reply, Request, Visitor, Welcome},
    edge::protocol::{Hello, Purpose},
};
use anyhow::{Context, Result, bail, ensure};
use parcela_browser::{Account, Binding, Channel, Denied, Peer, Scope, Session, Store, Suspension};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    net::UnixStream,
    task::spawn_blocking,
    time::{sleep, timeout},
};
use uuid::Uuid;

const CHECK: Duration = Duration::from_secs(2);

struct SessionKey {
    session: Session,
    peer: Peer,
}

struct Credentials {
    account: Account,
    comparison: Option<Visitor>,
    reviews: devices::Reviews,
    sessions: HashMap<String, SessionKey>,
}

pub(in crate::machine::account) struct Access {
    owner: Weak<Agent>,
    edge: Edge,
    epoch: Uuid,
    scope: Scope,
    credentials: Mutex<Credentials>,
}

/// Do not keep a disconnected channel alive while an action waits for a
/// publication lock or a blocking worker. The handle belongs to this POST.
pub(super) struct ActionSession {
    access: Weak<Access>,
    visitor: Visitor,
    binding: Box<Binding>,
}

impl ActionSession {
    pub(super) async fn recheck(&self) -> Result<()> {
        let access = self.access.upgrade().ok_or(Denied)?;
        // Verify checks the visitor on the live connection and the exact
        // active machine binding, including a suspension pending delivery.
        let answer = access
            .edge
            .call(
                Check::Verify {
                    visitor: self.visitor.id,
                    binding: (*self.binding).clone(),
                },
                CHECK,
            )
            .await?;
        ensure!(
            matches!(answer, Answer::Confirmed(live) if live == *self.binding),
            "peer_changed"
        );
        Ok(())
    }

    fn check_locked(&self, current: &Access, state: &mut Credentials, id: &str) -> Result<()> {
        let key = state.sessions.get(id).ok_or(Denied)?;
        ensure!(
            std::ptr::eq(self.access.as_ptr(), current)
                && self.visitor.peer(current.epoch, current.scope.tailnet())? == key.peer
                && state.account.agent().permits(&key.session, &key.peer)
                && current.edge.live(),
            "expired_session"
        );
        Ok(())
    }

    pub(super) fn permitted(
        &self,
        id: &str,
        check_browser: impl FnOnce() -> Result<u64>,
    ) -> Result<u64> {
        let access = self.access.upgrade().ok_or(Denied)?;
        // Keep credentials before browser state in the lock order. A busy
        // verifier cannot establish authority at the SQLite commit point.
        let mut state = access.credentials.try_lock().map_err(|_| Denied)?;
        self.check_locked(&access, &mut state, id)?;
        check_browser()
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade()
            && let Ok(credentials) = self.credentials.get_mut()
        {
            for id in credentials.sessions.keys() {
                owner.browser.logout(id);
            }
        }
    }
}

impl Access {
    fn open(owner: &Arc<Agent>, edge: Edge, welcome: Welcome) -> Result<Self> {
        let Welcome {
            session,
            scope,
            bindings,
        } = welcome;
        ensure!(
            !session.id.is_nil()
                && scope.enrollment() == owner.account.id
                && scope.installation() == owner.installation,
            "wrong_dashboard_assignment"
        );
        let path = owner.account.state();
        // Never turn a failed open into a new enrollment. A missing account
        // directory cannot be recreated if the edge still holds bindings.
        let store = match path.join("browsers").symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && bindings.is_empty() => {
                Store::initialize(&path, scope.clone())?
            }
            _ => Store::open(&path, scope.clone())?,
        };
        let account = store.connect(&bindings)?;
        Ok(Self {
            owner: Arc::downgrade(owner),
            scope,
            edge,
            epoch: session.id,
            credentials: Mutex::new(Credentials {
                account,
                comparison: None,
                reviews: devices::Reviews::default(),
                sessions: HashMap::new(),
            }),
        })
    }

    fn credentials(&self) -> Result<std::sync::MutexGuard<'_, Credentials>> {
        self.credentials.lock().map_err(|_| Denied.into())
    }

    // These calls run on account blocking workers only. Never retain the
    // verifier's channel token in a task that could outlive the connection.
    fn ask(&self, request: Check) -> Result<Answer, Denied> {
        tokio::runtime::Handle::current()
            .block_on(self.edge.call(request, CHECK))
            .map_err(|_| Denied)
    }

    fn done(&self, request: Check) -> Result<(), Denied> {
        match self.ask(request)? {
            Answer::Done => Ok(()),
            _ => Err(Denied),
        }
    }

    fn current(&self, visitor: &Visitor) -> Option<Peer> {
        match self.ask(Check::Current(visitor.id)).ok()? {
            Answer::Current(live) if &live == visitor => {
                live.peer(self.epoch, self.scope.tailnet()).ok()
            }
            _ => None,
        }
    }

    fn owner(&self) -> Result<Arc<Agent>> {
        ensure!(self.edge.live(), "private_dashboard_disconnected");
        self.owner.upgrade().context("agent_stopped")
    }

    fn boot(&self) -> Result<Channel> {
        let mut state = self.credentials()?;
        let Answer::Closed(closed) = self.ask(Check::Reconcile(state.account.inventory()))? else {
            bail!("private_inventory_rejected")
        };
        for binding in closed {
            state.account.suspend(&binding, Suspension::Edge)?;
        }
        // The verifier has no live channel until both sides have reconciled
        // offline decisions and every newly closed record has reached disk.
        ensure!(self.edge.live(), "private_dashboard_disconnected");
        Ok(state.account.agent().attach(self.epoch)?)
    }

    fn prune(&self, state: &mut Credentials) -> Result<()> {
        let owner = self.owner.upgrade().context("agent_stopped")?;
        state.sessions.retain(|id, entry| {
            if self.edge.live()
                && state.account.agent().permits(&entry.session, &entry.peer)
                && ipc::stamp()
                    .ok()
                    .and_then(|now| owner.browser.csrf(now, id))
                    .is_some()
            {
                true
            } else {
                owner.browser.logout(id);
                false
            }
        });
        Ok(())
    }

    fn revoke_locked(
        &self,
        state: &mut Credentials,
        binding: &Binding,
        cause: Suspension,
    ) -> Result<bool> {
        state.account.suspend(binding, cause)?;
        self.prune(state)?;
        // A crash on either side of the acknowledgement leaves a local
        // suspended record. It can still be enumerated and removed on the
        // next attachment, without locking out other approved devices.
        Ok(state.account.delete(binding, |status| {
            // The edge may still hold either exact binding after an
            // interrupted replacement.
            self.done(Check::Detach {
                binding: status.binding.clone(),
                previous: status.replacing.clone(),
            })
            .is_ok()
        })?)
    }

    fn ceremony(&self, visitor: Visitor, request: Request) -> Result<Reply> {
        let mut state = self.credentials()?;
        self.prune(&mut state)?;
        let peer = self.current(&visitor).ok_or(Denied)?;
        let account = &mut state.account;
        match request {
            Request::Register { .. } => {
                let challenge = account.agent().begin_registration(&peer)?;
                Ok(Reply::Challenge {
                    options: serde_json::to_value(challenge.options)?,
                    cookie: challenge.set_cookie,
                })
            }
            Request::Replace { previous } => {
                let challenge = account.begin_replacement(&peer, previous)?;
                Ok(Reply::Challenge {
                    options: serde_json::to_value(challenge.options)?,
                    cookie: challenge.set_cookie,
                })
            }
            Request::Prove { cookie, body } => {
                let code = account.agent().finish_registration(
                    &peer,
                    cookie.as_bytes(),
                    body.as_bytes(),
                )?;
                ensure!(self.current(&visitor).is_some(), "peer_lost");
                state.comparison = Some(visitor);
                Ok(Reply::Compare(code))
            }
            Request::Login => {
                let challenge = account.agent().begin_login(&peer)?;
                Ok(Reply::Challenge {
                    options: serde_json::to_value(challenge.options)?,
                    cookie: challenge.set_cookie,
                })
            }
            Request::Assert { cookie, body } => {
                let session = account.finish_login(
                    &peer,
                    cookie.as_bytes(),
                    body.as_bytes(),
                    || self.current(&visitor),
                    |binding, guard| {
                        guard.check()?;
                        match self.ask(Check::Verify {
                            visitor: visitor.id,
                            binding: binding.clone(),
                        })? {
                            Answer::Confirmed(current) => Ok(current),
                            _ => Err(Denied),
                        }
                    },
                )?;
                let (secret, id) = self.owner()?.browser.private_session(ipc::stamp()?)?;
                state.sessions.insert(id, SessionKey { session, peer });
                Ok(Reply::Session(secret))
            }
            Request::Manage { .. } => Err(Denied.into()),
        }
    }

    fn authorize(&self, visitor: &Visitor, id: &str) -> Result<(String, Binding)> {
        // Do not hold the credential lock through a transport lookup.
        // Logout and already confirmed actions must be able to progress.
        let current = self.current(visitor).ok_or(Denied)?;
        let mut state = self.credentials()?;
        self.prune(&mut state)?;
        let session = state.sessions.get(id).ok_or(Denied)?;
        ensure!(current == session.peer, "peer_changed");
        let binding = state
            .account
            .inventory()
            .into_iter()
            .find(|entry| {
                entry.active
                    && entry.binding.node() == visitor.node
                    && entry.binding.user() == visitor.user
            })
            .ok_or(Denied)?
            .binding;
        let csrf = self
            .owner()?
            .browser
            .csrf(ipc::stamp()?, id)
            .context("expired_session")?;
        Ok((csrf, binding))
    }

    async fn manage(
        self: Arc<Self>,
        visitor: Visitor,
        session: String,
        path: String,
        post: Option<crate::machine::control::Post>,
    ) -> Result<Reply> {
        // Local cookies and local one-use launch tickets are never valid here.
        let id = browser::private_key(&session).ok_or(Denied)?;
        let access = self.clone();
        let key = id.clone();
        let client = visitor.clone();
        let (csrf, binding) = spawn_blocking(move || access.authorize(&client, &key)).await??;
        let owner = self.owner()?;
        let result = if let Some(post) = post {
            ensure!(post.csrf == csrf, "wrong_csrf");
            if path == "/api/logout" {
                ensure!(
                    serde_json::from_str::<Value>(&post.body)? == json!({}),
                    "invalid_logout"
                );
                owner.browser.logout(&id);
                spawn_blocking(move || {
                    self.credentials().map(|mut lock| lock.sessions.remove(&id))
                })
                .await??;
                return Ok(Reply::SignedOut);
            }
            let action = ActionSession {
                access: Arc::downgrade(&self),
                visitor: visitor.clone(),
                binding: Box::new(binding),
            };
            owner
                .act(
                    &path,
                    post.body.as_bytes(),
                    browser::Session::Private(id.clone(), action),
                )
                .await
        } else {
            owner.read(path.clone(), csrf).await
        };
        let checked = spawn_blocking(move || self.authorize(&visitor, &id)).await?;
        checked?;
        match result {
            Ok(mut data) => {
                if path == "/api/state" {
                    data["capabilities"]["remote"] = json!(true);
                }
                Ok(Reply::Data(data))
            }
            Err(_) => Ok(Reply::Failure),
        }
    }

    async fn deliver(self: Arc<Self>, delivery: Delivery) -> Result<Reply> {
        match delivery {
            Delivery::Browser {
                visitor,
                request:
                    Request::Manage {
                        session,
                        path,
                        post,
                    },
            } => self.manage(visitor, session, path, post).await,
            Delivery::Browser { visitor, request } => {
                spawn_blocking(move || self.ceremony(visitor, request)).await?
            }
            Delivery::Disconnect(visitor) => {
                spawn_blocking(move || {
                    let mut state = self.credentials()?;
                    let peer = visitor.peer(self.epoch, self.scope.tailnet())?;
                    state.account.agent().disconnect(&peer);
                    self.prune(&mut state)?;
                    Ok(Reply::Done)
                })
                .await?
            }
            Delivery::Retire(binding) => {
                spawn_blocking(move || {
                    let mut state = self.credentials()?;
                    ensure!(
                        self.revoke_locked(&mut state, &binding, Suspension::IdentityLost)?,
                        "retirement_pending"
                    );
                    Ok(Reply::Done)
                })
                .await?
            }
        }
    }
}

impl Agent {
    async fn private_stream(self: &Arc<Self>, auth: super::super::link::Peer) -> Result<()> {
        let mut stream = ipc::connect(Path::new(policy::EDGE_SOCKET), self.edge_uid).await?;
        ensure!(ipc::peer(&stream)? == auth.identity, "wrong_edge");
        ipc::send(
            &mut stream,
            &Hello {
                protocol: ipc::VERSION,
                installation: self.installation,
                account: self.account.id,
                proof: self.account.proof()?,
                purpose: Purpose::Control {
                    session: auth.session,
                    data_proof: auth.proof,
                },
            },
        )
        .await?;
        let welcome: Welcome = timeout(CHECK, ipc::read(&mut stream)).await??;
        let machine = policy::Machine::load()?;
        let enrolled = machine
            .tailnet
            .as_ref()
            .context("private_dashboard_disabled")?;
        ensure!(
            welcome.session.epoch == auth.session.epoch
                && welcome.session.id != auth.session.id
                && enrolled.dashboard.contains(&self.account.id)
                && enrolled.device.tailnet == welcome.scope.tailnet()
                && enrolled.device.fqdn == welcome.scope.fqdn(),
            "wrong_epoch"
        );
        self.serve_private(stream, welcome).await
    }

    async fn serve_private(self: &Arc<Self>, stream: UnixStream, welcome: Welcome) -> Result<()> {
        let (edge, server) = Edge::pair();
        let agent = self.clone();
        let access = spawn_blocking(move || Access::open(&agent, edge, welcome)).await??;
        let access = Arc::new(access);
        let handler = access.clone();
        let serving = server.run(stream, move |message| {
            let handler = handler.clone();
            async move { handler.deliver(message).await.unwrap_or(Reply::Denied) }
        });
        tokio::pin!(serving);
        let bootstrap = access.clone();
        let channel = tokio::select! {
            result=&mut serving=>return result,
            result=spawn_blocking(move||bootstrap.boot())=>result??,
        };
        *self.remote.write().expect("remote dashboard") = Arc::downgrade(&access);
        let result = serving.await;
        drop(channel);
        result
    }

    pub(in crate::machine::account) async fn private_loop(self: Arc<Self>) -> Result<()> {
        let mut current = self.link.watch();
        loop {
            let auth = *current.borrow_and_update();
            if let Some(auth) = auth
                && self.account.headless
                && self
                    .enrolled()?
                    .0
                    .tailnet
                    .as_ref()
                    .is_some_and(|t| t.dashboard.contains(&self.account.id))
            {
                tokio::select! {
                    biased;
                    result=current.changed()=> {result?;continue},
                    _=self.private_stream(auth)=>{},
                }
            }
            tokio::select! {
                result=current.changed()=>result?,
                _=sleep(Duration::from_secs(5)), if auth.is_some()=>{},
            }
        }
    }
}

#[cfg(test)]
mod tests;
