//! Loopback test adapter for check-browser-key.mjs. Only the trusted test driver
//! can choose a simulated transport identity, machine binding or owner action.
use parcela_browser::{
    Account, Binding, Challenge, Channel, CommitGuard, Denied, Peer, Scope, Session, Store,
    Suspension, Window,
};

use serde_json::{Value, json};
use std::cell::Cell;
use std::io::{self, BufRead, Write};
use uuid::Uuid;

const NAME: &str = "parcela-zzzzzzzzzzzzzzzz.tailfixture.ts.net";
const NET: &str = "fixture";
type Result<T> = std::result::Result<T, Denied>;

struct Fixture {
    account: Account,
    channel: Channel,
    edge: Vec<Binding>,
    terminal: Option<Window>,
    session: Option<Session>,
}

fn challenge(challenge: Challenge) -> Value {
    json!({"options":challenge.options,"cookie":challenge.set_cookie})
}

// The trusted driver will kill the account process at a precise boundary.
fn pause(edge: &[Binding]) -> ! {
    println!("{}", json!({"paused":true,"edge":edge}));
    io::stdout().flush().expect("test driver pipe");
    loop {
        std::thread::park();
    }
}

fn commit(req: &Value, guard: &mut CommitGuard<'_>, lost: &Cell<bool>) -> Result<()> {
    if req["loss"] == "before" {
        lost.set(true);
    }
    if req["unchecked"] != true {
        guard.check()?;
    }
    if req["conflict"] == true {
        return Err(Denied);
    }
    if req["loss"] == "after" {
        lost.set(true);
    }
    Ok(())
}

fn scope() -> Result<Scope> {
    Scope::new(Uuid::from_u128(1), Uuid::from_u128(2), NET, NAME)
}

fn offline(req: &Value) -> Result<Value> {
    let mut store = Store::open(&std::env::current_dir()?, scope()?)?;
    let binding: Binding = serde_json::from_value(req["expected"].clone()).map_err(|_| Denied)?;
    store.suspend(&binding)?;
    Ok(json!({"history":store.history()}))
}

impl Fixture {
    fn boot(req: &Value) -> Result<Self> {
        let scope = scope()?;
        let dir = std::env::current_dir()?;
        let store = match req["action"].as_str() {
            Some("create") => Store::initialize(&dir, scope)?,
            Some("open") => Store::open(&dir, scope)?,
            _ => return Err(Denied),
        };
        let edge: Vec<Binding> = serde_json::from_value(req["edge"].clone()).map_err(|_| Denied)?;
        let mut account = store.connect(&edge)?;
        let channel = account.agent().attach(Uuid::new_v4())?;
        Ok(Self {
            account,
            channel,
            edge,
            terminal: None,
            session: None,
        })
    }

