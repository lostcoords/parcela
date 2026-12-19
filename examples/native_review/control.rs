//! Fixed, offline GitHub responses for a disposable browser. All commands
//! arrive over the trusted parent pipe. No URLs are fetched or passed to a guest.
use super::capacity;
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hyper::{
    HeaderMap,
    header::{COOKIE, ORIGIN},
};
use parcela::review::{
    authority::{
        Access, Authority, Browser, Exchange, GitHub, Launch, Policy, Pull, Review, Revocation,
    },
    budget::Approved,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap},
    rc::Rc,
};
use uuid::Uuid;

const CLIENT: &str = "Iv1ReviewFixture";
const REPO: &str = "acme/shop";
const PULL: u64 = 42;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    cookie: String,
    origin: String,
}

impl Proof {
    fn headers(&self) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        headers.insert(COOKIE, self.cookie.parse()?);
        headers.insert(ORIGIN, self.origin.parse()?);
        Ok(headers)
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Begin,
    Authorize {
        code: String,
        challenge: String,
    },
    Callback {
        url: String,
        cookie: String,
    },
    Inspect {
        proof: Proof,
    },
    Confirm {
        proof: Proof,
        operation: Uuid,
        accept: bool,
    },
    Stop {
        proof: Proof,
    },
    Refresh,
    LoseAccess,
    ChangeHead,
    Dismiss,
    PeerLost,
    StaleAtBoot,
}

