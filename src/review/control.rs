//! Dedicated private control service. Only the edge can attach a reviewer.
//! The GitHub clients, authority, operator policy and broker stay on the
//! trusted side of the guest boundary. No project or CLI config enables this.
mod broker;
#[cfg(feature = "native-review")]
pub mod device;
mod page;
mod request;
mod session;
mod tasks;
mod transport;
pub(crate) use transport::GuestBackend;
pub use transport::{Assignment, Endpoint, Gateway, Relay};
use transport::{Peer, Portal, Registry};
type Ticket = zeroize::Zeroizing<String>;
#[cfg(test)]
mod tests;

use super::{
    authority::{Authority, Browser, GitHubApp, Policy, Revocation},
    budget::Budget,
    installation::{Installation, TokenIssue},
    provision::{ExecutionIssue, Loaded},
    sandbox::Runtime,
    source::Manifest,
};
use anyhow::{Result, ensure};
use hyper::{Request, body::Bytes};
use page::{Preview, Reply};
use request::Action;
use session::{Inbox, Session};
use std::{
    collections::HashMap,
    fs::File,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Semaphore;
use uuid::Uuid;

/// Optional. A missing execution capability must leave the inbox usable.
/// The broker checks the contents of both descriptors against the manifest
/// again on every launch, before reading any source.
pub struct Execution {
    pub budget: Budget,
    pub runtime: Runtime,
    pub manifest: Manifest,
    pub kernel: File,
    pub initrd: File,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Offered,
    Checking,
    Preparing,
    Booting,
    Running,
    Closing,
    Stopped,
    Busy,
    SlotBusy,
    Failed,
    Token(TokenIssue),
}

/// A redacted service diagnostic. A run identifies a contents read. An
/// inbox refresh has no launch record. No token material leaves this UID.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TokenWarning {
    pub issue: TokenIssue,
    pub run: Option<Uuid>,
}

struct State {
    account: Uuid,
    slug: String,
    links: Registry,
    authority: Authority<GitHubApp>,
    app: Installation,
    warning: Mutex<Option<TokenWarning>>,
    enrollment: Box<dyn Fn() -> Result<()> + Send + Sync>,
    maintenance: Option<Budget>,
    execution: Option<Execution>,
    execution_issue: Option<ExecutionIssue>,
    sessions: Mutex<HashMap<[u8; 32], Arc<Session>>>,
    work: Arc<Semaphore>,
    closed: Revocation,
    tasks: tasks::Tasks,
}

impl State {
    fn check_enrollment(&self) -> Result<()> {
        (self.enrollment)()
    }

    /// Keep the registry's exclusive lock alive throughout blocking I/O.
    /// Only startup supplies an explicitly approved recovery UUID.
    async fn maintain(self: &Arc<Self>, recover: Option<Uuid>) -> Result<()> {
        let state = self.clone();
        tokio::task::spawn_blocking(move || {
            state.check_enrollment()?;
            let Some(budget) = &state.maintenance else {
                return Ok(());
            };
            budget.prune()?;
            if let Some(run) = recover
                && budget.pending()?.is_some()
                && budget.reconcile_after_reboot(run).is_err()
            {
                eprintln!(
                    "Review cleanup unconfirmed. Verify the pending run and boot before retrying."
                );
            }
            Ok(())
        })
        .await?
    }

    fn warning(&self, error: &anyhow::Error, run: Option<Uuid>) -> Option<TokenIssue> {
        let issue = *error.downcast_ref::<TokenIssue>()?;
        *self.warning.lock().expect("token warning") = Some(TokenWarning { issue, run });
        // The service journal gets one fixed message for each event. Never
        // render the provider's error chain, private source or HTTP data.
        let operation = run.map_or_else(|| "inbox".to_string(), |id| format!("run {id}"));
        eprintln!("Parcela review {operation} · {issue}. Check the GitHub App installation.");
        Some(issue)
    }

    fn admits(&self, peer: &Peer) -> bool {
        self.tasks.healthy() && !self.closed.ended() && self.links.admits(peer)
    }
    fn expire(&self) {
        self.sessions
            .lock()
            .expect("review logins")
            .retain(|_, session| {
                if session.active() {
                    return true;
                }
                session.revoked.revoke();
                false
            });
        if self.authority.prune().is_err() {
            self.close();
        }
    }
    async fn monitor(self: Arc<Self>) -> Result<()> {
        let mut next = super::boot_time()? + Duration::from_secs(3600);
        loop {
            tokio::select! {
                biased;
                _=self.closed.revoked()=>return Ok(()),
                _=tokio::time::sleep(Duration::from_secs(1))=>self.expire(),
            }
            if !self.tasks.healthy() {
                self.close();
                return Ok(());
            }
            let now = super::boot_time()?;
            if now >= next && self.maintenance.is_some() {
                if self.maintain(None).await.is_err() {
                    self.close();
                    anyhow::bail!("review retention maintenance failed");
                }
                next = now + Duration::from_secs(3600);
            }
        }
    }

