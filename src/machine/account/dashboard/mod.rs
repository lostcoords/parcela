//! The packaged, same-origin management UI is the only HTTP authority for
//! local control. The authenticated channel has already selected the account.
mod actions;
mod browser;
mod confirmation;
#[cfg(test)]
mod fixture;
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
pub(in crate::machine) mod private_http;
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
pub(in crate::machine) mod remote;
mod retirement;
mod worktree;
use super::{Agent, ipc, policy};
pub(super) use actions::Preferences;
use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD};
pub(super) use browser::Browser;
pub(super) use confirmation::Stamp;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{convert::Infallible, sync::Arc, time::Duration};
use tokio::{net::UnixStream, time::timeout};

type Reply = Response<Full<Bytes>>;
const JSON: &str = "application/json";
// Run synchronously before the preloadable UI. The ticket never leaves the
// initial document except in a same-origin POST body.
const BOOTSTRAP: &str = "(()=>{const ticket=location.hash.startsWith('#login=')?location.hash.slice(7):null;history.replaceState(null,'','/');window.parcelaTicket=ticket})()";

pub(super) async fn connection(agent: Arc<Agent>, stream: UnixStream) -> Result<()> {
    let service = service_fn(move |request| {
        let agent = agent.clone();
        async move { Ok::<_, Infallible>(serve(agent, request).await) }
    });
    http1::Builder::new()
        .keep_alive(false)
        .max_headers(80)
        .max_buf_size(32 * 1024)
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(4))
        .serve_connection(TokioIo::new(stream), service)
        .await?;
    Ok(())
}

fn unique<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn reply(status: StatusCode, mime: &str, body: impl Into<Bytes>) -> Reply {
    let hash = STANDARD.encode(Sha256::digest(BOOTSTRAP.as_bytes()));
    Response::builder().status(status)
        .header(header::CONTENT_TYPE,mime)
        .header(header::CACHE_CONTROL,"no-store")
        .header("x-content-type-options","nosniff")
        .header("referrer-policy","no-referrer")
        .header("cross-origin-opener-policy","same-origin")
        .header("cross-origin-resource-policy","same-origin")
        .header("x-frame-options","DENY")
        .header("content-security-policy",format!("default-src 'none'; script-src 'self' 'sha256-{hash}'; style-src 'self'; font-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; worker-src 'none'"))
        .body(Full::new(body.into())).expect("fixed dashboard headers")
}

