//! Loopback-only GitHub App and installation for the trusted browser tests.
//! Both use the real HTTPS adapters with per-test TLS roots. A browser
//! intercepts GitHub's authorization redirect and echoes its S256 challenge
//! as code=fixture_<challenge> alongside the original state.
#[cfg(feature = "private-ingress")]
mod installed;
mod repository;
mod tests;

use super::{
    authority::{
        GitHubApp, Policy,
        https::fixture::{Seen, Server, json as ok, server},
    },
    installation::Installation,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use repository::Repository;
use rustls::{ServerConnection, StreamOwned, pki_types::PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::Write,
    net::{SocketAddr, TcpStream},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

const CLIENT: &str = "Iv1ReviewFixture";
const SECRET: &str = "disposable";
const EXCHANGE: &str = "POST /login/oauth/access_token HTTP/1.1";
const DENIED: &str = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
const DELETED: &str = "HTTP/1.1 204 No Content\r\n\r\n";
type Reply = (StreamOwned<ServerConnection, TcpStream>, String);

#[derive(Default)]
struct State {
    stopped: bool,
    dismissed: bool,
    changed: bool,
    lost: bool,
    users: BTreeMap<String, String>,
    issued: usize,
    active: BTreeMap<String, &'static str>,
    hold: bool,
    lose_revoke: bool,
    hold_user: Option<Box<dyn Fn() -> bool + Send>>,
    held: Option<Reply>,
}

#[derive(Default)]
pub(crate) struct Provider {
    state: Arc<Mutex<State>>,
    workers: Vec<(SocketAddr, JoinHandle<()>)>,
}

pub(crate) fn provider(control: &str) -> Result<(Policy, GitHubApp, Installation, Provider)> {
    let policy = Policy {
        control: control.into(),
        client_id: CLIENT.into(),
        account: Uuid::from_u128(1),
        repository: 1,
        slug: "acme/shop".into(),
        reviewers: [2].into(),
        authors: [3].into(),
    };
    let (reviewer, user_client) = server()?;
    let (source, installation_client) = server()?;
    let app = GitHubApp::new(&policy, SECRET.into())?.with_fixture(user_client);
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256)?;
    let installation = Installation::new(
        &policy,
        23,
        PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
    )?
    .with_fixture(installation_client);
    let repo = Arc::new(Repository::new());
    let mut provider = Provider::default();
    let control = control.to_owned();
    let data = repo.clone();
    provider.listen(reviewer, move |state, request| {
        state.reviewer(request, &control, &data)
    })?;
    let public = key.public_key_raw().to_vec();
    provider.listen(source, move |state, request| {
        state.installation(request, &public, &repo)
    })?;
    Ok((policy, app, installation, provider))
}

fn respond((mut io, response): Reply) {
    // A test can cancel the request while its response is being held.
    let _ = io.write_all(response.as_bytes()).and_then(|_| io.flush());
}

impl Provider {
    fn listen(
        &mut self,
        server: Server,
        answer: impl Fn(&mut State, &Seen) -> Result<String> + Send + 'static,
    ) -> Result<()> {
        let addr = server.listener.local_addr()?;
        let shared = self.state.clone();
        let worker = thread::spawn(move || {
            loop {
                let request = server.receive();
                let mut state = shared.lock().unwrap();
                if state.stopped {
                    break;
                }
                let Ok((request, stream)) = request else {
                    continue;
                };
                let result = answer(&mut state, &request);
                // Park only the reply. In particular, the client must still be
                // able to DELETE its contents token while this read is stalled.
                if state.held.is_none()
                    && ((state.hold && request.line.starts_with("GET /repos/acme/shop/git/"))
                        || (request.line == "GET /user HTTP/1.1"
                            && state.hold_user.as_ref().is_some_and(|hold| hold())))
                    && let Ok(reply) = result
                {
                    state.held = Some((stream, reply));
                    continue;
                }
                drop(state);
                respond((stream, result.unwrap_or_else(|_| DENIED.into())));
            }
        });
        self.workers.push((addr, worker));
        Ok(())
    }

    pub(crate) fn dismiss(&self) {
        self.state.lock().unwrap().dismissed = true;
    }
    pub(crate) fn change_head(&self) {
        self.state.lock().unwrap().changed = true;
    }
    pub(crate) fn lose_access(&self) {
        self.state.lock().unwrap().lost = true;
    }

    #[cfg(feature = "private-ingress")]
    pub(crate) fn lose_revocation_reply(&self) {
        self.state.lock().unwrap().lose_revoke = true;
    }

    #[cfg(feature = "private-ingress")]
    pub(crate) fn hold_user(&self) {
        self.state.lock().unwrap().hold_user = Some(Box::new(|| true));
    }

    #[cfg(feature = "private-ingress")]
    pub(crate) fn hold_boot_check(&self, budget: super::budget::Budget, running: bool) {
        self.state.lock().unwrap().hold_user = Some(Box::new(move || {
            budget.pending().unwrap().is_some_and(|p| match p.phase {
                super::budget::Phase::Running { .. } => running,
                super::budget::Phase::Reserved => !running,
                _ => false,
            })
        }));
    }

    pub(crate) fn hold_contents(&self, hold: bool) {
        let mut state = self.state.lock().unwrap();
        state.hold = hold;
        state.hold_user = None;
        if !hold && let Some(reply) = state.held.take() {
            drop(state);
            respond(reply);
        }
    }

    pub(crate) fn holding(&self) -> bool {
        self.state.lock().unwrap().held.is_some()
    }

    /// Installation tokens issued and revoked, including inbox refreshes.
    pub(crate) fn counts(&self) -> (usize, usize) {
        self.state.lock().unwrap().counts()
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        self.state.lock().unwrap().stopped = true;
        for (addr, task) in self.workers.drain(..) {
            drop(TcpStream::connect(addr)); // Wake a pending accept.
            let _ = task.join();
        }
    }
}

fn host(request: &Seen, expected: &str) -> bool {
    request.sni == expected
        && request
            .headers
            .get("host")
            .is_some_and(|host| host == expected)
}

fn bearer(request: &Seen) -> Result<&str> {
    ensure!(host(request, "api.github.com"));
    request
        .headers
        .get("authorization")
        .context("missing bearer")?
        .to_str()?
        .strip_prefix("Bearer ")
        .context("missing bearer")
}

fn repo() -> Value {
    json!({"id":1,"full_name":"acme/shop","private":true,"visibility":"private","default_branch":"main"})
}

impl State {
    fn counts(&self) -> (usize, usize) {
        (self.issued, self.issued - self.active.len())
    }

    fn pull(&self, data: &Repository) -> Value {
        json!({
            "id":100,"number":42,"title":"Review the <shop> & its cart","state":"open","draft":false,"user":{"id":3},
            "head":{"ref":"feature","sha":data.heads[usize::from(self.changed)],"repo":repo()},
            "base":{"ref":"main","sha":data.base,"repo":repo()}
        })
    }

    fn reviewer(&mut self, request: &Seen, control: &str, data: &Repository) -> Result<String> {
        if request.line == EXCHANGE {
            ensure!(host(request, "github.com") && !request.headers.contains_key("authorization"));
            let (code, verifier) = std::str::from_utf8(&request.body)?
                .strip_prefix(&format!(
                    "client_id={CLIENT}&client_secret={SECRET}&code=fixture_"
                ))
                .and_then(|s| {
                    s.strip_suffix(&format!(
                        "&redirect_uri=https%3A%2F%2F{control}%2Fgithub%2Fcallback&repository_id=1"
                    ))
                })
                .and_then(|s| s.split_once("&code_verifier="))
                .context("invalid test grant")?;
            ensure!(
                code == URL_SAFE_NO_PAD.encode(Sha256::digest(verifier))
                    && !self.users.values().any(|used| used == code)
            );
            let token = format!("ghu_{}", Uuid::new_v4().simple());
            self.users.insert(token.clone(), code.to_owned());
            return Ok(ok(
                &json!({"access_token":token,"token_type":"bearer","scope":""}).to_string(),
            ));
        }
        ensure!(self.users.contains_key(bearer(request)?) && request.body.is_empty());
        let actor = json!({"id":2,"login":"reviewer"});
        let body = match request.line.as_str() {
            "GET /user HTTP/1.1" => actor,
            "GET /repos/acme/shop HTTP/1.1" => repo(),
            "GET /repos/acme/shop/collaborators/reviewer/permission HTTP/1.1" => {
                json!({"permission":"write","role_name":if self.lost {"write"} else {"maintain"},"user":actor})
            }
            "GET /repos/acme/shop/pulls/42 HTTP/1.1" => self.pull(data),
            "GET /repos/acme/shop/pulls/42/reviews?per_page=100 HTTP/1.1" => json!([{
                "id":if self.changed {73} else {72},"user":actor,
                "state":if self.dismissed {"DISMISSED"} else {"APPROVED"},
                "commit_id":data.heads[usize::from(self.changed)],"submitted_at":"2026-12-01T00:00:00Z",
                "pull_request_url":"https://api.github.com/repos/acme/shop/pulls/42"
            }]),
            _ => anyhow::bail!("unexpected test user request"),
        };
        Ok(ok(&body.to_string()))
    }

    fn installation(&mut self, request: &Seen, public: &[u8], data: &Repository) -> Result<String> {
        let token = bearer(request)?;
        if request.line == "POST /app/installations/23/access_tokens HTTP/1.1" {
            let (payload, signature) = token.rsplit_once('.').context("missing signature")?;
            webpki::aws_lc_rs::RSA_PKCS1_2048_8192_SHA256
                .verify_signature(
                    public,
                    payload.as_bytes(),
                    &URL_SAFE_NO_PAD.decode(signature)?,
                )
                .map_err(|_| anyhow::anyhow!("invalid test signature"))?;
            let (header, claims) = payload.split_once('.').context("missing claims")?;
            ensure!(
                serde_json::from_slice::<Value>(&URL_SAFE_NO_PAD.decode(header)?)?
                    == json!({"alg":"RS256","typ":"JWT"})
            );
            let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims)?)?;
            ensure!(
                claims["iss"] == CLIENT
                    && claims["exp"]
                        .as_i64()
                        .is_some_and(|expiry| expiry > OffsetDateTime::now_utc().unix_timestamp())
            );
            let grant: Value = serde_json::from_slice(&request.body)?;
            let purpose = ["contents", "pull_requests"]
                .into_iter()
                .find(|name| grant == json!({"repository_ids":[1],"permissions":{(*name):"read"}}))
                .context("wrong test grant scope")?;
            self.issued += 1;
            let handle = format!("ghs_{}", Uuid::new_v4().simple());
            self.active.insert(handle.clone(), purpose);
            let expires =
                (OffsetDateTime::now_utc() + Duration::from_secs(3600)).format(&Rfc3339)?;
            let reply = json!({
                "token":handle, "expires_at":expires, "repositories":[repo()], "repository_selection":"selected",
                "permissions":{"metadata":"read",(purpose):"read"}
            });
            return Ok(ok(&reply.to_string()).replacen("200 OK", "201 Created", 1));
        }
        ensure!(request.body.is_empty());
        let purpose = self.active.get(token).context("unissued test token")?;
        match request.line.as_str() {
            "DELETE /installation/token HTTP/1.1" => {
                self.active.remove(token);
                if std::mem::take(&mut self.lose_revoke) {
                    return Ok(DENIED.into());
                }
                Ok(DELETED.into())
            }
            "GET /repos/acme/shop HTTP/1.1" => Ok(ok(&repo().to_string())),
            "GET /repos/acme/shop/pulls?state=open&per_page=100 HTTP/1.1"
                if *purpose == "pull_requests" =>
            {
                Ok(ok(&json!([self.pull(data)]).to_string()))
            }
            line if *purpose == "contents" => {
                let object = line
                    .strip_prefix("GET /repos/acme/shop/git/")
                    .and_then(|s| s.strip_suffix(" HTTP/1.1"))
                    .and_then(|path| data.object(path))
                    .context("unexpected test object")?;
                Ok(ok(&object.to_string()))
            }
            _ => anyhow::bail!("unexpected test installation request"),
        }
    }
}
