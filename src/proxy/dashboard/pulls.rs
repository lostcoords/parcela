//! Explicit GitHub reads. Only a personal query binds a human reviewer to the
//! repository and PRs. An installation can list PRs but cannot authorize a guest.
mod admission;
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod admission_tests;
mod checks;
mod guest;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod interactive;
mod source;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod team;
use crate::{
    process,
    state::host::{Github, Host},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::Read,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

const QUERY: &str = r#"query($owner: String!, $repo: String!, $personal: Boolean! = true) {
    viewer @include(if: $personal) { databaseId }
    repository(owner: $owner, name: $repo) {
        databaseId nameWithOwner isPrivate @include(if: $personal) viewerPermission @include(if: $personal) defaultBranchRef @include(if: $personal) { name }
        pullRequests(first: 20, states: [OPEN], orderBy: {field: UPDATED_AT, direction: DESC}) {
            nodes {
                number title author { login } isDraft baseRefName baseRefOid headRefOid
                headRepository { databaseId }
            }
        }
    }
}"#;

type Result<T> = std::result::Result<T, &'static str>;
type Reply = (u16, &'static str, Vec<u8>);
const INVALID: &str = "GitHub returned incomplete data. Check access and refresh.";
const FAILED: &str =
    "Could not read GitHub. Check your inbox token, repository access and network, then refresh.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Identity {
    database_id: u64,
}

#[derive(Deserialize)]
struct Author {
    login: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pull {
    number: u64,
    title: String,
    author: Option<Author>,
    is_draft: bool,
    base_ref_name: String,
    base_ref_oid: String,
    head_ref_oid: String,
    head_repository: Option<Identity>,
}

fn inspect(config: &Github, response: &[u8]) -> Result<Value> {
    listing(config, response, true)
}

fn listing(config: &Github, response: &[u8], personal: bool) -> Result<Value> {
    let (slug, id) = config.pin().ok_or(INVALID)?;
    let response: Value = serde_json::from_slice(response).map_err(|_| INVALID)?;
    if response.get("errors").is_some() {
        return Err(INVALID);
    }
    let data = &response["data"];
    let repo = &data["repository"];
    if repo["databaseId"] != id
        || !repo["nameWithOwner"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(slug))
    {
        return Err("Check the pinned repository name, ID and access.");
    }
    if personal
        && (!config
            .reviewers
            .iter()
            .any(|viewer| data["viewer"]["databaseId"] == viewer.get())
            || !matches!(
                repo["viewerPermission"].as_str(),
                Some("MAINTAIN" | "ADMIN")
            ))
    {
        return Err("Use an allowed GitHub account with Maintain or Admin access.");
    }
    let pulls: Vec<Pull> =
        serde_json::from_value(repo["pullRequests"]["nodes"].clone()).map_err(|_| INVALID)?;
    let sha = |s: &str| {
        s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()) && s.bytes().any(|b| b != b'0')
    };
    if pulls.len() > 20
        || pulls
            .iter()
            .any(|pr| pr.number == 0 || !sha(&pr.base_ref_oid) || !sha(&pr.head_ref_oid))
    {
        return Err(INVALID);
    }
    let rows = pulls
        .into_iter()
        .map(|pr| {
            json!({
                "number": pr.number,
                "title": pr.title,
                "author": pr.author.map(|user|user.login),
                "draft": pr.is_draft,
                "source": match pr.head_repository {
                    Some(source) if source.database_id == id => "same",
                    Some(_) => "fork",
                    None => "missing",
                },
                "base": pr.base_ref_name,
                "base_sha": pr.base_ref_oid,
                "head_sha": pr.head_ref_oid,
            })
        })
        .collect::<Vec<_>>();
    let reviewer = personal.then_some(&data["viewer"]["databaseId"]);
    Ok(
        json!({"repository":slug,"pulls":rows,"reviewer":reviewer,"default_branch":repo["defaultBranchRef"]["name"]}),
    )
}