    fn close(&self) {
        self.tasks.close();
        self.closed.revoke();
        for (_, session) in self.sessions.lock().expect("review logins").drain() {
            session.revoked.revoke();
        }
    }
    fn lookup(&self, browser: Browser<'_>) -> Option<Arc<Session>> {
        let key = browser.session_key()?;
        self.sessions
            .lock()
            .expect("review logins")
            .get(&key)
            .filter(|s| s.peer.id() == browser.peer && s.active())
            .cloned()
    }
    fn preview(&self, session: &Session) -> Preview {
        if self.execution.is_none() {
            return Preview::Listing(self.execution_issue);
        }
        session.active_run().map_or(Preview::Idle, Preview::Active)
    }
    fn home(&self, pull: Option<u64>, session: Option<&Session>) -> Reply {
        let Some(session) = session else {
            return page::sign_in(pull);
        };
        page::home(&self.slug, pull, session.inbox(), self.preview(session))
    }

    // Only these requests may need a provider call. A blocked worker must
    // not prevent an already signed-in browser from withdrawing a preview.
    fn provider(
        &self,
        action: Action,
        peer: Peer,
        req: Request<Bytes>,
        session: Option<Arc<Session>>,
    ) -> Reply {
        if !self.admits(&peer) {
            return page::denied();
        }
        let browser = Browser {
            peer: peer.id(),
            headers: req.headers(),
        };
        let authority = &self.authority;
        match action {
            Action::Login(pull) => {
                if session.is_some() {
                    return self.home(pull, session.as_deref());
                }
                let redirect = authority.begin_for(peer.id(), pull);
                // Detach may have removed challenges between our initial
                // admission check and the insertion. Retire this link only.
                if !self.admits(&peer) {
                    authority.expire_peer(peer.id());
                    return page::denied();
                }
                redirect.map_or_else(|_| page::denied(), page::login)
            }
            Action::Callback => {
                let url = format!(
                    "https://{}/github/callback?{}",
                    self.links.host(),
                    req.uri().query().unwrap_or_default()
                );
                let Ok(login) = authority.callback(browser, &url) else {
                    return page::denied();
                };
                let mut sessions = self.sessions.lock().expect("review logins");
                if !self.admits(&peer) {
                    login.revocation.revoke();
                    return page::denied();
                }
                sessions.insert(login.digest, Arc::new(Session::new(&login, peer)));
                page::callback(&login, &self.slug)
            }
            Action::Inbox => {
                let Some(session) = session else {
                    return page::denied();
                };
                let list = authority
                    .authorize_inbox(browser)
                    .and_then(|_| self.app.bind(authority)?.inbox(self.account));
                match list {
                    Ok(items) if session.active() && self.admits(&peer) => {
                        session.record_refresh(Inbox::Refreshed);
                        page::inbox(&self.slug, items, self.preview(&session))
                    }
                    Err(error) => {
                        session.record_refresh(Inbox::Failed);
                        self.warning(&error, None)
                            .map_or_else(page::denied, page::token)
                    }
                    _ => page::denied(),
                }
            }
            Action::Inspect(pull) => {
                let (Some(vm), Some(session)) = (&self.execution, session) else {
                    return page::denied();
                };
                let Ok(_inspection) = session.inspection.try_lock() else {
                    return page::busy(true);
                };
                if let Some(run) = session.active_run() {
                    return page::home(
                        &self.slug,
                        Some(pull),
                        session.inbox(),
                        Preview::Active(run),
                    );
                }
                let Ok(offer) = authority.inspect(browser, pull, vm.manifest.inputs()) else {
                    return if session.active() {
                        page::unapproved(&self.slug, pull, session.inbox())
                    } else {
                        page::denied()
                    };
                };
                let slot = vm.budget.pending();
                let available = matches!(slot, Ok(None));
                if !self.admits(&peer)
                    || session.replace_offer(available.then_some(&offer)).is_err()
                {
                    return page::denied();
                }
                match slot {
                    Ok(None) => page::offer(&offer, vm, session.inbox()),
                    Ok(Some(_)) => {
                        page::slot_busy(pull, Some((&offer.details.head, session.inbox())))
                    }
                    Err(_) => page::home(
                        &self.slug,
                        Some(pull),
                        session.inbox(),
                        Preview::Listing(Some(ExecutionIssue::Budget)),
                    ),
                }
            }
            _ => page::denied(),
        }
    }
}

struct Owner {
    state: Arc<State>,
}
impl Drop for Owner {
    fn drop(&mut self) {
        self.state.close();
    }
}

#[derive(Clone)]
pub struct Control(Arc<Owner>);
impl Control {
    /// An isolated controller has no installed maintenance authority.
    pub async fn open(
        policy: Policy,
        github: GitHubApp,
        app: Installation,
        endpoint: Endpoint,
        execution: Option<Execution>,
    ) -> Result<Self> {
        Self::open_installed(
            Loaded {
                policy,
                github,
                app,
                maintenance: None,
                execution,
                execution_issue: None,
            },
            endpoint,
            || Ok(()),
        )
        .await
    }

