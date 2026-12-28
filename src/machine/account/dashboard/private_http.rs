//! The edge owns every document and HTTP header on the shared device
//! origin. Account replies carry typed data only. No end user controls
//! forwarding, the selected account or an arbitrary response cookie.
use super::{JSON, Reply, allowed, asset, failure, reply, unique};
use crate::{
    ingress::Channel,
    machine::control::{
        PairingClaim, Post, Reply as Outcome, Request as Action, pairing_code_claim,
        pairing_link_claim,
    },
};
use http_body_util::{BodyExt, Limited};
use hyper::{
    HeaderMap, Method, Request, StatusCode, Version,
    body::Incoming,
    header,
    server::conn::{http1, http2},
    service::service_fn,
};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use parcela_browser::COOKIE;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{convert::Infallible, time::Duration};
use tokio::time::timeout;
use uuid::Uuid;

const SESSION: &str = "__Host-parcela-dashboard";
type Credential = Option<String>;

fn token(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|c| c.is_ascii_hexdigit())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pairing {
    link: Option<Uuid>,
    code: Option<String>,
}

fn register(body: &str) -> Option<Action> {
    let Pairing { link, code } = serde_json::from_str(body).ok()?;
    let claim = match (link, code) {
        (Some(token), None) if !token.is_nil() => PairingClaim::Link(pairing_link_claim(token)),
        (None, Some(code)) => PairingClaim::Code(pairing_code_claim(&code)?),
        _ => return None,
    };
    Some(Action::Register { claim })
}

fn cookies(headers: &HeaderMap) -> Option<(Credential, Credential)> {
    let (mut session, mut challenge) = (None, None);
    for header in headers.get_all(header::COOKIE) {
        for pair in header.to_str().ok()?.split(';') {
            let (name, value) = pair.trim().split_once('=')?;
            let slot = match name {
                SESSION => &mut session,
                COOKIE => &mut challenge,
                _ => continue,
            };
            if slot.is_some() || !token(value) {
                return None;
            }
            *slot = Some(value.to_owned());
        }
    }
    Some((session, challenge))
}

fn cookie(mut response: Reply, name: &str, value: &str, ttl: u32) -> Reply {
    let field = format!("{name}={value}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age={ttl}");
    let mut value = header::HeaderValue::from_str(&field).expect("validated credential");
    value.set_sensitive(true);
    response.headers_mut().append(header::SET_COOKIE, value);
    response
}

fn denied() -> Reply {
    failure(StatusCode::FORBIDDEN, "not allowed")
}
fn expired() -> Reply {
    failure(StatusCode::UNAUTHORIZED, "sign in again")
}

fn answer(result: Outcome) -> Reply {
    let ok = |data: Value| reply(StatusCode::OK, JSON, data.to_string());
    match result {
        Outcome::Denied => expired(),
        Outcome::Failure => failure(
            StatusCode::CONFLICT,
            "Check the latest state and review your action again.",
        ),
        Outcome::SignedOut => cookie(ok(json!({"ok":true})), SESSION, "", 0),
        Outcome::Challenge {
            options,
            cookie: field,
        } => {
            let Some(secret) = field
                .strip_prefix(COOKIE)
                .and_then(|s| s.strip_prefix('='))
                .and_then(|s| s.split(';').next())
                .filter(|value| token(value))
            else {
                return denied();
            };
            cookie(ok(options), COOKIE, secret, 120)
        }
        Outcome::Compare(code) => cookie(ok(json!({"code":code})), COOKIE, "", 0),
        Outcome::LinkAccepted => cookie(ok(json!({"accepted":true})), COOKIE, "", 0),
        Outcome::Session(secret) if token(&secret) => cookie(
            cookie(ok(json!({"ok":true})), SESSION, &secret, 8 * 3600),
            COOKIE,
            "",
            0,
        ),
        Outcome::Data(value) => ok(value),
        _ => denied(),
    }
}

