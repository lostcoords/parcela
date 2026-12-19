//! Fixed, offline GitHub responses for a disposable browser. All commands
//! arrive over the trusted parent pipe. No URLs are fetched or passed to a guest.
use super::repository::{self, SLUG, Source};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hyper::{
    HeaderMap,
    header::{COOKIE, ORIGIN},
};
use parcela::review::{
    authority::{
        Access, Authority, Browser, Exchange, GitHub, Launch, Observer, Policy, Pull, ReadLimit,
        Review, Revocation,
    },
    budget::{Approved, Reservation},
    source::{Boot, Manifest},
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

const CLIENT: &str = "Iv1ReviewFixture";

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
    PauseBeforeBoot,
    HoldApproval,
    LateAttachment,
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
    exchange: Arc<Mutex<Option<(String, String)>>>,
    state: Arc<Mutex<State>>,
    pull: u64,
    head: String,
    alternate: String,
    base: String,
}

impl GitHub for Provider {
    type User = ();

    fn exchange(&self, request: Exchange<'_>) -> Result<Self::User> {
        let (code, challenge) = self
            .exchange
            .lock()
            .unwrap()
            .take()
            .context("unissued callback")?;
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

    fn access(
        &self,
        _: &(),
        slug: &str,
        _: Observer<'_>,
        _: Option<ReadLimit<'_>>,
    ) -> Result<Access> {
        ensure!(slug == SLUG, "wrong fixture repository");
        Ok(Access {
            actor: 2,
            permission_user: 2,
            role_name: if *self.state.lock().unwrap() == State::LostAccess {
                "write"
            } else {
                "maintain"
            }
            .into(),
            repository: 1,
            slug: SLUG.into(),
            private: true,
            default_branch: "main".into(),
        })
    }

    fn pull(
        &self,
        _: &(),
        slug: &str,
        number: u64,
        _: Observer<'_>,
        _: Option<ReadLimit<'_>>,
    ) -> Result<Pull> {
        ensure!(slug == SLUG && number == self.pull, "wrong fixture pull");
        let state = *self.state.lock().unwrap();
        let changed = state == State::NewHead;
        let head = if changed {
            self.alternate.clone()
        } else {
            self.head.clone()
        };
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
            base: self.base.clone(),
            complete: true,
            reviews: vec![Review {
                id: if changed { 73 } else { 72 },
                actor: 2,
                commit: head,
                state: if state == State::Dismissed {
                    "DISMISSED"
                } else {
                    "APPROVED"
                }
                .into(),
            }],
        })
    }
}

#[derive(Copy, Clone, PartialEq)]
pub enum Pause {
    None,
    Sealed,
    Approved,
    LateAttachment,
}

pub struct Control {
    authority: Authority<Provider>,
    provider: Provider,
    peer: Uuid,
    logins: HashMap<Uuid, Revocation>,
    stale_at_boot: bool,
    pub pause: Pause,
    manifest: Manifest,
}

pub struct Confirmed {
    pub approval: Approved,
    pub launch: Launch,
    pub login: Revocation,
}