/// One read-only poll. Only the configured App can supply this listing. No
/// inherited credentials or personal reviewer fallback, even on failure.
pub fn app_inbox(config: &Github) -> Result<Value> {
    if !cfg!(target_os = "linux") {
        return Err("The GitHub App inbox requires Linux.");
    }
    let (Some(path), Some(pin), Some(_)) = (&config.inbox_file, &config.repository, config.pin())
    else {
        return Err("Set github.repository and github.inbox_file to use the GitHub App inbox.");
    };
    let bytes = checks::inbox(path, pin).ok_or(
        "Could not list pull requests. Check the App file, installation, Pull requests read permission and network.",
    )?;
    listing(config, &bytes, false)
}

const TOKEN_ERROR: &str = "Check github.token_file. Use a private fine-grained token file (600) in a private directory (700).";

fn token(path: &Path) -> Result<String> {
    let mut value = String::new();
    let file = crate::state::private::credential(path).map_err(|_| TOKEN_ERROR)?;
    file.take(1025)
        .read_to_string(&mut value)
        .map_err(|_| TOKEN_ERROR)?;
    if value.len() > 1024 {
        return Err(TOKEN_ERROR);
    }
    let value = value.trim_end_matches(['\r', '\n']);
    // The prefix rejects classic PATs. GitHub controls the actual grants.
    if !value.strip_prefix("github_pat_").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }) {
        return Err(TOKEN_ERROR);
    }
    Ok(value.to_owned())
}

/// An authenticated GitHub App user. Never serialized, logged or accepted as
/// an alternative to an explicitly configured personal-dashboard token.
struct Viewer {
    actor: u64,
    secret: String,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    check: Option<checks::TeamCheck>,
    revoked: std::sync::atomic::AtomicBool,
    expires: SystemTime,
}

impl Viewer {
    fn active(&self) -> bool {
        !self.revoked.load(std::sync::atomic::Ordering::Acquire)
            && self
                .expires
                .duration_since(SystemTime::now())
                .is_ok_and(|d| d <= Duration::from_secs(900))
    }
}
type Login = std::sync::Arc<Viewer>;

fn fetch(config: &Github) -> Result<Value> {
    signed_listing(config, None)
}

fn signed_listing(config: &Github, viewer: Option<&Viewer>) -> Result<Value> {
    let (slug, _) = config.pin().ok_or(INVALID)?;
    let (owner, repo) = slug.split_once('/').ok_or(INVALID)?;
    let bytes = github(
        config,
        viewer,
        &[
            "graphql",
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("repo={repo}"),
            "-f",
            &format!("query={QUERY}"),
        ],
        256 * 1024,
    )?;
    if viewer.is_some()
        && serde_json::from_slice::<Value>(&bytes).map_err(|_| INVALID)?["data"]["repository"]["isPrivate"]
            != true
    {
        return Err(INVALID);
    }
    let listing = inspect(config, &bytes)?;
    if viewer.is_some_and(|v| listing["reviewer"] != v.actor) {
        return Err(INVALID);
    }
    Ok(listing)
}

fn github(
    config: &Github,
    viewer: Option<&Viewer>,
    args: &[&str],
    limit: usize,
) -> Result<Vec<u8>> {
    let program = config
        .cli
        .as_deref()
        .or_else(|| {
            ["/usr/bin/gh", "/opt/homebrew/bin/gh", "/usr/local/bin/gh"]
                .into_iter()
                .map(Path::new)
                .find(|path| path.is_file())
        })
        .ok_or("Install GitHub CLI or set github.cli to its absolute path.")?;
    // Only explicit inbox actions open the credential. No inherited gh login,
    // keyring, checkout settings, pager, proxy or VCS configuration.
    let credential = match viewer {
        Some(v) if v.active() => v.secret.clone(),
        Some(_) => return Err(FAILED),
        None => token(config.token_file.as_deref().ok_or(TOKEN_ERROR)?)?,
    };
    let home = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|_| FAILED)?;
    let mut command = Command::new(program);
    command
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("HOME", home.path())
        .env("GH_CONFIG_DIR", home.path())
        .env("GH_TOKEN", credential)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1");
    command.args(["api", "--hostname", "github.com"]).args(args);
    let output =
        process::capture(&mut command, Duration::from_secs(12), limit).map_err(|_| FAILED)?;
    if !output.status.success() {
        return Err(FAILED);
    }
    Ok(output.stdout)
}