fn authority<T>(request: &Request<T>, fqdn: &str) -> bool {
    let uri = request.uri();
    let headers = request.headers();
    if uri.query().is_some()
        || headers.contains_key(header::UPGRADE)
        || headers.contains_key(header::EXPECT)
        || headers.contains_key(header::CONTENT_ENCODING)
    {
        return false;
    }
    let valid = |host: &str| host == fqdn || host.strip_suffix(":443") == Some(fqdn);
    let host = unique(headers, "host").is_some_and(valid);
    match request.version() {
        Version::HTTP_11 => host && uri.authority().is_none() && uri.scheme().is_none(),
        Version::HTTP_2 => {
            uri.scheme_str() == Some("https")
                && uri.authority().is_some_and(|a| valid(a.as_str()))
                && (!headers.contains_key("host") || host)
        }
        _ => false,
    }
}

fn page(path: &str, headers: &HeaderMap, login: bool) -> Option<Reply> {
    match path {
        "/" | "/sign-in" => {
            if !matches!(
                unique(headers, "sec-fetch-site"),
                Some("none" | "same-origin")
            ) {
                return asset("/", headers);
            }
            let body = if login || path == "/sign-in" {
                include_str!("device.html").to_string()
            } else {
                // Never add the local fragment login bootstrap to this document.
                include_str!("index.html").replacen("<html ", "<html data-device ", 1)
            };
            Some(reply(StatusCode::OK, "text/html; charset=utf-8", body))
        }
        "/device.js" => Some(reply(
            StatusCode::OK,
            "text/javascript; charset=utf-8",
            include_str!("device.js"),
        )),
        _ => asset(path, headers),
    }
}