impl Control {
    pub fn new(port: u16, pull: u64, fault: repository::Fault) -> Result<Self> {
        let control = format!("review.localhost:{port}");
        let source = Source::new(pull)?;
        let alternate = Source::new(if pull == 42 { 43 } else { 42 })?;
        let provider = Provider {
            callback: format!("https://{control}/github/callback"),
            exchange: Arc::default(),
            state: Arc::new(Mutex::new(State::Approved)),
            pull,
            head: source.head,
            alternate: alternate.head,
            base: source.base,
        };
        let policy = Policy {
            control,
            client_id: CLIENT.into(),
            account: Uuid::from_u128(1),
            repository: 1,
            slug: SLUG.into(),
            reviewers: BTreeSet::from([2]),
            authors: BTreeSet::from([3]),
        };
        Ok(Self {
            authority: Authority::local_fixture(policy, provider.clone())?,
            provider,
            peer: Uuid::new_v4(),
            logins: HashMap::new(),
            stale_at_boot: false,
            pause: Pause::None,
            manifest: repository::manifest(fault)?,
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
                        .lock()
                        .unwrap()
                        .replace((code, challenge))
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
                    self.manifest.inputs(),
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
            Command::PauseBeforeBoot => {
                self.pause = Pause::Sealed;
                json!({"armed":true})
            }
            Command::HoldApproval => {
                self.pause = Pause::Approved;
                json!({"armed":true})
            }
            Command::LateAttachment => {
                self.pause = Pause::LateAttachment;
                json!({"armed":true})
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
        let Ok(offer) = self
            .authority
            .inspect(browser, self.provider.pull, self.manifest.inputs())
        else {
            return Ok(json!({"denied":true}));
        };
        let d = offer.details;
        Ok(
            json!({"operation":offer.operation,"head":d.head,"base":d.base,"branch":d.base_branch,
            "repository":d.slug,"pull":d.pull,"actor":d.actor,"review":d.review_id,
            "scope":d.inputs.scope,"image":d.inputs.image,"root":self.manifest.root(),"recipe":self.manifest.recipe()}),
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

    pub fn boot(&self, launch: &mut Launch, slot: &mut Reservation) -> Result<Option<Boot>> {
        let revoked = launch.revocation();
        let mut source = Source::new(self.provider.pull)?;
        let prepared = self.manifest.prepare(
            launch,
            slot,
            &repository::open("kernel")?,
            &repository::open("initrd")?,
            &mut source,
        )?;
        if self.pause == Pause::Sealed {
            // Test-only pause with all three inputs sealed and the slot
            // still reserved. Stop must reach this blocking worker.
            println!("sealed");
            let stop_by = Instant::now() + Duration::from_secs(10);
            while !revoked.ended() {
                ensure!(Instant::now() < stop_by, "missing pre-boot Stop");
                std::thread::sleep(Duration::from_millis(20));
            }
            return Ok(None);
        }
        if self.stale_at_boot {
            *self.provider.state.lock().unwrap() = State::NewHead;
        }
        let result = prepared.before_boot(&self.authority, self.peer);
        if self.stale_at_boot {
            ensure!(
                result.is_err() && revoked.ended(),
                "changed review allowed to boot"
            );
            return Ok(None);
        }
        let approved = result?;
        if matches!(self.pause, Pause::Approved | Pause::LateAttachment) {
            let target = if self.pause == Pause::Approved {
                Duration::ZERO
            } else {
                Duration::from_secs(2)
            };
            // A test-only stall after the provider decision. Leave the
            // worker joining until Stop, expiry or the last two seconds.
            println!("approved");
            while let Some(left) = approved.decision().boot_remaining() {
                if left <= target {
                    break;
                }
                std::thread::sleep((left - target).min(Duration::from_millis(20)));
            }
        }
        if approved.decision().boot_remaining().is_none() {
            return Ok(None);
        }
        Ok(Some(approved.start()?))
    }

    /// Control-only channel proof. The browser driver instead performs real
    /// sign-in navigation and explicit consent through the local control site.
    pub fn channel_fixture(&mut self) -> Result<Confirmed> {
        let peer = self.peer;
        let start = self.authority.begin(peer)?;
        let query = |field: &str| -> Result<&str> {
            start
                .destination
                .split('&')
                .find_map(|part| part.strip_prefix(field))
                .context("missing fixture challenge")
        };
        let code = "SyntheticFixture";
        *self.provider.exchange.lock().unwrap() =
            Some((code.into(), query("code_challenge=")?.into()));
        let headers = |cookie: &str| {
            Proof {
                cookie: cookie.split_once(';').unwrap().0.into(),
                origin: self
                    .provider
                    .callback
                    .strip_suffix("/github/callback")
                    .unwrap()
                    .into(),
            }
            .headers()
        };
        let login = self.authority.callback(
            Browser {
                peer,
                headers: &headers(&start.set_cookie)?,
            },
            &format!(
                "{}?state={}&code={code}",
                self.provider.callback,
                query("state=")?
            ),
        )?;
        let browser = Browser {
            peer,
            headers: &headers(&login.set_cookie)?,
        };
        let inputs = self.manifest.inputs();
        let offer = self
            .authority
            .inspect(browser, self.provider.pull, inputs)?;
        let (approval, launch) = self
            .authority
            .confirm(browser, offer.operation, true, inputs)?;
        Ok(Confirmed {
            approval,
            launch,
            login: login.revocation,
        })
    }

    pub fn recheck(&self, guest: &mut parcela::review::sandbox::Guest) -> Result<()> {
        guest.recheck(&self.authority, self.peer, self.manifest.inputs())
    }

    pub fn change(&mut self, command: Command) -> Result<()> {
        match command {
            Command::ChangeHead => *self.provider.state.lock().unwrap() = State::NewHead,
            Command::Dismiss => *self.provider.state.lock().unwrap() = State::Dismissed,
            Command::LoseAccess => *self.provider.state.lock().unwrap() = State::LostAccess,
            Command::PeerLost => self.authority.expire_peer(self.peer),
            _ => anyhow::bail!("unexpected authority change"),
        }
        Ok(())
    }
}