impl Command {
    pub fn parse(line: &str) -> Result<Self> {
        ensure!(line.len() < 4096, "oversized control command");
        serde_json::from_str(line).map_err(|_| anyhow::anyhow!("invalid control command"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Approved,
    LostAccess,
    NewHead,
    Dismissed,
}

#[derive(Clone)]
struct Provider {
    callback: String,
    exchange: Rc<RefCell<Option<(String, String)>>>,
    state: Rc<Cell<State>>,
}

impl GitHub for Provider {
    type User = ();

    fn exchange(&self, request: Exchange<'_>) -> Result<Self::User> {
        let (code, challenge) = self.exchange.take().context("unissued callback")?;
        ensure!(
            request.client_id == CLIENT
                && request.redirect_uri == self.callback
                && request.repository_id == 1
                && request.code == code
                && challenge == URL_SAFE_NO_PAD.encode(Sha256::digest(request.code_verifier)),
            "wrong offline exchange"
        );
        Ok(())
    }

    fn access(&self, _: &(), slug: &str) -> Result<Access> {
        ensure!(slug == REPO, "wrong fixture repository");
        Ok(Access {
            actor: 2,
            permission_user: 2,
            role_name: if self.state.get() == State::LostAccess {
                "write"
            } else {
                "maintain"
            }
            .into(),
            repository: 1,
            slug: REPO.into(),
            private: true,
            default_branch: "main".into(),
        })
    }

    fn pull(&self, _: &(), slug: &str, number: u64) -> Result<Pull> {
        ensure!(slug == REPO && number == PULL, "wrong fixture pull");
        let changed = self.state.get() == State::NewHead;
        let head = if changed { "d" } else { "a" }.repeat(40);
        Ok(Pull {
            id: 100,
            number,
            author: 3,
            open: true,
            draft: false,
            head_repository: 1,
            base_repository: 1,
            base_branch: "main".into(),
            head: head.clone(),
            base: "b".repeat(40),
            complete: true,
            reviews: vec![Review {
                id: if changed { 73 } else { 72 },
                actor: 2,
                commit: head,
                state: if self.state.get() == State::Dismissed {
                    "DISMISSED"
                } else {
                    "APPROVED"
                }
                .into(),
            }],
        })
    }
}

pub struct Control {
    authority: Authority<Provider>,
    provider: Provider,
    peer: Uuid,
    logins: HashMap<Uuid, Revocation>,
    stale_at_boot: bool,
}

pub struct Confirmed {
    pub approval: Approved,
    pub launch: Launch,
    pub login: Revocation,
}

impl Control {
    pub fn new(port: u16) -> Result<Self> {
        let control = format!("review.localhost:{port}");
        let provider = Provider {
            callback: format!("https://{control}/github/callback"),
            exchange: Rc::default(),
            state: Rc::new(Cell::new(State::Approved)),
        };
        let policy = Policy {
            control,
            client_id: CLIENT.into(),
            account: Uuid::new_v4(),
            repository: 1,
            slug: REPO.into(),
            reviewers: BTreeSet::from([2]),
            authors: BTreeSet::from([3]),
        };
        Ok(Self {
            authority: Authority::local_fixture(policy, provider.clone())?,
            provider,
            peer: Uuid::new_v4(),
            logins: HashMap::new(),
            stale_at_boot: false,
        })
    }

    /// One reply per request until the user consents. The controller never
    /// accepts a request field for an actor, revision, repository or image.
    pub fn prepare(&mut self, command: Command) -> Result<Option<Confirmed>> {
        let peer = self.peer;
        let reply = match command {
            Command::Begin => {
                let login = self.authority.begin(peer)?;
                json!({"destination":login.destination,"cookie":login.set_cookie})
            }
            Command::Authorize { code, challenge } => {
                ensure!(
                    self.provider
                        .exchange
                        .replace(Some((code, challenge)))
                        .is_none(),
                    "pending exchange"
                );
                json!({"issued":true})
            }
            Command::Callback { url, cookie } => {
                let mut headers = HeaderMap::new();
                headers.insert(COOKIE, cookie.parse()?);
                let login = self.authority.callback(
                    Browser {
                        peer,
                        headers: &headers,
                    },
                    &url,
                )?;
                self.logins.insert(login.session, login.revocation);
                json!({"cookie":login.set_cookie})
            }
            Command::Inspect { proof } => self.inspect(proof)?,
            Command::Confirm {
                proof,
                operation,
                accept,
            } => {
                let headers = proof.headers()?;
                match self.authority.confirm(
                    Browser {
                        peer,
                        headers: &headers,
                    },
                    operation,
                    accept,
                    &capacity::inputs()?,
                ) {
                    Ok((approval, launch)) => {
                        let login = self
                            .logins
                            .remove(&launch.session())
                            .context("unbound login")?;
                        return Ok(Some(Confirmed {
                            approval,
                            launch,
                            login,
                        }));
                    }
                    Err(_) => json!({"denied":true}),
                }
            }
            Command::StaleAtBoot => {
                self.stale_at_boot = true;
                json!({"armed":true})
            }
            _ => anyhow::bail!("unexpected preflight command"),
        };
        println!("{reply}");
        Ok(None)
    }

    pub fn inspect(&mut self, proof: Proof) -> Result<serde_json::Value> {
        let headers = proof.headers()?;
        let browser = Browser {
            peer: self.peer,
            headers: &headers,
        };
        let Ok(offer) = self.authority.inspect(browser, PULL, &capacity::inputs()?) else {
            return Ok(json!({"denied":true}));
        };
        let d = offer.details;
        Ok(
            json!({"operation":offer.operation,"head":d.head,"base":d.base,"branch":d.base_branch,
            "repository":d.slug,"pull":d.pull,"actor":d.actor,"review":d.review_id,
            "scope":d.inputs.scope,"image":d.inputs.image}),
        )
    }

    pub fn owns(&self, proof: Proof, session: Uuid) -> Result<bool> {
        let headers = proof.headers()?;
        Ok(self
            .authority
            .control_session(Browser {
                peer: self.peer,
                headers: &headers,
            })
            .ok()
            == Some(session))
    }

    pub fn before_boot(&self, launch: &mut Launch) -> Result<bool> {
        if self.stale_at_boot {
            self.provider.state.set(State::NewHead);
        }
        let result = self
            .authority
            .before_boot(launch, self.peer, &capacity::inputs()?);
        if self.stale_at_boot {
            ensure!(
                result.is_err() && launch.revocation().ended(),
                "changed review allowed to boot"
            );
            return Ok(false);
        }
        result?;
        Ok(true)
    }

    pub fn recheck(&self, launch: &mut Launch) -> Result<()> {
        self.authority
            .recheck(launch, self.peer, &capacity::inputs()?)?;
        ensure!(launch.live(), "review expired");
        Ok(())
    }

    pub fn change(&mut self, command: Command) -> Result<()> {
        match command {
            Command::ChangeHead => self.provider.state.set(State::NewHead),
            Command::Dismiss => self.provider.state.set(State::Dismissed),
            Command::LoseAccess => self.provider.state.set(State::LostAccess),
            Command::PeerLost => self.authority.expire_peer(self.peer),
            _ => anyhow::bail!("unexpected authority change"),
        }
        Ok(())
    }
}
