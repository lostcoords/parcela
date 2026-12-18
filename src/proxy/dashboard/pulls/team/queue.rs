//! A bounded queue of pinned pull requests. Polls never prepare or run code.
//! One room per PR. A fresh SHA revokes instead of inheriting the old run.
use super::super::{Inbox, Reply, admission::Approval, expired, reply};
use super::{Github, Login, Value};
use serde_json::json;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

// An approval is for a specific request from a specific browser. Actor IDs
// alone cannot distinguish a replacement request after a cancellation.
struct Request {
    id: uuid::Uuid,
    login: Login,
    browser: String,
}

struct Room {
    owner: String,
    inbox: Inbox,
    observer: Option<Request>,
    frame: Option<Vec<u8>>,
    approval: Option<Approval>,
}

impl Room {
    fn cancel(&mut self) {
        self.inbox.ticket = None;
        if let Some(live) = self.inbox.live.as_mut() {
            live.cancel();
        }
        self.observer = None;
        self.frame = None;
    }
    fn busy(&mut self) -> bool {
        self.inbox.expire();
        self.inbox.ticket.is_some() || self.inbox.live.is_some() || self.inbox.pending.is_some()
    }
    fn stale(&mut self) -> bool {
        self.cancel();
        self.inbox
            .pending
            .as_ref()
            .is_some_and(|p| !p.worker.is_finished())
            || self.inbox.live.as_mut().is_some_and(|l| !l.finished())
    }
}

struct Row {
    pull: Value,
    request: Option<Request>,
    room: Option<Room>,
}

pub(super) struct Grant {
    pub run: uuid::Uuid,
    pub observer: Option<uuid::Uuid>,
    pub proof: Approval,
    pub owner: Login,
}

#[derive(Default)]
pub(super) struct Queue {
    entries: BTreeMap<u64, Row>,
    draining: Vec<Room>,
    updated: Option<Instant>,
}

impl Queue {
    pub fn refresh(&mut self, listing: Option<Value>) {
        self.updated = listing.as_ref().map(|_| Instant::now());
        let mut old = std::mem::take(&mut self.entries);
        if let Some(rows) = listing.as_ref().and_then(|v| v["pulls"].as_array()) {
            for data in rows.iter().take(20) {
                let Some(n) = data["number"].as_u64() else {
                    continue;
                };
                if self.entries.contains_key(&n) {
                    continue;
                }
                let mut row = Row {
                    pull: data.clone(),
                    request: None,
                    room: None,
                };
                if old.get(&n).is_some_and(|e| {
                    ["head_sha", "base_sha", "draft", "source", "base"]
                        .iter()
                        .all(|k| e.pull[k] == data[k])
                }) {
                    let entry = old.remove(&n).unwrap();
                    row.room = entry.room;
                    row.request = entry.request;
                }
                self.entries.insert(n, row);
            }
        }
        for mut room in old.into_values().filter_map(|entry| entry.room) {
            if room.stale() {
                self.draining.push(room)
            }
        }
    }

    pub fn maintain(&mut self) {
        if self
            .updated
            .is_some_and(|t| t.elapsed() > Duration::from_secs(90))
        {
            self.refresh(None)
        }
        self.draining.retain_mut(Room::stale);
        for row in self.entries.values_mut() {
            if row.request.as_ref().is_some_and(|r| !r.login.active()) {
                row.request = None
            }
            if let Some(room) = row.room.as_mut() {
                if room.observer.as_ref().is_some_and(|o| !o.login.active()) {
                    room.observer = None;
                }
                if room.inbox.viewer.as_ref().is_none_or(|v| !v.active()) {
                    if !room.stale() {
                        row.room = None
                    }
                } else if !room.busy() {
                    row.room = None
                }
            }
        }
    }

    pub fn list(&self, login: &Login, browser: &str, reviewer: bool, config: &Github) -> Reply {
        if self.updated.is_none() {
            return reply(
                503,
                json!({"error":"App inbox unavailable. Check the installation and repository pin."}),
            );
        }
        let rows: Vec<_> = self
            .entries
            .values()
            .map(|r| {
                let mut row = r.pull.clone();
                if let Some(room) = &r.room {
                    row["busy"] = json!(true);
                    if reviewer
                        && room.owner == browser
                        && let Some(observer) = &room.observer
                    {
                        row["observer"] = json!({"actor":observer.login.actor,"id":observer.id});
                    }
                    if let Some(live) = &room.inbox.live
                        && let Some(observer) = &room.observer
                        && observer.browser == browser
                    {
                        row["observe"] = json!(live.id());
                    }
                }
                if let Some(waiting) = &r.request {
                    if reviewer {
                        row["requested"] = json!(waiting.login.actor);
                    }
                    if waiting.browser == browser || reviewer {
                        row["request_id"] = json!(waiting.id);
                        row["own_request"] = json!(waiting.browser == browser);
                    }
                }
                row
            })
            .collect();
        reply(
            200,
            json!({"repository":config.pin().map(|(slug,_)|slug),"viewer":login.actor,"reviewer":reviewer,"pulls": rows}),
        )
    }

