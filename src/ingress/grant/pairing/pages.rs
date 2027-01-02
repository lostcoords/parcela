//! Script-free, top-level forms. The visitor never navigates to an owner
//! control origin. Neither the original app URL nor a cookie enters HTML.
use super::{COOKIE, ENTER, OFFER, REQUEST};
use crate::ingress::{
    forward::{Payload, Reply, empty},
    policy,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use http_body_util::{BodyExt, Full};
use hyper::{
    Method, Request, StatusCode,
    body::{Body, Bytes},
    header::{self, HeaderValue},
};
use sha2::{Digest, Sha256};
use std::{sync::LazyLock, time::Duration};

fn exact(req: &Request<Payload>, key: &'static str, expected: &str) -> bool {
    let mut values = req.headers().get_all(key).iter();
    values.next().is_some_and(|v| v == expected) && values.next().is_none()
}

pub(super) fn navigation(req: &Request<Payload>) -> bool {
    exact(req, "sec-fetch-mode", "navigate")
        && exact(req, "sec-fetch-dest", "document")
        && !policy::websocket(req)
        && !req.headers().contains_key(header::EXPECT)
        && !req.headers().contains_key(header::TRANSFER_ENCODING)
        && req.body().is_end_stream()
}

pub(super) fn same_origin_form(req: &Request<Payload>, origin: &str) -> bool {
    req.method() == Method::POST
        && req.uri().query().is_none()
        && exact(req, "origin", origin)
        && exact(req, "sec-fetch-site", "same-origin")
        && exact(req, "sec-fetch-user", "?1")
        && exact(req, "content-type", "application/x-www-form-urlencoded")
}

const STYLE: &str = include_str!("visitor.css");

static CSP: LazyLock<HeaderValue> = LazyLock::new(|| {
    let style = STANDARD.encode(Sha256::digest(STYLE.as_bytes()));
    HeaderValue::from_str(&format!(
        "default-src 'none'; style-src 'sha256-{style}'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
    )).expect("static visitor policy")
});

fn page(status: StatusCode, title: &str, description: &str, path: &str, action: &str) -> Reply {
    let method = if path == "/" { "get" } else { "post" };
    let html = format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title} · Parcela</title><style>{STYLE}</style>
<main><header><span aria-hidden="true"></span>Parcela</header>
<h1>{title}</h1>{description}
<form method="{method}" action="{path}"><button>{action}</button></form>
<footer>Access is limited to this app and browser.</footer></main></html>"#
    );
    let mut response = empty(status);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert("content-security-policy", CSP.clone());
    headers.insert("referrer-policy", HeaderValue::from_static("strict-origin"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    headers.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    *response.body_mut() = Full::new(Bytes::from(html))
        .map_err(|never| match never {})
        .boxed_unsync();
    response
}

// An app on its own domain is another site to the dashboard. Lax lets a link
// from there arrive signed in, and still keeps out requests other sites make.
fn set(response: &mut Reply, name: &str, value: &str, ttl: u64) {
    let field = format!("{name}={value}; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age={ttl}");
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&field).expect("generated cookie"),
    );
}

const CERTIFICATE: &str = "/_parcela/certificate";
const DOWNLOAD: &str = "/_parcela/ca.crt";

pub(super) fn certificate(
    req: &Request<Payload>,
    anchor: &crate::ingress::issuer::Anchor,
) -> Option<Reply> {
    let path = req.uri().path();
    if !matches!(path, CERTIFICATE | DOWNLOAD) {
        return None;
    }
    if req.uri().query().is_some()
        || !matches!(*req.method(), Method::GET | Method::HEAD)
        || policy::websocket(req)
        || !req.body().is_end_stream()
        || req.headers().contains_key(header::TRANSFER_ENCODING)
    {
        return Some(empty(StatusCode::BAD_REQUEST));
    }
    let (mime, content) = if path == DOWNLOAD {
        (
            "application/x-x509-ca-cert",
            Bytes::copy_from_slice(anchor.certificate().as_ref()),
        )
    } else {
        (
            "text/html; charset=utf-8",
            Bytes::from(format!(
                r#"<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1"><title>Verify the certificate · Parcela</title>
<main><h1>Verify the installation certificate</h1>
<p>Ask the owner to send the SHA-256 fingerprint shown by Parcela over a separate, trusted channel.</p>
<p><a href="{DOWNLOAD}" download>Download the public root certificate</a></p>
<p>Check the downloaded certificate on your device before trusting it. Compare the complete fingerprint with the one the owner sent. This page alone cannot establish trust.</p>
<p>SHA-256 <code>{}</code></p>
<p>Adding a root certificate allows it to authenticate sites on your device. If you cannot verify it, stop. Browser approval is a separate step.</p></main></html>"#,
                anchor.fingerprint()
            )),
        )
    };
    let mut response = empty(StatusCode::OK);
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(header::CONTENT_LENGTH, content.len().into());
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    );
    if path == DOWNLOAD {
        headers.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment; filename=parcela-ca.crt"),
        );
    }
    if req.method() == Method::GET {
        *response.body_mut() = Full::new(content)
            .map_err(|never| match never {})
            .boxed_unsync();
    }
    Some(response)
}

pub(super) fn offer(secret: Option<&str>, lan: bool) -> Reply {
    let mut response = page(
        StatusCode::FORBIDDEN,
        "This app is private",
        if lan {
            r#"<p>Ask the owner to approve this browser. Compare the code with them over a trusted channel.</p><p><a href="/_parcela/certificate">Verify the installation certificate</a></p>"#
        } else {
            "<p>Ask the owner to approve this browser. They’ll see the app, your network identity and a short code to compare with you.</p>"
        },
        REQUEST,
        "Request access",
    );
    if let Some(secret) = secret {
        set(&mut response, OFFER, secret, 7 * 60);
    }
    response
}

pub(super) fn waiting(code: &str) -> Reply {
    page(
        StatusCode::ACCEPTED,
        "Compare your code",
        &format!(
            "<p>Tell the owner this code over a channel you trust. Once they approve this browser, open the app.</p><output>{code}</output><p>Complete this step within five minutes, while the app is shared.</p>"
        ),
        ENTER,
        "Open app",
    )
}

pub(super) fn ended() -> Reply {
    let mut response = page(
        StatusCode::FORBIDDEN,
        "This request has ended",
        "<p>Access wasn’t granted. Check with the owner before requesting access again.</p>",
        "/",
        "Return to the app",
    );
    set(&mut response, OFFER, "", 0);
    response
}

pub(super) fn enter(secret: &str, ttl: Duration, location: &str) -> Reply {
    let mut response = empty(StatusCode::SEE_OTHER);
    response.headers_mut().insert(
        header::LOCATION,
        HeaderValue::from_str(location).expect("request path"),
    );
    response
        .headers_mut()
        .insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    set(&mut response, COOKIE, secret, ttl.as_secs());
    set(&mut response, OFFER, "", 0);
    response
}
