//! A loopback-only navigation shortcut. It has no upstream, login endpoint,
//! access to user services, or authority over any application.
use super::{
    Binding, Entry, Limits, Names, Registry,
    forward::{Payload, Reply, empty},
};
use anyhow::{Result, ensure};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{HeaderMap, Method, Request, Response, StatusCode, body::Bytes, header};
use std::{
    sync::{Arc, RwLock, Weak},
    time::Duration,
};
use uuid::Uuid;

pub(crate) const HOST: &str = "parcela.localhost";
const COOKIE: &str = "__Host-parcela-choice=";
const PAGE: &str = include_str!("shortcut.html");

#[derive(Clone, Copy)]
pub(crate) enum Choice<'a> {
    Default,
    Saved(&'a str),
    Account(&'a str),
}

pub(crate) enum Target {
    Choose,
    Unavailable,
    Open(Uuid, String),
}

pub(super) struct Shortcut {
    primary: Weak<RwLock<Names>>,
    port: u16,
    select: Box<dyn Fn(Choice<'_>) -> Target + Send + Sync>,
}

impl Registry {
    pub(crate) fn dashboard_shortcut(
        &self,
        primary: &Registry,
        select: impl Fn(Choice<'_>) -> Target + Send + Sync + 'static,
    ) -> Result<()> {
        let mut names = self.names.write().expect("route directory");
        ensure!(!names.taken(HOST), "dashboard shortcut already reserved");
        // No Claim is issued. A project cannot bind, update or retire this
        // entry. It also cannot consume the user's control stream allowance.
        let binding = Binding::Shortcut(Arc::new(Shortcut {
            primary: Arc::downgrade(&primary.names),
            port: primary.port,
            select: Box::new(select),
        }));
        let entry = Entry::new(binding, Uuid::nil(), Uuid::nil(), Arc::new(Limits::new(1)));
        names.entries.insert(HOST.to_owned(), Arc::new(entry));
        Ok(())
    }
}

fn origin(name: &str, port: u16) -> String {
    if port == 443 {
        format!("https://{name}")
    } else {
        format!("https://{name}:{port}")
    }
}

fn reply(status: StatusCode, content: &str) -> Reply {
    let body = if content.is_empty() {
        String::new()
    } else {
        PAGE.replace("<!-- content -->", content)
    };
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header("referrer-policy", "no-referrer")
        .header("x-content-type-options", "nosniff")
        .header("cross-origin-opener-policy", "same-origin")
        .header("cross-origin-resource-policy", "same-origin")
        .header("x-frame-options", "DENY")
        .header("content-security-policy", "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'")
        .body(Full::new(Bytes::from(body)).map_err(|never| match never {}).boxed_unsync())
        .expect("fixed shortcut headers")
}

fn picker() -> Reply {
    // A no-referrer form would send Origin: null. Send the origin to our
    // own form handler only. Redirects never send it to the dashboard.
    let mut page = reply(StatusCode::OK, include_str!("shortcut-form.html"));
    page.headers_mut().insert(
        "referrer-policy",
        header::HeaderValue::from_static("same-origin"),
    );
    page
}

fn unavailable() -> Reply {
    reply(
        StatusCode::SERVICE_UNAVAILABLE,
        r#"<h1>Dashboard unavailable</h1>
<p>Run <code>parcela ui</code> in your terminal to start your user service and sign in.</p>
<a href="/choose">Choose another account</a>"#,
    )
}

fn saved(headers: &HeaderMap) -> Option<Choice<'_>> {
    let mut selected = None;
    for field in headers.get_all(header::COOKIE) {
        for pair in field.to_str().ok()?.split(';') {
            if let Some(key) = pair.trim().strip_prefix(COOKIE) {
                if selected.is_some()
                    || key.len() != 64
                    || !key.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return None;
                }
                selected = Some(Choice::Saved(key));
            }
        }
    }
    Some(selected.unwrap_or(Choice::Default))
}

fn exact(headers: &HeaderMap, name: &str, expected: &str) -> bool {
    let mut all = headers.get_all(name).iter();
    all.next().is_some_and(|v| v == expected) && all.next().is_none()
}

impl Shortcut {
    fn live(&self, id: Uuid) -> Option<String> {
        let registry = self.primary.upgrade()?;
        let dashboard = registry.read().ok()?.accounts.get(&id)?.dashboard.clone();
        dashboard.live()
    }

    fn destination(&self, choice: Choice<'_>) -> Reply {
        let (account, key) = match (self.select)(choice) {
            Target::Choose => return picker(),
            Target::Unavailable => return unavailable(),
            Target::Open(account, key) => (account, key),
        };
        // Only a live dashboard reservation can supply a destination. Never
        // copy the incoming authority, query, or login fragment into it.
        let Some(name) = self.live(account) else {
            return unavailable();
        };
        let target = format!("{}/#dashboard", origin(&name, self.port));
        // Keep form submissions same-origin, including their redirect chain.
        // A completed choice starts a new navigation from a static page.
        let mut response = if matches!(choice, Choice::Account(_)) {
            let content = format!(
                r#"<h1>Opening dashboard</h1><a href="{target}">Continue to dashboard</a>"#
            );
            let mut page = reply(StatusCode::OK, &content);
            page.headers_mut().insert(
                "refresh",
                format!("0;url={target}")
                    .parse()
                    .expect("validated local dashboard"),
            );
            page
        } else {
            let mut redirect = reply(StatusCode::SEE_OTHER, "");
            redirect.headers_mut().insert(
                header::LOCATION,
                target.parse().expect("validated local dashboard"),
            );
            redirect
        };
        let preference =
            format!("{COOKIE}{key}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age=31536000");
        response.headers_mut().insert(
            header::SET_COOKIE,
            preference.parse().expect("hex preference"),
        );
        response
    }

    pub(super) async fn handle(&self, req: Request<Payload>, port: u16) -> Reply {
        use StatusCode as Status;
        let headers = req.headers();
        if req.uri().query().is_some()
            || headers.contains_key(header::UPGRADE)
            || headers.contains_key(header::EXPECT)
        {
            return empty(Status::BAD_REQUEST);
        }
        if headers.contains_key("sec-fetch-dest") && !exact(headers, "sec-fetch-dest", "document")
            || headers.contains_key(header::ORIGIN)
                && !exact(headers, "origin", &origin(HOST, port))
        {
            return empty(Status::FORBIDDEN);
        }
        if headers.contains_key("sec-fetch-site")
            && !exact(headers, "sec-fetch-site", "none")
            && !exact(headers, "sec-fetch-site", "same-origin")
        {
            // Outside links get no account information. Only a new navigation
            // from the isolated landing page can consult a saved preference.
            if req.method() == Method::GET
                && req.uri().path() == "/"
                && exact(headers, "sec-fetch-mode", "navigate")
                && exact(headers, "sec-fetch-dest", "document")
            {
                return reply(
                    Status::OK,
                    r#"<h1>Open Parcela</h1>
<p>You followed a link from another site. Check the address before continuing.</p>
<a href="/">Continue to dashboard</a>"#,
                );
            }
            return empty(Status::FORBIDDEN);
        }
        match (req.method(), req.uri().path()) {
            (&Method::GET | &Method::HEAD, "/") => {
                saved(headers).map_or_else(picker, |choice| self.destination(choice))
            }
            (&Method::GET | &Method::HEAD, "/choose") => picker(),
            (&Method::POST, "/choose") => {
                if !exact(headers, "origin", &origin(HOST, port))
                    || !exact(headers, "content-type", "application/x-www-form-urlencoded")
                {
                    return empty(Status::FORBIDDEN);
                }
                let read = Limited::new(req.into_body(), 80).collect();
                let Ok(Ok(form)) = tokio::time::timeout(Duration::from_secs(3), read).await else {
                    return empty(Status::BAD_REQUEST);
                };
                let data = form.to_bytes();
                let Some(alias) = std::str::from_utf8(&data)
                    .ok()
                    .and_then(|s| s.strip_prefix("account="))
                    .filter(|a| crate::project::config::dns_label(a).is_ok())
                else {
                    return empty(Status::BAD_REQUEST);
                };
                self.destination(Choice::Account(alias))
            }
            (_, "/" | "/choose") => empty(Status::METHOD_NOT_ALLOWED),
            _ => empty(Status::NOT_FOUND),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingress::{Access, Publication};
    use tokio::sync::watch;

    fn request(method: &str, path: &str, data: &'static str) -> Request<Payload> {
        Request::builder()
            .method(method)
            .uri(path)
            .body(
                Full::new(Bytes::from_static(data.as_bytes()))
                    .map_err(|never| match never {})
                    .boxed_unsync(),
            )
            .unwrap()
    }

    #[tokio::test]
    async fn only_a_live_control_lease_can_supply_the_destination() -> Result<()> {
        let (_listener, stopped) = watch::channel(());
        let registry = Registry {
            port: 1443,
            names: Arc::default(),
            stopped,
            header_deadline: Duration::from_secs(1),
        };
        let owner = Uuid::new_v4();
        assert!(registry.reserve(HOST, owner, Uuid::new_v4(), 1).is_err());
        registry.dashboard_shortcut(&registry, move |_| Target::Open(owner, "a".repeat(64)))?;
        assert!(
            registry
                .dashboard_shortcut(&registry, |_| Target::Choose)
                .is_err()
        );
        let entry = registry.entry(HOST).unwrap();
        let shortcut = entry.reservation.shortcut.as_ref().unwrap();
        let active = || shortcut.handle(request("GET", "/", ""), 443);
        let backend = Arc::new(std::net::SocketAddrV4::new(
            std::net::Ipv4Addr::LOCALHOST,
            12345,
        ));
        let publication = Publication {
            run: 1,
            revision: 1,
        };
        let app = registry.reserve_for(
            "app.localhost",
            owner,
            Uuid::new_v4(),
            1,
            Some(Access::Local),
        )?;
        let _app = app.bind(publication, backend.clone(), Access::Local)?;
        assert_eq!(active().await.status(), StatusCode::SERVICE_UNAVAILABLE);
        let dashboard = registry.reserve_for(
            "parcela-user.localhost",
            owner,
            Uuid::new_v4(),
            1,
            Some(Access::Dashboard),
        )?;
        let live = dashboard.bind(publication, backend, Access::Dashboard)?;
        let response = active().await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response.headers()[header::LOCATION],
            "https://parcela-user.localhost:1443/#dashboard"
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(origin(HOST, 443), "https://parcela.localhost");
        drop(live);
        assert_eq!(active().await.status(), StatusCode::SERVICE_UNAVAILABLE);
        Ok(())
    }

    #[tokio::test]
    async fn no_actions_external_choices_or_open_redirects() {
        let shortcut = Shortcut {
            primary: Weak::new(),
            port: 443,
            select: Box::new(|_| panic!("invalid request reached dashboard selection")),
        };
        for (method, path, expected) in [
            ("POST", "/api/login", StatusCode::NOT_FOUND),
            ("GET", "/app.js", StatusCode::NOT_FOUND),
            ("POST", "/", StatusCode::METHOD_NOT_ALLOWED),
            ("GET", "/?next=https://other.test", StatusCode::BAD_REQUEST),
            ("POST", "/choose", StatusCode::FORBIDDEN),
        ] {
            let response = shortcut.handle(request(method, path, ""), 443).await;
            assert_eq!(response.status(), expected);
            assert!(!response.headers().contains_key(header::LOCATION));
            assert!(!response.headers().contains_key(header::SET_COOKIE));
        }
        for (name, value) in [
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-dest", "iframe"),
            ("origin", "https://app.localhost"),
        ] {
            let mut req = request("GET", "/", "");
            req.headers_mut().insert(name, value.parse().unwrap());
            assert_eq!(
                shortcut.handle(req, 443).await.status(),
                StatusCode::FORBIDDEN
            );
        }
        for body in [
            "account=alice&next=evil",
            "account=other.test",
            "account=%2f%2fhost",
            "account=",
        ] {
            let mut req = request("POST", "/choose", body);
            req.headers_mut().insert(
                header::CONTENT_TYPE,
                "application/x-www-form-urlencoded".parse().unwrap(),
            );
            req.headers_mut()
                .insert(header::ORIGIN, "https://parcela.localhost".parse().unwrap());
            assert_eq!(
                shortcut.handle(req, 443).await.status(),
                StatusCode::BAD_REQUEST
            );
        }
        let mut req = request("GET", "/", "");
        let cookie = format!("{COOKIE}{}", "a".repeat(64));
        req.headers_mut()
            .append(header::COOKIE, cookie.parse().unwrap());
        req.headers_mut()
            .append(header::COOKIE, cookie.parse().unwrap());
        let duplicate = shortcut.handle(req, 443).await;
        assert_eq!(duplicate.status(), StatusCode::OK);
        assert!(!duplicate.headers().contains_key(header::LOCATION));
    }
}