    pub fn frame_grant(&self, number: u64, session: &str) -> Option<Grant> {
        let room = self.entries.get(&number)?.room.as_ref()?;
        let live = room.inbox.live.as_ref()?;
        if !live.open() {
            return None;
        }
        let observer = if session == room.owner {
            None
        } else {
            let observer = room
                .observer
                .as_ref()
                .filter(|o| o.browser == session && o.login.active())?;
            Some(observer.id)
        };
        Some(Grant {
            run: live.id(),
            observer,
            proof: room.approval.clone()?,
            owner: room.inbox.viewer.clone()?,
        })
    }

    pub fn invalidate(&mut self, number: u64, id: uuid::Uuid) {
        if let Some(room) = self.entries.get_mut(&number).and_then(|r| r.room.as_mut())
            && room.inbox.live.as_ref().is_some_and(|l| l.id() == id)
        {
            room.cancel()
        }
    }

    pub fn action(&mut self, command: Action<'_>) -> Reply {
        self.maintain();
        let Action {
            number,
            method,
            query,
            input,
            viewer,
            session,
            reviewer,
            policy,
            capacity,
        } = command;
        if !viewer.active() {
            return expired();
        }
        let busy = self.draining.len() + self.entries.values().filter(|r| r.room.is_some()).count();
        let Some(row) = self.entries.get_mut(&number) else {
            return expired();
        };
        let head = row.pull["head_sha"].as_str().unwrap_or_default();
        if method == "POST" && query == format!("?request={head}") {
            if row.request.as_ref().is_some_and(|r| r.browser == session) {
                return reply(200, json!({}));
            }
            if row.request.is_some() {
                return reply(409, json!({"error":"A request is already waiting."}));
            }
            row.request = Some(Request {
                id: uuid::Uuid::new_v4(),
                login: viewer.clone(),
                browser: session.to_owned(),
            });
            return reply(200, json!({}));
        }
        if method == "POST"
            && let Some(waiting) = &row.request
            && ((waiting.browser == session && query == format!("?withdraw={}", waiting.id))
                || (reviewer && query == format!("?deny={}", waiting.id)))
        {
            row.request = None;
            return reply(200, json!({}));
        }
        if method == "GET" && query.starts_with("?observe=") {
            if let Some(room) = &row.room
                && let Some(o) = &room.observer
                && o.browser == session
                && o.login.active()
                && let Some(live) = &room.inbox.live
                && live.open()
                && query == format!("?observe={}", live.id())
                && let Some(frame) = &room.frame
            {
                return (200, "application/octet-stream", frame.clone());
            }
            return expired();
        }
        if !reviewer {
            return expired();
        }
        if query.starts_with("?inspect=") {
            if method != "POST" || query != format!("?inspect={number}&head={head}") {
                return expired();
            }
            if busy >= capacity || row.room.is_some() {
                return reply(
                    409,
                    json!({"error":"Review capacity in use. Wait for a session to finish."}),
                );
            }
            row.room = Some(Room {
                owner: session.to_owned(),
                inbox: Inbox {
                    viewer: Some(viewer.clone()),
                    ..Inbox::default()
                },
                observer: None,
                frame: None,
                approval: None,
            });
        }
        let Some(room) = row.room.as_mut().filter(|r| r.owner == session) else {
            return expired();
        };
        if method == "POST"
            && let Some(live) = &room.inbox.live
        {
            if let Some(request) = &row.request
                && live.open()
                && room.observer.is_none()
                && query == format!("?allow={}&run={}", request.id, live.id())
                && request.login.active()
            {
                room.observer = row.request.take();
                return reply(200, json!({}));
            }
            if let Some(observer) = &room.observer
                && query == format!("?revoke={}&run={}", observer.id, live.id())
            {
                room.observer = None;
                return reply(200, json!({}));
            }
        }
        // No listing refresh, screenshot execution or dashboard action can be
        // smuggled through the inbox dispatcher.
        if ![
            "?inspect=",
            "?job=",
            "?interact=",
            "?cancel=",
            "?input=",
            "?stop=",
        ]
        .iter()
        .any(|p| query.starts_with(p))
        {
            return expired();
        }
        if method == "POST"
            && let Some(ticket) = &room.inbox.ticket
            && query == format!("?interact={}", ticket.id)
        {
            room.approval = Some(ticket.plan.approved.clone());
        }
        let result = room
            .inbox
            .request(method, query, session, policy.clone(), input);
        if result.1 == "application/octet-stream" {
            room.frame = Some(result.2.clone())
        }
        result
    }
}

pub(super) struct Action<'a> {
    pub number: u64,
    pub method: &'a str,
    pub query: &'a str,
    pub input: Option<&'a str>,
    pub viewer: &'a Login,
    pub session: &'a str,
    pub reviewer: bool,
    pub policy: &'a Github,
    pub capacity: usize,
}