    fn request(&mut self, req: Value) -> Result<Value> {
        let epoch = self.channel.epoch();
        let peer = match req["peer"].as_str().unwrap_or("mac") {
            "mac" => Peer::verified(epoch, NET, "mac", 17, 1)?,
            "other" => Peer::verified(epoch, NET, "other", 17, 1)?,
            "changed-user" => Peer::verified(epoch, NET, "mac", 18, 1)?,
            "rejoined" => Peer::verified(epoch, NET, "mac", 17, 2)?,
            "other-epoch" => Peer::verified(Uuid::from_u128(99), NET, "mac", 17, 1)?,
            "another-network" => Peer::verified(epoch, "another", "mac", 17, 1)?,
            _ => return Err(Denied),
        };
        let cookie = req["cookie"].as_str().unwrap_or_default().as_bytes();
        let body = serde_json::to_vec(&req["credential"]).map_err(|_| Denied)?;
        let lost = Cell::new(false);
        let reserved: Cell<Option<Binding>> = Cell::new(None);
        let live = || {
            if std::path::Path::new("browsers/pending-write").exists() {
                if req["loss"] == "activation" {
                    lost.set(true);
                }
                if req["pause"] == "activation" {
                    pause(&[reserved.take().expect("edge already acknowledged")]);
                }
            }
            (!lost.get()).then(|| peer.clone())
        };
        let agent = self.account.agent();
        match req["action"].as_str().ok_or(Denied)? {
            "invite" => self.terminal = Some(agent.invite()?),
            "cancel" => self.terminal = None,
            "review" => {
                let r = agent
                    .review(self.terminal.as_ref().ok_or(Denied)?)?
                    .ok_or(Denied)?;
                return Ok(
                    json!({"code":r.code,"node":r.peer.node(),"user":r.peer.user(),
                    "origin":r.scope.fqdn(),"network":r.peer.tailnet(),"seconds":r.remaining.as_secs()}),
                );
            }
            "confirm" => {
                let expected: Option<Binding> =
                    serde_json::from_value(req["expected"].clone()).map_err(|_| Denied)?;
                self.account.confirm(
                    self.terminal.take().ok_or(Denied)?,
                    req["code"].as_str().ok_or(Denied)?,
                    expected.as_ref(),
                    live,
                    |old, next, guard| {
                        if self.edge.iter().find(|b| b.node() == next.node()) != old {
                            return Err(Denied);
                        }
                        commit(&req, guard, &lost)?;
                        self.edge.retain(|b| b.node() != next.node());
                        self.edge.push(next.clone());
                        if req["pause"] == "edge" {
                            pause(&self.edge);
                        }
                        reserved.set(Some(next.clone()));
                        if req["wrong_ack"] == true {
                            let mut wrong = serde_json::to_value(next).map_err(|_| Denied)?;
                            wrong["node"] = json!("wrong");
                            return serde_json::from_value(wrong).map_err(|_| Denied);
                        }
                        Ok(next.clone())
                    },
                )?;
            }
            "register" => {
                let options = match self
                    .edge
                    .iter()
                    .find(|binding| binding.node() == peer.node())
                {
                    Some(previous) => self.account.begin_replacement(&peer, previous.clone())?,
                    None => agent.begin_registration(&peer)?,
                };
                return Ok(challenge(options));
            }
            "bind" => return Ok(json!({"code":agent.finish_registration(&peer,cookie,&body)?})),
            "login" => return Ok(challenge(agent.begin_login(&peer)?)),
            "assert" => {
                self.session = Some(self.account.finish_login(
                    &peer,
                    cookie,
                    &body,
                    live,
                    |binding, guard| {
                        if !self.edge.contains(binding) {
                            return Err(Denied);
                        }
                        commit(&req, guard, &lost)?;
                        Ok(binding.clone())
                    },
                )?)
            }
            "state" => {
                if !self
                    .session
                    .as_ref()
                    .is_some_and(|s| agent.permits(s, &peer))
                {
                    return Err(Denied);
                }
            }
            "logout" => self.session = None,
            "disconnect" => agent.disconnect(&peer),
            "edge-disconnect" => agent.disconnect_edge(epoch),
            "edge-restart" => self.channel = agent.attach(Uuid::new_v4())?,
            "inventory" => {
                let items: Vec<Value> = self
                    .account
                    .inventory()
                    .into_iter()
                    .map(|s| json!({"binding":s.binding,"active":s.active,"replacing":s.replacing}))
                    .collect();
                return Ok(json!({"items":items,"edge":self.edge}));
            }
            "history" => return Ok(json!(self.account.checked_store()?.history())),
            "suspend" => self
                .account
                .suspend(self.edge.first().ok_or(Denied)?, Suspension::Owner)?,
            "reconcile" | "revoke" | "retire" => {
                let binding: Binding =
                    serde_json::from_value(req["expected"].clone()).map_err(|_| Denied)?;
                if req["action"] == "reconcile" {
                    self.account.suspend(&binding, Suspension::Edge)?;
                    return Ok(json!({}));
                }
                let cause = if req["action"] == "retire" {
                    Suspension::IdentityLost
                } else {
                    Suspension::Owner
                };
                self.account.suspend(&binding, cause)?;
                let removed = self.account.delete(&binding, |item| {
                    if req["conflict"] == true
                        || self
                            .edge
                            .iter()
                            .find(|b| b.node() == item.binding.node())
                            .is_some_and(|edge| {
                                *edge != item.binding && Some(edge) != item.replacing.as_ref()
                            })
                    {
                        return false;
                    }
                    self.edge.retain(|b| b.node() != item.binding.node());
                    if req["pause"] == "detach" {
                        pause(&self.edge);
                    }
                    true
                })?;
                if !removed {
                    return Err(Denied);
                }
            }
            _ => return Err(Denied),
        }
        Ok(json!({}))
    }
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut fixture: Option<Fixture> = None;
    for request in io::stdin().lock().lines() {
        let request = request?;
        if request.len() > 96 * 1024 {
            return Err(Denied.into());
        }
        let input: Value = serde_json::from_str(&request)?;
        let result = match &mut fixture {
            _ if input["action"] == "offline" => offline(&input),
            Some(driver) => driver.request(input),
            None => Fixture::boot(&input).map(|driver| {
                fixture = Some(driver);
                json!({})
            }),
        };
        match result {
            Ok(result) => println!("{result}"),
            Err(_) => println!("null"),
        }
    }
    Ok(())
}
