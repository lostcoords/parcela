//! Narrow navigation protocol. The private listener verified TLS, SNI,
//! authority and peer. No path or form field can select a remote URL.
use hyper::{Method, Request, body::Bytes, header};
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action {
    Page(Option<u64>),
    Login(Option<u64>),
    Callback,
    Inbox,
    Inspect(u64),
    Confirm(Uuid),
    Progress(Uuid),
    Stop(Uuid),
    Logout,
}

fn number(value: &str) -> Option<u64> {
    let n = value.parse::<u64>().ok()?;
    (n > 0 && n < 1 << 53 && n.to_string() == value).then_some(n)
}

fn operation(body: &str) -> Option<Uuid> {
    let value = body.strip_prefix("operation=")?;
    let id = Uuid::parse_str(value).ok()?;
    (!id.is_nil() && id.to_string() == value).then_some(id)
}

pub(super) fn parse(req: &Request<Bytes>, control: &str, slug: &str) -> Option<Action> {
    let headers = req.headers();
    let exact = |name: &str, value: &str| {
        let mut fields = headers.get_all(name).iter();
        fields.next().is_some_and(|v| v == value) && fields.next().is_none()
    };
    if !exact("sec-fetch-dest", "document")
        || !exact("sec-fetch-mode", "navigate")
        || headers.contains_key(header::AUTHORIZATION)
        || headers.contains_key(header::CONTENT_ENCODING)
        || headers.contains_key("purpose")
        || headers.contains_key("sec-purpose")
    {
        return None;
    }
    let uri = req.uri();
    if let Some(query) = uri.query() {
        return (req.method() == Method::GET
            && req.body().is_empty()
            && uri.path() == "/github/callback"
            && !query.is_empty()
            && query.len() <= 256)
            .then_some(Action::Callback);
    }
    let path = uri.path();
    if req.method() == Method::GET && req.body().is_empty() {
        return Some(Action::Page(if path == "/" {
            None
        } else {
            Some(number(path.strip_prefix(&format!("/{slug}/pull/"))?)?)
        }));
    }
    if req.method() != Method::POST
        || !exact("origin", &format!("https://{control}"))
        || !exact("sec-fetch-site", "same-origin")
        || !exact("content-type", "application/x-www-form-urlencoded")
        || req.body().len() > 128
    {
        return None;
    }
    let body = std::str::from_utf8(req.body()).ok()?;
    if path == "/progress" {
        return Some(Action::Progress(operation(body)?));
    }
    if !exact("sec-fetch-user", "?1") {
        return None;
    }
    Some(match path {
        "/login" if body.is_empty() => Action::Login(None),
        "/login" => Action::Login(Some(number(body.strip_prefix("pull=")?)?)),
        "/inbox" if body.is_empty() => Action::Inbox,
        "/inspect" => Action::Inspect(number(body.strip_prefix("pull=")?)?),
        "/confirm" => Action::Confirm(operation(body.strip_suffix("&accept=yes")?)?),
        "/stop" => Action::Stop(operation(body)?),
        "/logout" if body.is_empty() => Action::Logout,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const HOST: &str = "review.control.test";
    const SLUG: &str = "acme/shop";
    fn post(path: &str, body: &str) -> Request<Bytes> {
        Request::post(path)
            .header("origin", "https://review.control.test")
            .header("sec-fetch-dest", "document")
            .header("sec-fetch-mode", "navigate")
            .header("sec-fetch-user", "?1")
            .header("sec-fetch-site", "same-origin")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Bytes::copy_from_slice(body.as_bytes()))
            .unwrap()
    }
    #[test]
    fn only_the_canonical_private_navigation_can_confirm() {
        let id = Uuid::new_v4();
        let body = format!("operation={id}&accept=yes");
        let check = |req: &Request<_>| parse(req, HOST, SLUG);
        let req = post("/confirm", &body);
        assert_eq!(check(&req), Some(Action::Confirm(id)));
        for name in req.headers().keys() {
            let mut copy = req.clone();
            let value = copy.headers_mut().remove(name).unwrap();
            assert!(check(&copy).is_none());
            copy.headers_mut().append(name, value.clone());
            copy.headers_mut().append(name, value);
            assert!(check(&copy).is_none());
        }
        for value in [
            format!("operation={id}"),
            format!("operation={id}&accept=no"),
            format!("{body}&accept=yes"),
            format!("{body}&to=https://elsewhere.test/"),
            format!("operation={}&accept=yes", id.simple()),
            format!("operation={}&accept=yes", Uuid::nil()),
        ] {
            assert!(check(&post("/confirm", &value)).is_none());
        }
        for path in [
            "/confirm?",
            "/confirm?x",
            "/confirm/",
            "/github/callback",
            "//confirm",
        ] {
            assert!(check(&post(path, &body)).is_none());
        }
        let mut progress = post("/progress", &format!("operation={id}"));
        progress.headers_mut().remove("sec-fetch-user");
        assert_eq!(check(&progress), Some(Action::Progress(id)));
        progress
            .headers_mut()
            .insert("sec-fetch-site", "same-site".parse().unwrap());
        assert!(check(&progress).is_none());
    }

    #[test]
    fn a_link_never_confirms_a_launch() {
        let open = |path: &str| {
            let mut req = post(path, "");
            *req.method_mut() = Method::GET;
            parse(&req, HOST, SLUG)
        };
        assert_eq!(open("/acme/shop/pull/42"), Some(Action::Page(Some(42))));
        assert_eq!(open("/"), Some(Action::Page(None)));
        assert_eq!(
            open("/github/callback?code=a&state=b"),
            Some(Action::Callback)
        );
        for path in [
            "/confirm",
            "/login",
            "/inbox",
            "/stop",
            "/acme/shop/pull/0",
            "/acme/shop/pull/01",
            "/acme/shop/pull/+1",
            "/acme/shop/pull/1/",
            "/acme/shop/pull/1?launch",
            "/acme/shop/pull/9007199254740992",
            "/%61cme/shop/pull/42",
            "/acme/other/pull/42",
            "/github/callback",
        ] {
            assert!(open(path).is_none(), "{path}");
        }
    }
}
