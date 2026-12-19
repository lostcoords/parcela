//! Loopback test adapter for check-passkey.mjs. Only the trusted test driver
//! can choose a simulated transport identity or owner decision.
use parcela_passkey::{
    Agent, Challenge, Channel, CommitGuard, Denied, Peer, Record, Scope, Session, Window,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::cell::Cell;
use std::io::{self, BufRead};
use uuid::Uuid;

const NAME: &str = "parcela-zzzzzzzzzzzzzzzz.tailfixture.ts.net";
const NET: &str = "fixture";
type Result<T> = std::result::Result<T, Denied>;

struct Fixture {
    scope: Scope,
    agent: Agent,
    channel: Channel,
    previous: Option<[u8; 32]>,
    terminal: Option<Window>,
    session: Option<Session>,
    saved: Option<Vec<u8>>,
}

fn challenge<T: Serialize>(challenge: Challenge<T>) -> Value {
    json!({"options":challenge.options,"cookie":challenge.set_cookie})
}

impl Fixture {
    fn record(&self) -> Result<Record> {
        serde_json::from_slice(self.saved.as_ref().ok_or(Denied)?).map_err(|_| Denied)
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
        let live = || (!lost.get()).then(|| peer.clone());
        let mut staged = None;
        let commit = |record: &Record, guard: &mut CommitGuard<'_>| {
            let next = serde_json::to_vec(record).map_err(|_| Denied)?;
            if req["loss"] == "before" {
                lost.set(true);
            }
            if req["unchecked"] != true {
                guard.check()?;
            }
            if req["conflict"] == true {
                return Err(Denied);
            }
            staged = Some(next);
            if req["loss"] == "after" {
                lost.set(true);
            }
            Ok(())
        };
        match req["action"].as_str().ok_or(Denied)? {
            "invite" => self.terminal = Some(self.agent.invite()?),
            "cancel" => self.terminal = None,
            "review" => {
                let r = self
                    .agent
                    .review(self.terminal.as_ref().ok_or(Denied)?)?
                    .ok_or(Denied)?;
                return Ok(
                    json!({"code":r.code,"node":r.peer.node(),"user":r.peer.user(),
                    "origin":r.scope.fqdn(),"network":r.peer.tailnet(),"seconds":r.remaining.as_secs()}),
                );
            }
            "confirm" => self.agent.confirm(
                self.terminal.take().ok_or(Denied)?,
                req["code"].as_str().ok_or(Denied)?,
                live,
                commit,
            )?,
            "register" => return Ok(challenge(self.agent.begin_registration(&peer)?)),
            "bind" => {
                return Ok(json!({"code":self.agent.finish_registration(&peer,cookie,&body)?}));
            }
            "login" => return Ok(challenge(self.agent.begin_login(&peer)?)),
            "assert" => {
                self.session = Some(
                    self.agent
                        .finish_login(&peer, cookie, &body, live, commit)?,
                )
            }
            "state" => {
                if !self
                    .session
                    .as_ref()
                    .is_some_and(|s| self.agent.permits(s, &peer))
                {
                    return Err(Denied);
                }
            }
            "logout" => self.session = None,
            "disconnect" => self.agent.disconnect(&peer),
            "edge-disconnect" => self.agent.disconnect_edge(epoch),
            "edge-restart" => self.channel = self.agent.attach(Uuid::new_v4())?,
            "revoke" => {
                let digest = self.record()?.credential_digest();
                self.agent.revoke(peer.node(), digest).ok_or(Denied)?;
                self.saved = None;
                self.previous = Some(digest);
            }
            "stale-revoke" => {
                let prior = self.previous.ok_or(Denied)?;
                let current = self.record()?.credential_digest();
                let denied = self.agent.revoke(peer.node(), prior).is_none();
                return Ok(json!({"distinct":prior!=current,"denied":denied}));
            }
            "restart" => {
                let records = self.saved.as_ref().map(|_| self.record()).transpose()?;
                self.agent = Agent::new(self.scope.clone(), records)?;
                self.channel = self.agent.attach(Uuid::new_v4())?;
                self.terminal = None;
                // Keep a stale session object to prove it no longer admits.
            }
            "wrong-account" => {
                let other = Scope::new(Uuid::from_u128(1), Uuid::from_u128(3), NET, NAME)?;
                Agent::new(other, [self.record()?])?;
            }
            "wrong-installation" => {
                let other = Scope::new(Uuid::new_v4(), self.scope.enrollment(), NET, NAME)?;
                Agent::new(other, [self.record()?])?;
            }
            "wrong-origin" => {
                let other = Scope::new(
                    Uuid::from_u128(1),
                    self.scope.enrollment(),
                    NET,
                    "parcela-zzzzzzzzzzzzzzzz-1.tailfixture.ts.net",
                )?;
                Agent::new(other, [self.record()?])?;
            }
            "duplicate" => {
                Agent::new(self.scope.clone(), [self.record()?, self.record()?])?;
            }
            _ => return Err(Denied),
        }
        // The test has no durable store. Only publish staged bytes after
        // both the transaction guard and final agent verification succeed.
        if let Some(next) = staged {
            self.saved = Some(next);
        }
        Ok(json!({}))
    }
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let scope = Scope::new(Uuid::from_u128(1), Uuid::from_u128(2), NET, NAME)?;
    let mut agent = Agent::new(scope.clone(), [])?;
    let mut fixture = Fixture {
        channel: agent.attach(Uuid::new_v4())?,
        agent,
        previous: None,
        scope,
        terminal: None,
        session: None,
        saved: None,
    };
    for request in io::stdin().lock().lines() {
        let request = request?;
        if request.len() > 96 * 1024 {
            return Err(Denied.into());
        }
        match fixture.request(serde_json::from_str(&request)?) {
            Ok(result) => println!("{result}"),
            Err(_) => println!("null"),
        }
    }
    Ok(())
}