    /// Open once, before routing connections. Recheck the installed policy
    /// after acquiring the service lock and before any budget maintenance.
    pub async fn open_installed(
        inputs: Loaded,
        endpoint: Endpoint,
        enrollment: impl Fn() -> Result<()> + Send + Sync + 'static,
    ) -> Result<Self> {
        let Loaded {
            policy,
            github,
            app,
            execution,
            maintenance,
            execution_issue,
        } = inputs;
        ensure!(
            execution.is_none() || execution_issue.is_none(),
            "conflicting review runtime status"
        );
        ensure!(
            execution
                .as_ref()
                .is_none_or(|vm| vm.manifest.covers(&policy)),
            "wrong review image scope"
        );
        let account = policy.account;
        let slug = policy.slug.clone();
        let authority = Authority::new(policy, github)?;
        app.bind(&authority)?;
        let (links, listener) =
            Registry::listen(endpoint, account, &authority.policy().control).await?;
        let recover = maintenance.as_ref().and_then(|m| m.recover_after_reboot);
        let state = Arc::new(State {
            account,
            slug,
            links,
            app,
            warning: Mutex::new(None),
            enrollment: Box::new(enrollment),
            maintenance: maintenance.map(|m| m.budget),
            execution,
            execution_issue,
            authority,
            sessions: Mutex::new(HashMap::new()),
            work: Arc::new(Semaphore::new(4)),
            closed: Revocation::new(),
            tasks: tasks::Tasks::new(),
        });
        state.maintain(recover).await?;
        state.tasks.start(state.clone().accept(listener))?;
        state.tasks.start(state.clone().monitor())?;
        Ok(Self(Arc::new(Owner { state })))
    }

    #[cfg(feature = "native-review")]
    pub(crate) fn healthy(&self) -> bool {
        self.0.state.tasks.healthy() && !self.0.state.closed.ended()
    }

    /// A successful later read cannot prove a lost provider acknowledgement.
    pub fn token_warning(&self) -> Option<TokenWarning> {
        *self.0.state.warning.lock().expect("token warning")
    }

    pub async fn shutdown(&self) -> Result<()> {
        self.0.state.close();
        self.0.state.tasks.drained().await
    }
}

impl State {
    /// The device adapter has checked SNI, exact authority and the approved
    /// private peer. No dashboard session or app grant is meaningful here.
    async fn handle(
        self: &Arc<Self>,
        peer: Peer,
        req: Request<Bytes>,
        continuation: tokio::sync::oneshot::Receiver<tokio::net::UnixStream>,
    ) -> hyper::Response<Bytes> {
        let state = self;
        if !state.admits(&peer) {
            return page::denied();
        }
        let Some(action) = request::parse(&req, state.links.host(), &state.slug) else {
            return page::denied();
        };
        let session = state.lookup(Browser {
            peer: peer.id(),
            headers: req.headers(),
        });
        let reply = match action {
            Action::Page(pull) => state.home(pull, session.as_deref()),
            Action::Logout => {
                let Some(session) = session else {
                    return page::denied();
                };
                session.revoked.revoke();
                page::logout()
            }
            Action::Stop(id) | Action::Progress(id) => {
                let Some(run) = session.and_then(|s| s.lookup(id)) else {
                    return page::denied();
                };
                if matches!(action, Action::Stop(_)) {
                    run.cancel();
                }
                run.progress()
            }
            Action::Confirm(id) => {
                let Some(session) = session else {
                    return page::denied();
                };
                let Some(run) = session.confirm(id) else {
                    return page::denied();
                };
                if !state.admits(&peer) || !session.active() {
                    run.finish(Phase::Failed);
                    return page::denied();
                }
                let Ok(permit) = state.work.clone().try_acquire_owned() else {
                    run.finish(Phase::Busy);
                    return page::busy(true);
                };
                let pull = run.pull;
                if state
                    .tasks
                    .start(broker::launch(
                        state.clone(),
                        session,
                        run,
                        req.into_parts().0.headers,
                        permit,
                        continuation,
                    ))
                    .is_err()
                {
                    return page::denied();
                }
                page::progress(id, pull, Phase::Checking)
            }
            _ => {
                let Ok(permit) = state.work.clone().try_acquire_owned() else {
                    return page::busy(session.is_some());
                };
                let worker = state.clone();
                let transport = peer.clone();
                let Ok(response) = state.tasks.blocking(move || {
                    let _permit = permit;
                    worker.provider(action, transport, req, session)
                }) else {
                    return page::denied();
                };
                response.await.unwrap_or_else(|_| page::denied())
            }
        };
        if state.admits(&peer) {
            reply
        } else {
            page::denied()
        }
    }
}