fn asset(path: &str, headers: &HeaderMap) -> Option<Reply> {
    // A Strict cookie is absent on cross-site navigation, but would be sent
    // by a loaded app.js on its first state request. Serve no subresources
    // until the owner chooses to continue in the isolated dashboard tab.
    if path == "/"
        && !matches!(
            unique(headers, "sec-fetch-site"),
            Some("none" | "same-origin")
        )
    {
        let mut page = reply(
            StatusCode::OK,
            "text/html; charset=utf-8",
            r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="color-scheme" content="light"><link rel="icon" href="data:,"><title>Open Parcela</title><main><h1>Open Parcela</h1><p>You followed a link from outside the dashboard.</p><p><a href="/" rel="noreferrer">Continue to your dashboard</a></p><p>Check the address before continuing.</p></main></html>"#,
        );
        page.headers_mut().insert("content-security-policy",header::HeaderValue::from_static(
            "default-src 'none'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ));
        return Some(page);
    }
    let (mime, body) = match path {
        "/" => (
            "text/html; charset=utf-8",
            Bytes::from(include_str!("index.html").replacen(
                "<!-- bootstrap -->",
                &format!("<script>{BOOTSTRAP}</script>"),
                1,
            )),
        ),
        "/style.css" => (
            "text/css; charset=utf-8",
            Bytes::from_static(
                concat!(
                    include_str!("ui/controls.css"),
                    "\n",
                    include_str!("style.css")
                )
                .as_bytes(),
            ),
        ),
        "/geist.woff2" => (
            "font/woff2",
            Bytes::from_static(include_bytes!("ui/geist.woff2")),
        ),
        "/plex.woff2" => (
            "font/woff2",
            Bytes::from_static(include_bytes!("ui/plex.woff2")),
        ),
        "/notices.txt" => (
            "text/plain; charset=utf-8",
            Bytes::from_static(include_bytes!("ui/NOTICES.txt")),
        ),
        "/app.js" => (
            "text/javascript; charset=utf-8",
            Bytes::from_static(include_bytes!("app.js")),
        ),
        "/icon.svg" => (
            "image/svg+xml",
            Bytes::from_static(include_bytes!("icon.svg")),
        ),
        _ => return None,
    };
    Some(reply(StatusCode::OK, mime, body))
}

fn answer(result: Result<Value>) -> Reply {
    match result {
        Ok(value) => reply(StatusCode::OK, JSON, value.to_string()),
        Err(error) => failure(StatusCode::CONFLICT, &format!("{error:#}")),
    }
}

fn failure(code: StatusCode, message: &str) -> Reply {
    reply(code, JSON, json!({"error":message}).to_string())
}

fn set_cookie(cookie: String) -> Reply {
    let mut response = answer(Ok(json!({"ok":true})));
    let mut value: hyper::header::HeaderValue = cookie.parse().expect("validated cookie");
    value.set_sensitive(true);
    response.headers_mut().insert(header::SET_COOKIE, value);
    response
}

fn allowed(headers: &HeaderMap, method: &Method, origin: &str) -> bool {
    unique(headers, "sec-fetch-site") == Some("same-origin")
        && (method == Method::GET
            && (!headers.contains_key("origin") || unique(headers, "origin") == Some(origin))
            || method == Method::POST
                && unique(headers, "origin") == Some(origin)
                && unique(headers, "content-type") == Some(JSON)
                && unique(headers, "x-csrf-token").is_some())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    ticket: String,
}

async fn serve(agent: Arc<Agent>, request: Request<Incoming>) -> Reply {
    let denied = || failure(StatusCode::FORBIDDEN, "not allowed");
    let unauthenticated = || failure(StatusCode::UNAUTHORIZED, "sign in again");
    let (parts, body) = request.into_parts();
    let Some(origin) = agent.origin() else {
        return denied();
    };
    let path = parts.uri.path();
    let headers = &parts.headers;
    // A bookmark with the main port still opens the dashboard after 443 is
    // turned on. There is one origin, so one session.
    if parts.method == Method::GET
        && path == "/"
        && agent
            .main_port_origin()
            .is_some_and(|main| unique(headers, "host") == main.strip_prefix("https://"))
    {
        let mut moved = reply(StatusCode::SEE_OTHER, "text/plain", "");
        moved.headers_mut().insert(
            header::LOCATION,
            format!("{origin}/").parse().expect("dashboard origin"),
        );
        return moved;
    }
    if unique(headers, "host") != origin.strip_prefix("https://")
        || parts.uri.authority().is_some()
        || parts.uri.query().is_some()
        || headers.contains_key("upgrade")
    {
        return denied();
    }
    if parts.method == Method::GET
        && let Some(response) = asset(path, headers)
    {
        return response;
    }
    if !path.starts_with("/api/") || !allowed(headers, &parts.method, &origin) {
        return denied();
    }
    let previous = browser::cookie(headers);
    let post = parts.method == Method::POST;
    let bytes = if post {
        let Ok(Ok(payload)) = timeout(
            Duration::from_secs(4),
            Limited::new(body, 16 * 1024).collect(),
        )
        .await
        else {
            return failure(StatusCode::PAYLOAD_TOO_LARGE, "expected a small JSON body");
        };
        payload.to_bytes()
    } else {
        Bytes::new()
    };
    let Ok(now) = ipc::stamp() else {
        return denied();
    };
    let action = unique(headers, "x-csrf-token");
    if path == "/api/login" && post {
        if action != Some("login") {
            return denied();
        }
        let Ok(login) = serde_json::from_slice::<Login>(&bytes) else {
            return denied();
        };
        return match agent
            .browser
            .exchange(now, &login.ticket, previous.as_deref())
        {
            Some(cookie) => set_cookie(cookie),
            None => unauthenticated(),
        };
    }
    let Some(id) = previous else {
        return unauthenticated();
    };
    let Some(csrf) = agent.browser.csrf(now, &id) else {
        return unauthenticated();
    };
    let path = path.to_owned();
    if !post {
        return answer(agent.read(path, csrf).await);
    }
    if action != Some(csrf.as_str()) {
        return denied();
    }
    if path == "/api/logout" {
        if serde_json::from_slice::<Value>(&bytes).ok() != Some(json!({})) {
            return denied();
        }
        return set_cookie(agent.browser.logout(&id));
    }
    // A navigation may interrupt the response. The session must still
    // be live when a queued operation reaches its commit point.
    match tokio::spawn(async move { agent.act(&path, &bytes, browser::Session::Local(id)).await })
        .await
    {
        Ok(result) => answer(result),
        Err(_) => failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "action interrupted, check status",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn outside_links_never_load_the_signed_in_client() {
        let mut headers = HeaderMap::new();
        for site in [None, Some("cross-site"), Some("same-site"), Some("unknown")] {
            if let Some(site) = site {
                headers.insert("sec-fetch-site", site.parse().unwrap());
            }
            let response = asset("/", &headers).unwrap();
            assert_eq!(
                response.headers()["cross-origin-opener-policy"],
                "same-origin"
            );
            assert_eq!(response.headers()["cache-control"], "no-store");
            assert!(!response.headers().contains_key("set-cookie"));
            let body = response.into_body().collect().await.unwrap().to_bytes();
            let body = std::str::from_utf8(&body).unwrap();
            assert!(body.contains("Continue to your dashboard"));
            assert!(!body.contains("<script") && !body.contains("app.js"));
        }
        headers.insert("sec-fetch-site", "none".parse().unwrap());
        headers.append("sec-fetch-site", "same-origin".parse().unwrap());
        assert!(unique(&headers, "sec-fetch-site").is_none());
    }

    #[test]
    fn actions_require_exact_browser_provenance_and_one_header() {
        let mut headers = HeaderMap::new();
        let origin = "https://one.localhost:1443";
        headers.insert("content-type", JSON.parse().unwrap());
        headers.insert("x-csrf-token", "login".parse().unwrap());
        headers.insert("origin", origin.parse().unwrap());
        assert!(!allowed(&headers, &Method::POST, origin));
        for site in ["cross-site", "same-site", "none"] {
            headers.insert("sec-fetch-site", site.parse().unwrap());
            assert!(!allowed(&headers, &Method::POST, origin));
            assert!(!allowed(&headers, &Method::GET, origin));
        }
        headers.insert("sec-fetch-site", "same-origin".parse().unwrap());
        assert!(allowed(&headers, &Method::POST, origin));
        assert!(!allowed(&headers, &Method::POST, "https://one.localhost"));
        assert!(!allowed(&headers, &Method::PUT, origin));
        headers.append("x-csrf-token", "login".parse().unwrap());
        assert!(!allowed(&headers, &Method::POST, origin));
        headers.append("origin", origin.parse().unwrap());
        assert!(!allowed(&headers, &Method::GET, origin));
    }
}
