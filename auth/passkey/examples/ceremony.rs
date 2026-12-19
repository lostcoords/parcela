//! Loopback test adapter for check-passkey.mjs. Only the trusted test driver
//! can choose a simulated transport identity or owner decision.
use parcela_passkey::{Agent, Challenge, Denied, Peer, Record, Scope, Session, Window};
use serde::Serialize;
use serde_json::{Value, json};
use std::io::{self, BufRead};
use uuid::Uuid;

const NAME: &str = "parcela-zzzzzzzzzzzzzzzz.tailfixture.ts.net";
const NET: &str = "fixture";
type Result<T> = std::result::Result<T, Denied>;

struct Fixture {
    scope: Scope,
    agent: Agent,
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
        let peer = match req["peer"].as_str().unwrap_or("mac") {
            "mac" => Peer::verified(NET, "mac", 17, 1)?,
            "other" => Peer::verified(NET, "other", 17, 1)?,
            "changed-user" => Peer::verified(NET, "mac", 18, 1)?,
            "rejoined" => Peer::verified(NET, "mac", 17, 2)?,
            "another-network" => Peer::verified("another", "mac", 17, 1)?,
            _ => return Err(Denied),
        };
        let cookie = req["cookie"].as_str().unwrap_or_default().as_bytes();
        let body = serde_json::to_vec(&req["credential"]).map_err(|_| Denied)?;
        let commit = |record: &Record| {
            if req["conflict"] == true {
                return Err(Denied);
            }
            self.saved = Some(serde_json::to_vec(record).map_err(|_| Denied)?);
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
                &peer,
                req["code"].as_str().ok_or(Denied)?,
                commit,
            )?,
            "register" => return Ok(challenge(self.agent.begin_registration(&peer)?)),
            "bind" => {
                return Ok(json!({"code":self.agent.finish_registration(&peer,cookie,&body)?}));
            }
            "login" => return Ok(challenge(self.agent.begin_login(&peer)?)),
            "assert" => self.session = Some(self.agent.finish_login(&peer, cookie, &body, commit)?),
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
            "revoke" => {
                let digest = self.record()?.credential_digest();
                self.agent.revoke(peer.node(), digest).ok_or(Denied)?;
                self.saved = None;
            }
            "stale-revoke" => {
                self.agent.revoke(peer.node(), [0; 32]).ok_or(Denied)?;
            }
            "restart" => {
                let records = self.saved.as_ref().map(|_| self.record()).transpose()?;
                self.agent = Agent::new(self.scope.clone(), records)?;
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
        Ok(json!({}))
    }
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let scope = Scope::new(Uuid::from_u128(1), Uuid::from_u128(2), NET, NAME)?;
    let mut fixture = Fixture {
        agent: Agent::new(scope.clone(), [])?,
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