enum Outcome {
    Listing(Value),
    Preview(Box<admission::Plan>),
    Frame(Vec<u8>),
}

struct Pending {
    id: Uuid,
    session: String,
    revision: Uuid,
    started: Instant,
    worker: JoinHandle<Result<Outcome>>,
}

struct Ticket {
    id: Uuid,
    session: String,
    issued: Instant,
    wall: SystemTime,
    plan: Box<admission::Plan>,
}

#[derive(Default)]
pub(super) struct Inbox {
    viewer: Option<Login>,
    policy: Github,
    revision: Uuid,
    pending: Option<Pending>,
    ticket: Option<Ticket>,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    live: Option<interactive::Live>,
}

fn reply(code: u16, value: Value) -> Reply {
    (code, "application/json", value.to_string().into_bytes())
}

fn expired() -> Reply {
    reply(404, json!({"error":"Request expired. Inspect again."}))
}

impl Inbox {
    // Never detach a running guest to make room for a new request, even
    // when configuration changes or the dashboard tab goes away.
    pub(super) fn maintain(&mut self, sessions: &super::auth::Sessions) {
        if self
            .ticket
            .as_ref()
            .is_some_and(|t| !sessions.dashboard_active(&t.session))
        {
            self.ticket = None;
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if let Some(live) = self.live.as_mut()
            && !sessions.dashboard_active(live.owner())
        {
            live.cancel();
        }
        self.expire();
    }

    fn expire(&mut self) {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if self.live.as_mut().is_some_and(interactive::Live::finished) {
            self.live = None;
        }
        let ttl = Duration::from_secs(60);
        if self.ticket.as_ref().is_some_and(|t| {
            t.issued.elapsed() >= ttl || !t.wall.elapsed().is_ok_and(|elapsed| elapsed < ttl)
        }) {
            self.ticket = None;
        }
        if self.pending.as_ref().is_some_and(|j| {
            j.worker.is_finished()
                && (j.revision != self.revision || j.started.elapsed() >= Duration::from_secs(240))
        }) {
            self.pending = None;
        }
    }

    fn reset(&mut self, policy: Github) {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if let Some(live) = self.live.as_mut() {
            live.cancel();
        }
        self.policy = policy;
        self.revision = Uuid::new_v4();
        self.ticket = None;
    }

    pub(super) fn respond(
        &mut self,
        method: &str,
        route: &str,
        session: &str,
        input: Option<&str>,
    ) -> Reply {
        let Ok(host) = Host::current() else {
            self.reset(Github::default());
            return reply(500, json!({"error":"Check your Parcela configuration."}));
        };
        self.request(method, route, session, host.github, input)
    }

    #[cfg(test)]
    fn handle(&mut self, method: &str, route: &str, session: &str, policy: Github) -> Reply {
        self.request(method, route, session, policy, None)
    }

    fn request(
        &mut self,
        method: &str,
        route: &str,
        session: &str,
        policy: Github,
        _input: Option<&str>,
    ) -> Reply {
        if self.policy != policy {
            self.reset(policy);
        }
        self.expire();
        let policy = &self.policy;
        // Never silently switch credentials when the reviewer setup is incomplete.
        let app =
            cfg!(target_os = "linux") && policy.token_file.is_none() && policy.inbox_file.is_some();
        let personal =
            (policy.token_file.is_some() || self.viewer.is_some()) && !policy.reviewers.is_empty();
        let pin = policy.pin().filter(|_| app || personal);
        let previews = cfg!(all(target_os = "linux", target_arch = "x86_64"))
            && personal
            && pin.is_some()
            && !policy.preview_authors.is_empty()
            && policy.review_image.is_some();
        if method == "GET" && route.is_empty() {
            return reply(
                200,
                json!({"repository":pin.map(|(slug,_)|slug),"revision":self.revision,"app":app,"previews":previews,"checks":policy.checks_file.is_some()}),
            );
        }
        if pin.is_none() {
            return reply(
                403,
                json!({"error":"Set github.repository and configure a GitHub App inbox or a reviewer token."}),
            );
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if let Some(live) = self.live.as_mut() {
            return live.handle(method, route, session, _input);
        }
        if method == "GET" {
            return self.poll(route, session);
        }
        if method != "POST" {
            return expired();
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|p| !p.worker.is_finished())
        {
            return reply(
                409,
                json!({"error":"A review request is in progress. Try again shortly."}),
            );
        }
        let config = policy.clone();
        if route.is_empty() {
            return self.start(session, move || {
                if app {
                    app_inbox(&config)
                } else {
                    fetch(&config)
                }
                .map(Outcome::Listing)
            });
        }
        if !previews {
            return expired();
        }
        if let Some((number, head)) = route
            .strip_prefix("?inspect=")
            .and_then(|s| s.split_once("&head="))
        {
            let Some(number) = number.parse::<u64>().ok().filter(|n| *n > 0) else {
                return expired();
            };
            if head.len() != 40 || !head.bytes().all(|b| b.is_ascii_hexdigit()) {
                return expired();
            }
            let head = head.to_owned();
            let viewer = self.viewer.clone();
            return self.start(session, move || {
                admission::Plan::prepare(&config, number, &head, viewer)
                    .map(|plan| Outcome::Preview(Box::new(plan)))
            });
        }
        if let Some(ticket) = self.ticket.as_ref().filter(|t| t.session == session) {
            if route == format!("?cancel={}", ticket.id) {
                self.ticket = None;
                return reply(200, json!({}));
            }
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if route == format!("?interact={}", ticket.id) {
                let plan = self.ticket.take().unwrap().plan;
                return match interactive::Live::start(session, *plan, config) {
                    Ok(live) => {
                        let response = live.accepted();
                        self.live = Some(live);
                        response
                    }
                    Err(error) => reply(409, json!({"error":error})),
                };
            }
            if route == format!("?capture={}", ticket.id) {
                let plan = self.ticket.take().unwrap().plan;
                return self.start(session, move || plan.capture(&config).map(Outcome::Frame));
            }
        }
        expired()
    }

    fn start(
        &mut self,
        session: &str,
        work: impl FnOnce() -> Result<Outcome> + Send + 'static,
    ) -> Reply {
        self.ticket = None;
        let Ok(worker) = std::thread::Builder::new()
            .name("parcela-inbox".into())
            .spawn(work)
        else {
            return reply(500, json!({"error":FAILED}));
        };
        let id = Uuid::new_v4();
        self.pending = Some(Pending {
            id,
            session: session.to_owned(),
            revision: self.revision,
            started: Instant::now(),
            worker,
        });
        reply(202, json!({"job":id}))
    }

    fn poll(&mut self, route: &str, session: &str) -> Reply {
        let Some(job) = self.pending.as_ref().filter(|j| {
            j.session == session && j.revision == self.revision && route == format!("?job={}", j.id)
        }) else {
            return expired();
        };
        if !job.worker.is_finished() {
            return reply(202, json!({"job":job.id}));
        }
        let job = self.pending.take().unwrap();
        match job.worker.join().unwrap_or(Err(FAILED)) {
            Ok(Outcome::Listing(data)) => reply(200, data),
            Ok(Outcome::Frame(bytes)) => (200, "application/octet-stream", bytes),
            Ok(Outcome::Preview(plan)) => {
                let id = Uuid::new_v4();
                let mut data = plan.summary();
                data["ticket"] = json!(id);
                data["interactive"] = json!(true);
                data["repository"] = json!(self.policy.pin().map(|(slug, _)| slug));
                self.ticket = Some(Ticket {
                    id,
                    session: job.session,
                    issued: Instant::now(),
                    wall: SystemTime::now(),
                    plan,
                });
                reply(200, data)
            }
            Err(message) => reply(409, json!({"error":message})),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Github {
        Host::parse("github: {repository: 'acme/shop#123', reviewers: [45]}")
            .unwrap()
            .github
    }

    fn fixture() -> Value {
        json!({"data":{
            "viewer":{"databaseId":45},
            "repository":{"databaseId":123,"nameWithOwner":"Acme/shop","viewerPermission":"MAINTAIN",
                "pullRequests":{"nodes":[{
                    "number":9,"title":"Test <script>", "author":{"login":"dev"}, "isDraft":false,
                    "baseRefName":"main","baseRefOid":"a".repeat(40), "headRefOid":"b".repeat(40),
                    "headRepository":{"databaseId":123}, "body":"secret"
                }]}
            }
        }})
    }

    #[test]
    fn configuration_requires_pinned_repository_and_absolute_cli() {
        for invalid in [
            "acme/shop",
            "acme/shop#0",
            "acme/../shop#1",
            "https://user:pwd@github.com/acme/shop#12",
            "acme/shop#1?extra",
        ] {
            assert!(Host::default().set("github.repository", invalid).is_err());
        }
        assert!(Host::default().set("github.reviewers", "0").is_err());
        assert!(Host::parse("github: {cli: ./gh}").is_err());
        assert!(Host::parse("github: {token_file: ./token}").is_err());
        assert!(Host::parse("github: {reviewers: [0]}").is_err());
        let mut inbox = Inbox::default();
        for disabled in [
            Github::default(),
            policy(),
            Github {
                reviewers: vec![],
                ..policy()
            },
        ] {
            assert_eq!(inbox.handle("POST", "", "session", disabled).0, 403);
        }
    }

    #[test]
    fn viewer_permission_repository_and_response_must_all_match() {
        for (pointer, value) in [
            ("/data/viewer/databaseId", json!(99)),
            ("/data/repository/viewerPermission", json!("WRITE")),
            ("/data/repository/databaseId", json!(999)),
            ("/data/repository/nameWithOwner", json!("other/repo")),
            (
                "/data/repository/pullRequests/nodes/0/baseRefOid",
                json!("main"),
            ),
            (
                "/data/repository/pullRequests/nodes/0/headRefOid",
                json!("0".repeat(40)),
            ),
        ] {
            let mut reply = fixture();
            *reply.pointer_mut(pointer).unwrap() = value;
            assert!(
                inspect(&policy(), &serde_json::to_vec(&reply).unwrap()).is_err(),
                "{pointer}"
            );
        }
        let mut broken = fixture();
        broken["errors"] = json!(["secret"]);
        assert_eq!(
            inspect(&policy(), &serde_json::to_vec(&broken).unwrap()).unwrap_err(),
            INVALID
        );
    }

    #[test]
    fn draft_fork_and_missing_source_are_labelled_and_no_body_is_returned() {
        for (source, label) in [
            (json!({"databaseId":123}), "same"),
            (json!({"databaseId":99}), "fork"),
            (Value::Null, "missing"),
        ] {
            let mut reply = fixture();
            let pr = &mut reply["data"]["repository"]["pullRequests"]["nodes"][0];
            pr["isDraft"] = json!(true);
            pr["headRepository"] = source;
            let result = inspect(&policy(), &serde_json::to_vec(&reply).unwrap()).unwrap();
            assert_eq!(result["pulls"][0]["source"], label);
            assert_eq!(result["pulls"][0]["draft"], true);
            assert!(!result.to_string().contains("secret"));
        }
    }

    #[test]
    fn credential_is_bounded_private_and_cannot_be_a_classic_token() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("private");
        crate::state::private::directory(&dir).unwrap();
        let path = dir.join("token");
        for bad in [
            "ghp_secret",
            "github_pat_",
            "github_pat_a b",
            "github_pat_a\ngithub_pat_b",
            &format!("github_pat_{}", "a".repeat(1024)),
        ] {
            crate::state::private::write_bytes(&path, bad.as_bytes()).unwrap();
            assert_eq!(token(&path).unwrap_err(), TOKEN_ERROR);
        }
        crate::state::private::write_bytes(&path, b"github_pat_fixture\r\n").unwrap();
        let link = dir.join("link");
        symlink(&path, &link).unwrap();
        assert!(token(&link).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(token(&path).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
        assert_eq!(token(&path).unwrap(), "github_pat_fixture");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(token(&path).is_err());
    }

    #[test]
    fn only_explicit_refresh_can_launch_the_cli_and_results_are_single_use() {
        let temp = tempfile::tempdir().unwrap();
        let bin = temp.path().join("bin");
        crate::state::private::directory(&bin).unwrap();
        let cli = bin.join("gh");
        let marker = bin.join("called");
        let script = format!(
            r#"#!/bin/sh
set -eu
test "$PWD" = /
test "$1 $2 $3 $4" = 'api --hostname github.com graphql'
test "$6" = owner=acme
test "$8" = repo=shop
test -z "${{GITHUB_TOKEN-}}${{PARCELA_CONFIG-}}${{DBUS_SESSION_BUS_ADDRESS-}}"
test "$GH_TOKEN" = github_pat_fixture
test "$HOME" = "$GH_CONFIG_DIR"
case "$(LC_ALL=C ls -ld "$GH_CONFIG_DIR")" in drwx------*) ;; *) exit 6 ;; esac
test ! -e "$HOME/hosts.yml"
case "$*" in *github_pat_*) exit 5 ;; esac
touch "${{0%/*}}/called"
echo 'secret' >&2
echo '{}'
"#,
            fixture()
        );
        crate::state::private::write_executable(&cli, script.as_bytes()).unwrap();
        let credential = bin.join("token");
        let policy = Github {
            cli: Some(cli),
            token_file: Some(credential.clone()),
            ..policy()
        };
        let mut inbox = Inbox::default();
        let get = |inbox: &mut Inbox, sess, route| inbox.handle("GET", route, sess, policy.clone());
        assert_eq!(get(&mut inbox, "owner", "").0, 200);
        assert!(!marker.exists());
        assert_eq!(fetch(&policy).unwrap_err(), TOKEN_ERROR);
        assert!(!marker.exists());
        crate::state::private::write_bytes(&credential, b"github_pat_fixture\n").unwrap();
        let (code, _, body) = inbox.handle("POST", "", "owner", policy.clone());
        assert_eq!(code, 202);
        let job: Value = serde_json::from_slice(&body).unwrap();
        let route = format!("?job={}", job["job"].as_str().unwrap());
        assert_eq!(get(&mut inbox, "other", &route).0, 404);
        let start = Instant::now();
        loop {
            let (code, _, body) = get(&mut inbox, "owner", &route);
            if code != 202 {
                assert_eq!(code, 200);
                assert!(!String::from_utf8_lossy(&body).contains("secret"));
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(marker.exists());
        assert_eq!(get(&mut inbox, "owner", &route).0, 404);
        let (_, _, body) = inbox.handle("POST", "", "owner", policy.clone());
        let job: Value = serde_json::from_slice(&body).unwrap();
        let route = format!("?job={}", job["job"].as_str().unwrap());
        let start = Instant::now();
        while !inbox.pending.as_ref().unwrap().worker.is_finished() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
        let changed = Github {
            reviewers: vec![99.try_into().unwrap()],
            ..policy
        };
        assert_eq!(inbox.handle("GET", &route, "owner", changed).0, 404);
    }
}