async fn handle<F, R>(request: Request<Incoming>, host: &str, dispatch: &F) -> Reply
where
    F: Fn(Action) -> R,
    R: Future<Output = Outcome>,
{
    if !authority(&request, host) {
        return denied();
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let path = parts.uri.path();
    let Some((session, challenge)) = cookies(headers) else {
        return denied();
    };
    if parts.method == Method::GET
        && let Some(response) = page(path, headers, session.is_none())
    {
        return response;
    }
    if !path.starts_with("/api/")
        || path.len() > 256
        || path == "/api/login"
        || !allowed(headers, &parts.method, &format!("https://{host}"))
    {
        return denied();
    }
    let post = if parts.method == Method::POST {
        let Some(csrf) = unique(headers, "x-csrf-token").filter(|v| v.len() <= 96) else {
            return denied();
        };
        let Ok(Ok(bytes)) = timeout(
            Duration::from_secs(5),
            Limited::new(body, 64 * 1024).collect(),
        )
        .await
        else {
            return failure(StatusCode::PAYLOAD_TOO_LARGE, "expected a small JSON body");
        };
        let bytes = bytes.to_bytes();
        let Ok(body) = std::str::from_utf8(&bytes) else {
            return denied();
        };
        Some(Post {
            csrf: csrf.into(),
            body: body.into(),
        })
    } else {
        None
    };
    let request = if let Some(step) = path.strip_prefix("/api/device/") {
        let Some(Post { csrf, body }) = post else {
            return denied();
        };
        if csrf != "device" {
            return denied();
        }
        match (step, challenge) {
            ("register", _) => match register(&body) {
                Some(action) => action,
                None => return denied(),
            },
            ("login", _) if body == "{}" => Action::Login,
            ("prove", Some(cookie)) => Action::Prove { cookie, body },
            ("assert", Some(cookie)) => Action::Assert { cookie, body },
            _ => return denied(),
        }
    } else {
        let Some(session) = session else {
            return expired();
        };
        Action::Manage {
            session,
            path: path.to_owned(),
            post,
        }
    };
    answer(dispatch(request).await)
}

pub async fn serve<F, R>(stream: Channel, h2: bool, host: String, dispatch: F)
where
    F: Fn(Action) -> R + Send + Sync + 'static,
    R: Future<Output = Outcome> + Send + 'static,
{
    let dispatch = std::sync::Arc::new(dispatch);
    let handler = service_fn(move |request| {
        let host = host.clone();
        let dispatch = dispatch.clone();
        async move { Ok::<_, Infallible>(handle(request, &host, dispatch.as_ref()).await) }
    });
    if h2 {
        let _ = http2::Builder::new(TokioExecutor::new())
            .max_concurrent_streams(8)
            .max_header_list_size(32 * 1024)
            .max_send_buf_size(64 * 1024)
            .serve_connection(TokioIo::new(stream), handler)
            .await;
    } else {
        let _ = http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(Duration::from_secs(5))
            .keep_alive(false)
            .max_headers(80)
            .max_buf_size(32 * 1024)
            .serve_connection(TokioIo::new(stream), handler)
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h2_and_h1_authorities_cannot_cross_device_and_app_origins() {
        let name = "parcela-ab.cd.ts.net";
        let host = |name: &str| Request::builder().header("host", name);
        assert!(authority(&host(name).uri("/").body(()).unwrap(), name));
        assert!(!authority(
            &host(name).header("host", name).body(()).unwrap(),
            name
        ));
        for (uri, header, ok) in [
            ("https://parcela-ab.cd.ts.net/", name, true),
            ("https://parcela-ab.cd.ts.net:443/", name, true),
            ("https://parcela-ab.cd.ts.net:444/", name, false),
            ("https://review.example/", name, false),
            ("https://parcela-ab.cd.ts.net/", "wrong", false),
            ("http://parcela-ab.cd.ts.net/", name, false),
            ("https://parcela-ab.cd.ts.net/?account=42", name, false),
            ("https://user@parcela-ab.cd.ts.net/", name, false),
        ] {
            let request = host(header)
                .version(Version::HTTP_2)
                .uri(uri)
                .body(())
                .unwrap();
            assert_eq!(authority(&request, name), ok);
        }
    }

    #[test]
    fn registration_requires_one_claim_and_passes_only_its_digest() {
        let token = Uuid::new_v4();
        assert!(register("{}").is_none());
        assert!(
            register(&json!({ "code": "BCDF-GHJK", "account": "other" }).to_string()).is_none()
        );
        assert!(register(&json!({ "link": Uuid::nil() }).to_string()).is_none());
        assert!(register(&json!({ "code": "BCDF-GHJK", "link": token }).to_string()).is_none());
        assert!(register(&json!({ "code": "0123-4567" }).to_string()).is_none());
        assert!(matches!(
            register(&json!({ "link": token.simple().to_string() }).to_string()),
            Some(Action::Register { claim: PairingClaim::Link(claim) }) if claim == pairing_link_claim(token)
        ));
        assert!(matches!(
            register(&json!({ "code": "bcdf-ghjk" }).to_string()),
            Some(Action::Register { claim: PairingClaim::Code(claim) }) if Some(claim) == pairing_code_claim("BCDFGHJK")
        ));
    }

    #[test]
    fn challenge_cookie_cannot_select_a_domain_or_overwrite_another_credential() {
        let token = "c".repeat(64);
        let malicious = format!("{COOKIE}={token}; Domain=cd.ts.net; Path=/other");
        let mut headers = HeaderMap::new();
        let unknown = format!("__Host-parcela-session={token}");
        headers.append(header::COOKIE, unknown.parse().unwrap());
        assert_eq!(cookies(&headers), Some((None, None)));
        let pair = format!("{SESSION}={token}");
        headers.append(header::COOKIE, pair.parse().unwrap());
        headers.append(header::COOKIE, pair.parse().unwrap());
        assert!(cookies(&headers).is_none());
        let response = answer(Outcome::Challenge {
            options: json!({}),
            cookie: malicious,
        });
        assert_eq!(
            response.headers()["set-cookie"],
            format!("{COOKIE}={token}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age=120")
        );
        assert_eq!(
            answer(Outcome::Session("abc\r\n".into())).status(),
            StatusCode::FORBIDDEN
        );
    }
}
