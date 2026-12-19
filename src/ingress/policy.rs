//! Request boundaries for the admitted HTTPS connection. Forwarded metadata is
//! output only. A Host field can confirm the TLS name but never select a peer.
use crate::project::config::dns_label;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hyper::{
    HeaderMap, Method, Request, StatusCode, Version,
    header::{self, HeaderName, HeaderValue},
};
use sha1::{Digest, Sha1};
use std::net::IpAddr;

pub(super) fn valid_name(name: &str) -> bool {
    name.ends_with(".localhost") && dns_name(name)
}

/// Only construct after matching the ClientHello to a reservation on the
/// actual listener. A Host field never creates or changes this value.
pub(super) struct Sni(String);

impl Sni {
    pub fn local(name: String) -> Option<Self> {
        valid_name(&name).then_some(Self(name))
    }

    #[cfg(all(target_os = "linux", feature = "native-lan"))]
    pub fn lan(name: String) -> Option<Self> {
        dns_label(name.strip_suffix(".local")?).ok()?;
        Some(Self(name))
    }

    #[cfg(feature = "tailnet-fixture")]
    pub fn private(name: String) -> Option<Self> {
        super::issuer::external_name(&name).then_some(Self(name))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn dns_name(name: &str) -> bool {
    name.len() <= 253 && name.split('.').all(|label| dns_label(label).is_ok())
}

fn check_authority(authority: &str, sni: &str, port: u16) -> Result<(), StatusCode> {
    let (host, explicit_port) = match authority.split_once(':') {
        Some((host, value)) => {
            if value.starts_with('0') || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(StatusCode::BAD_REQUEST);
            }
            (
                host,
                value.parse::<u16>().map_err(|_| StatusCode::BAD_REQUEST)?,
            )
        }
        None => (authority, 443),
    };
    if !dns_name(&host.to_ascii_lowercase()) {
        return Err(StatusCode::BAD_REQUEST);
    }
    if !host.eq_ignore_ascii_case(sni) || explicit_port != port {
        return Err(StatusCode::MISDIRECTED_REQUEST);
    }
    Ok(())
}

pub(super) fn authorize(req: &Request<impl Sized>, sni: &Sni, port: u16) -> Result<(), StatusCode> {
    let sni = sni.as_str();
    if matches!(*req.method(), Method::CONNECT | Method::TRACE) {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let headers = req.headers();
    let mut hosts = headers.get_all(header::HOST).iter();
    let host = hosts.next();
    if hosts.next().is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    match req.version() {
        Version::HTTP_11 => {
            // Only origin-form requests. Never accept a forward proxy target.
            if host.is_none()
                || req.uri().authority().is_some()
                || !req.uri().path().starts_with('/')
            {
                return Err(StatusCode::BAD_REQUEST);
            }
        }
        Version::HTTP_2 => {
            if req.uri().scheme_str() != Some("https")
                || !req.uri().path().starts_with('/')
                || headers.contains_key(header::CONNECTION)
            {
                return Err(StatusCode::BAD_REQUEST);
            }
            let authority = req.uri().authority().ok_or(StatusCode::BAD_REQUEST)?;
            check_authority(authority.as_str(), sni, port)?;
        }
        _ => return Err(StatusCode::HTTP_VERSION_NOT_SUPPORTED),
    }
    if let Some(host) = host {
        check_authority(
            host.to_str().map_err(|_| StatusCode::BAD_REQUEST)?,
            sni,
            port,
        )?;
    }
    if headers.contains_key(header::TRANSFER_ENCODING)
        && !single(headers, header::TRANSFER_ENCODING)
            .is_some_and(|v| v.eq_ignore_ascii_case(b"chunked"))
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    if headers.get_all(header::CONTENT_LENGTH).iter().count() > 1
        || (headers.contains_key(header::CONTENT_LENGTH)
            && headers.contains_key(header::TRANSFER_ENCODING))
        || connection_options(headers).any(|opt| {
            // A connection option must never make authentication, framing or
            // browser-origin evidence disappear on the hop to the application.
            HeaderName::from_bytes(opt).is_err()
                || matches!(
                    opt.to_ascii_lowercase().as_slice(),
                    b"content-length"
                        | b"transfer-encoding"
                        | b"authorization"
                        | b"cookie"
                        | b"origin"
                        | b"host"
                        | b"sec-websocket-key"
                        | b"sec-websocket-version"
                        | b"sec-websocket-protocol"
                        | b"sec-websocket-extensions"
                )
        })
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let wants_upgrade = headers.contains_key(header::UPGRADE)
        || connection_options(headers).any(|opt| opt.eq_ignore_ascii_case(b"upgrade"));
    if wants_upgrade {
        if !websocket(req) {
            return Err(StatusCode::BAD_REQUEST);
        }
        // WebSocket handshakes don't use a CORS preflight. Browser upgrades
        // must come from the exact HTTPS origin this listener admitted.
        let origin = single(headers, header::ORIGIN)
            .and_then(|v| std::str::from_utf8(v).ok())
            .and_then(|v| v.strip_prefix("https://"))
            .ok_or(StatusCode::FORBIDDEN)?;
        check_authority(origin, sni, port).map_err(|_| StatusCode::FORBIDDEN)?;
    }
    Ok(())
}

fn connection_options(headers: &HeaderMap) -> impl Iterator<Item = &[u8]> {
    headers
        .get_all(header::CONNECTION)
        .iter()
        .flat_map(|v| v.as_bytes().split(|b| *b == b','))
        .map(<[u8]>::trim_ascii)
}

fn single(headers: &HeaderMap, key: HeaderName) -> Option<&[u8]> {
    let mut values = headers.get_all(key).iter();
    let value = values.next()?;
    values.next().is_none().then_some(value.as_bytes())
}

pub(super) fn websocket_response(headers: &HeaderMap) -> bool {
    single(headers, header::UPGRADE).is_some_and(|v| v.eq_ignore_ascii_case(b"websocket"))
        && connection_options(headers).any(|v| v.eq_ignore_ascii_case(b"upgrade"))
}

pub(super) fn websocket(req: &Request<impl Sized>) -> bool {
    let headers = req.headers();
    req.method() == Method::GET
        && req.version() == Version::HTTP_11
        && websocket_response(headers)
        && single(headers, header::SEC_WEBSOCKET_VERSION) == Some(b"13")
        && !headers.contains_key(header::TRANSFER_ENCODING)
        && (!headers.contains_key(header::CONTENT_LENGTH)
            || single(headers, header::CONTENT_LENGTH) == Some(b"0"))
        && single(headers, header::SEC_WEBSOCKET_KEY)
            .is_some_and(|v| v.len() == 24 && STANDARD.decode(v).is_ok_and(|key| key.len() == 16))
}

/// RFC 6455 section 4.2.2. Check the reply against the original offer before
/// passing a 101 to the client. SHA-1 here is the protocol's handshake value.
pub(super) struct Upgrade {
    accept: String,
    protocols: Vec<Vec<u8>>,
    extensions: Vec<Vec<u8>>,
}

fn tokens(headers: &HeaderMap, key: HeaderName) -> impl Iterator<Item = &[u8]> {
    headers
        .get_all(key)
        .iter()
        .flat_map(|v| v.as_bytes().split(|&b| b == b','))
        .map(<[u8]>::trim_ascii)
}

fn extension_name(value: &[u8]) -> &[u8] {
    value
        .split(|&b| b == b';')
        .next()
        .unwrap_or_default()
        .trim_ascii()
}

impl Upgrade {
    pub fn offer(headers: &HeaderMap) -> Self {
        let digest = Sha1::new()
            .chain_update(&headers[header::SEC_WEBSOCKET_KEY])
            .chain_update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11")
            .finalize();
        Self {
            accept: STANDARD.encode(digest),
            protocols: tokens(headers, header::SEC_WEBSOCKET_PROTOCOL)
                .map(<[u8]>::to_vec)
                .collect(),
            extensions: tokens(headers, header::SEC_WEBSOCKET_EXTENSIONS)
                .map(|ext| extension_name(ext).to_vec())
                .collect(),
        }
    }

    pub fn accepts(&self, headers: &HeaderMap) -> bool {
        websocket_response(headers)
            && !headers.contains_key(header::TRANSFER_ENCODING)
            && !headers.contains_key(header::CONTENT_LENGTH)
            && single(headers, header::SEC_WEBSOCKET_ACCEPT) == Some(self.accept.as_bytes())
            && !connection_options(headers).any(|field| {
                field
                    .get(..14)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"sec-websocket-"))
            })
            && (!headers.contains_key(header::SEC_WEBSOCKET_PROTOCOL)
                || single(headers, header::SEC_WEBSOCKET_PROTOCOL).is_some_and(|p| {
                    !p.is_empty() && self.protocols.iter().any(|offered| offered == p)
                }))
            && tokens(headers, header::SEC_WEBSOCKET_EXTENSIONS).all(|field| {
                let name = extension_name(field);
                !name.is_empty() && self.extensions.iter().any(|offered| offered == name)
            })
    }
}

fn strip_hop_headers(headers: &mut HeaderMap, websocket: bool) {
    // Read every Connection field before removing anything it names.
    let mut remove: Vec<_> = connection_options(headers)
        .filter_map(|v| HeaderName::from_bytes(v).ok())
        .collect();
    remove.extend(
        headers
            .keys()
            .filter(|name| {
                let name = name.as_str();
                name.starts_with("x-parcela-")
                    || name.starts_with("tailscale-")
                    || name.starts_with("x-forwarded-")
                    || matches!(
                        name,
                        "forwarded"
                            | "x-real-ip"
                            | "client-ip"
                            | "x-client-ip"
                            | "true-client-ip"
                            | "x-cluster-client-ip"
                            | "cf-connecting-ip"
                            | "fastly-client-ip"
                            | "connection"
                            | "keep-alive"
                            | "proxy-connection"
                            | "proxy-authenticate"
                            | "proxy-authorization"
                            | "te"
                            | "trailer"
                            | "transfer-encoding"
                            | "upgrade"
                    )
            })
            .cloned(),
    );
    let declared = tokens(headers, header::TRAILER)
        .filter_map(|name| HeaderName::from_bytes(name).ok())
        .filter(|name| trailer_allowed(name) && !remove.contains(name))
        .map(|name| name.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    for name in remove {
        headers.remove(name);
    }
    if !declared.is_empty() {
        headers.insert(
            header::TRAILER,
            declared.parse().expect("valid trailer names"),
        );
    }
    if websocket {
        headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    }
}

pub(super) fn wants_trailers(headers: &HeaderMap) -> bool {
    tokens(headers, header::TE).any(|v| v.eq_ignore_ascii_case(b"trailers"))
}

// Never forward fields that could change framing, routing, caching, security
// policy or authentication after the recipient has acted on the headers.
fn trailer_allowed(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "content-digest"
            | "repr-digest"
            | "digest"
            | "server-timing"
            | "grpc-status"
            | "grpc-message"
    )
}

pub(super) fn filter_trailers(headers: &mut HeaderMap) {
    let remove = headers
        .keys()
        .filter(|k| !trailer_allowed(k))
        .cloned()
        .collect::<Vec<_>>();
    for name in remove {
        headers.remove(name);
    }
}

fn reserved_cookie(pair: &[u8]) -> bool {
    let name = pair
        .split(|b| *b == b'=')
        .next()
        .unwrap_or_default()
        .trim_ascii();
    name.eq_ignore_ascii_case(b"parcela_device")
        || name.eq_ignore_ascii_case(b"__Host-parcela")
        || name.get(..b"__Host-parcela".len()).is_some_and(|prefix| {
            prefix.eq_ignore_ascii_case(b"__Host-parcela")
                && matches!(name.get(prefix.len()), Some(b'-' | b'_'))
        })
}

// Parcela assigns an origin per app. Only forward host-only cookies. This
// cannot constrain JavaScript or distinguish a parent cookie on the way in.
fn app_cookie(field: &HeaderValue) -> bool {
    let mut fields = field.as_bytes().split(|b| *b == b';');
    let pair = fields.next().unwrap_or_default();
    pair.contains(&b'=')
        && !reserved_cookie(pair)
        && !fields.any(|attribute| {
            attribute
                .split(|b| *b == b'=')
                .next()
                .unwrap_or_default()
                .trim_ascii()
                .eq_ignore_ascii_case(b"domain")
        })
}

/// A dashboard session is useful only to its own API. In particular, a
/// browser may request an icon automatically after a cross-site navigation.
pub(super) fn dashboard_credentials(req: &mut Request<impl Sized>) {
    let mut sites = req.headers().get_all("sec-fetch-site").iter();
    let api = req.uri().path().starts_with("/api/")
        && sites.next().is_some_and(|site| site == "same-origin")
        && sites.next().is_none();
    req.headers_mut().remove(header::AUTHORIZATION);
    if !api {
        req.headers_mut().remove(header::COOKIE);
        req.headers_mut().remove("x-csrf-token");
    }
}

pub(super) fn prepare_request(
    headers: &mut HeaderMap,
    authority: &str,
    peer: IpAddr,
    websocket: bool,
    dashboard: bool,
) {
    strip_hop_headers(headers, websocket);
    let host = HeaderValue::from_str(authority).expect("canonical route authority");
    headers.insert(header::HOST, host.clone());
    headers.insert("x-forwarded-host", host);
    headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
    headers.insert(
        "x-forwarded-for",
        peer.to_string().parse().expect("peer IP"),
    );

    // HTTP/2 permits separate Cookie fields. HTTP/1 backends need a single list.
    let mut cookies = Vec::new();
    for value in headers.get_all(header::COOKIE) {
        for pair in value
            .as_bytes()
            .split(|b| *b == b';')
            .map(<[u8]>::trim_ascii)
        {
            if pair.is_empty()
                || (if dashboard {
                    !pair.starts_with(b"__Host-parcela-session=")
                } else {
                    reserved_cookie(pair)
                })
            {
                continue;
            }
            if !cookies.is_empty() {
                cookies.extend_from_slice(b"; ");
            }
            cookies.extend_from_slice(pair);
        }
    }
    headers.remove(header::COOKIE);
    if !cookies.is_empty() {
        let mut value = HeaderValue::from_bytes(&cookies).expect("parts of valid Cookie fields");
        value.set_sensitive(true);
        headers.insert(header::COOKIE, value);
    }
}

pub(super) fn prepare_response(headers: &mut HeaderMap, websocket: bool, dashboard: bool) {
    strip_hop_headers(headers, websocket);
    let cookies: Vec<_> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter(|field| {
            if dashboard {
                field.as_bytes().starts_with(b"__Host-parcela-session=")
            } else {
                app_cookie(field)
            }
        })
        .cloned()
        .collect();
    headers.remove(header::SET_COOKIE);
    for cookie in cookies {
        headers.append(header::SET_COOKIE, cookie);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "one.localhost";

    fn authorize(req: &Request<impl Sized>, sni: &str, port: u16) -> Result<(), StatusCode> {
        let name = Sni::local(sni.into()).ok_or(StatusCode::MISDIRECTED_REQUEST)?;
        super::authorize(req, &name, port)
    }

    fn request(host: &str) -> Request<()> {
        Request::get("/path?q=1")
            .header(header::HOST, host)
            .body(())
            .unwrap()
    }

    #[test]
    fn only_canonical_local_names_can_be_reserved() {
        assert!(valid_name("api-shop.alice.localhost"));
        for name in [
            "localhost",
            "one.localhost.",
            ".localhost",
            "-.localhost",
            "One.localhost",
            "www.example.com",
            "*.localhost",
            "bad..localhost",
        ] {
            assert!(!valid_name(name), "{name}");
        }
        assert!(!valid_name(&format!("{}.localhost", "x".repeat(64))));
        assert!(!valid_name(&format!("{}localhost", "abc.".repeat(62))));
    }

    #[test]
    fn host_must_confirm_the_local_tls_origin() {
        let bad = Err(StatusCode::BAD_REQUEST);
        let mismatch = Err(StatusCode::MISDIRECTED_REQUEST);
        for host in ["ONE.LOCALHOST", "one.localhost:443"] {
            assert_eq!(authorize(&request(host), APP, 443), Ok(()));
            assert_eq!(authorize(&request(host), APP, 1443), mismatch);
        }
        assert_eq!(authorize(&request("one.localhost:1443"), APP, 1443), Ok(()));
        assert_eq!(authorize(&request("two.localhost"), APP, 443), mismatch);
        for host in [
            "",
            "one.localhost.",
            "one.localhost:",
            "one.localhost:000443",
            "one.localhost:65536",
            "u@one.localhost",
            "a:1:443",
            "one.localhost,two.localhost",
        ] {
            assert_eq!(authorize(&request(host), APP, 443), bad, "{host}");
        }
        assert_eq!(authorize(&Request::new(()), APP, 443), bad);
        let mut r = request(APP);
        r.headers_mut().append(header::HOST, APP.parse().unwrap());
        assert_eq!(authorize(&r, APP, 443), bad);
        let mut r = request(APP);
        *r.uri_mut() = "https://two.localhost/path".parse().unwrap();
        assert_eq!(authorize(&r, APP, 443), bad);
        *r.method_mut() = Method::CONNECT;
        assert_eq!(authorize(&r, APP, 443), Err(StatusCode::METHOD_NOT_ALLOWED));
    }

    #[test]
    fn http2_authority_and_optional_host_must_both_match() {
        let mut r = Request::get("https://one.localhost:1443/page")
            .version(Version::HTTP_2)
            .body(())
            .unwrap();
        assert_eq!(authorize(&r, APP, 1443), Ok(()));
        assert_eq!(
            authorize(&r, "two.localhost", 1443),
            Err(StatusCode::MISDIRECTED_REQUEST)
        );
        r.headers_mut()
            .insert(header::HOST, "two.localhost:1443".parse().unwrap());
        assert_eq!(
            authorize(&r, APP, 1443),
            Err(StatusCode::MISDIRECTED_REQUEST)
        );
        r.headers_mut()
            .insert(header::HOST, "ONE.localhost:1443".parse().unwrap());
        assert_eq!(authorize(&r, APP, 1443), Ok(()));
    }

    fn upgrade() -> Request<()> {
        let mut r = request(APP);
        for (name, value) in [
            ("origin", "https://one.localhost"),
            ("connection", "keep-alive, Upgrade"),
            ("upgrade", "WebSocket"),
            ("sec-websocket-version", "13"),
            ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
        ] {
            r.headers_mut().append(name, value.parse().unwrap());
        }
        r
    }

    #[test]
    fn only_a_complete_http1_websocket_negotiation_upgrades() {
        let mut r = upgrade();
        assert_eq!(authorize(&r, APP, 443), Ok(()));
        assert!(websocket(&r));
        let mut h = r.headers().clone();
        prepare_request(&mut h, APP, "127.0.0.1".parse().unwrap(), true, false);
        assert_eq!(h["connection"], "Upgrade");
        assert_eq!(h["upgrade"], "websocket");
        assert!(websocket_response(&h));
        h.remove(header::CONNECTION);
        assert!(!websocket_response(&h));
        for name in [
            "connection",
            "upgrade",
            "sec-websocket-version",
            "sec-websocket-key",
        ] {
            let mut invalid = r.clone();
            invalid.headers_mut().remove(name);
            assert_eq!(authorize(&invalid, APP, 443), Err(StatusCode::BAD_REQUEST));
        }
        r.headers_mut()
            .insert(header::UPGRADE, "h2c".parse().unwrap());
        assert_eq!(authorize(&r, APP, 443), Err(StatusCode::BAD_REQUEST));
    }

    #[test]
    fn invalid_key_body_and_unsolicited_negotiation_are_refused() {
        for (name, raw) in [
            ("sec-websocket-key", "hello"),
            ("sec-websocket-key", "AAAAAAAAAAAAAAAAAAAAAAAA"),
            ("content-length", "1"),
            ("transfer-encoding", "chunked"),
        ] {
            let mut req = upgrade();
            req.headers_mut().insert(name, raw.parse().unwrap());
            assert_eq!(authorize(&req, APP, 443), Err(StatusCode::BAD_REQUEST));
        }
        let mut req = upgrade();
        let h = req.headers_mut();
        h.insert(
            "sec-websocket-protocol",
            "graphql, vite-hmr".parse().unwrap(),
        );
        h.insert(
            "sec-websocket-extensions",
            "permessage-deflate; client_max_window_bits"
                .parse()
                .unwrap(),
        );
        let offer = Upgrade::offer(h);
        let mut reply = HeaderMap::new();
        for (field, raw) in [
            ("upgrade", "websocket"),
            ("connection", "Upgrade"),
            ("sec-websocket-accept", "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
            ("sec-websocket-protocol", "vite-hmr"),
            (
                "sec-websocket-extensions",
                "permessage-deflate; server_no_context_takeover",
            ),
        ] {
            reply.insert(field, raw.parse().unwrap());
        }
        assert!(offer.accepts(&reply));
        for (field, raw) in [
            ("connection", "Upgrade, Sec-WebSocket-Accept"),
            ("sec-websocket-accept", "fake"),
            ("sec-websocket-extensions", "unoffered"),
            ("sec-websocket-protocol", "VITE-HMR"),
            ("sec-websocket-protocol", "vite-hmr, graphql"),
        ] {
            let mut invalid = reply.clone();
            invalid.insert(field, raw.parse().unwrap());
            assert!(!offer.accepts(&invalid), "{field}");
        }
        reply.append("sec-websocket-accept", "duplicate".parse().unwrap());
        assert!(!offer.accepts(&reply));
    }

    #[test]
    fn upgrade_requires_one_matching_https_origin() {
        let denied = Err(StatusCode::FORBIDDEN);
        let mut req = upgrade();
        req.headers_mut().remove(header::ORIGIN);
        assert_eq!(authorize(&req, APP, 443), denied);
        for origin in [
            "null",
            "http://one.localhost",
            "https://one.localhost/",
            "https://two.localhost",
            "https://one.localhost:1443",
            "https://one.localhost,https://two.localhost",
        ] {
            req.headers_mut()
                .insert(header::ORIGIN, origin.parse().unwrap());
            assert_eq!(authorize(&req, APP, 443), denied, "{origin}");
        }
        req.headers_mut()
            .insert(header::HOST, "one.localhost:1443".parse().unwrap());
        req.headers_mut().insert(
            header::ORIGIN,
            "https://one.localhost:1443".parse().unwrap(),
        );
        assert_eq!(authorize(&req, APP, 1443), Ok(()));
        req.headers_mut().append(
            header::ORIGIN,
            "https://one.localhost:1443".parse().unwrap(),
        );
        assert_eq!(authorize(&req, APP, 1443), denied);
    }

    #[test]
    fn connection_options_cannot_suppress_browser_evidence() {
        for field in [
            "Origin",
            "Cookie",
            "Authorization",
            "Sec-WebSocket-Key",
            "Sec-WebSocket-Protocol",
        ] {
            let mut req = upgrade();
            req.headers_mut()
                .append(header::CONNECTION, field.parse().unwrap());
            assert_eq!(authorize(&req, APP, 443), Err(StatusCode::BAD_REQUEST));
        }
    }

    #[test]
    fn only_host_only_application_cookies_pass() {
        for value in [
            "sid=1; Domain=one.localhost",
            "sid=2; Secure; dOmAin = .localhost",
            "__Host-parcela-future=private",
            "__Host-parcela_future=private",
            "invalid",
        ] {
            assert!(!app_cookie(&value.parse().unwrap()), "{value}");
        }
        for value in [
            "sid=1; Path=/; HttpOnly",
            "domain=one.localhost",
            "app=Domain=x; Expires=Wed, 21 Oct 2037 07:28:00 GMT",
            "__Host-parcelable=ok",
        ] {
            assert!(app_cookie(&value.parse().unwrap()), "{value}");
        }
    }

    #[test]
    fn rebuilds_forwarding_metadata_and_preserves_app_credentials() {
        let mut h = HeaderMap::new();
        for (name, value) in [
            ("x-parcela-upstream", "discard"),
            ("tailscale-user-login", "discard"),
            ("forwarded", "discard"),
            ("cf-connecting-ip", "discard"),
            ("x-forwarded-for", "discard"),
            ("x-forwarded-prefix", "discard"),
            ("connection", "close, X-First"),
            ("x-first", "discard"),
            ("connection", "X-Second"),
            ("x-second", "discard"),
            ("cookie", "a=1; parcela_device=private"),
            (
                "cookie",
                "__Host-parcela_device=private; b=x=y; __Host-parcela-review=private",
            ),
            ("authorization", "app"),
        ] {
            h.append(name, value.parse().unwrap());
        }
        prepare_request(&mut h, APP, "127.0.0.1".parse().unwrap(), false, false);
        assert_eq!(h.len(), 6);
        assert_eq!(h["cookie"], "a=1; b=x=y");
        assert_eq!(h["authorization"], "app");
        assert_eq!(h["host"], APP);
        assert_eq!(h["x-forwarded-host"], APP);
        assert_eq!(h["x-forwarded-proto"], "https");
        assert_eq!(h["x-forwarded-for"], "127.0.0.1");
    }

    #[test]
    fn strips_response_hops_and_reserved_cookies_without_folding_others() {
        let mut h = HeaderMap::new();
        for cookie in [
            "a=1; Path=/",
            " __Host-parcela_device =private",
            "PARCELA_DEVICE=private",
            "b=2; HttpOnly",
        ] {
            h.append(header::SET_COOKIE, cookie.parse().unwrap());
        }
        h.insert(header::CONNECTION, "X-Hop".parse().unwrap());
        h.insert("x-hop", "drop".parse().unwrap());
        prepare_response(&mut h, false, false);
        assert_eq!(h.len(), 2);
        let cookies: Vec<_> = h.get_all(header::SET_COOKIE).iter().collect();
        assert_eq!(cookies, ["a=1; Path=/", "b=2; HttpOnly"]);
    }

    #[test]
    fn no_credentials_reach_static_or_cross_site_dashboard_handlers() {
        for (path, sites, allowed) in [
            ("/", vec!["none"], false),
            ("/favicon.ico", vec!["same-origin"], false),
            ("/app.js", vec!["same-origin"], false),
            ("/api/state", vec![], false),
            ("/api/state", vec!["same-origin", "same-origin"], false),
            ("/api/state", vec!["cross-site"], false),
            ("/api/state", vec!["same-site"], false),
            ("/api/state", vec!["same-origin"], true),
        ] {
            let mut req = Request::builder()
                .uri(path)
                .header(header::COOKIE, "__Host-parcela-session=one")
                .header(header::AUTHORIZATION, "Basic x")
                .header("x-csrf-token", "two")
                .body(())
                .unwrap();
            for site in sites {
                req.headers_mut()
                    .append("sec-fetch-site", site.parse().unwrap());
            }
            dashboard_credentials(&mut req);
            assert!(!req.headers().contains_key(header::AUTHORIZATION));
            assert_eq!(req.headers().contains_key(header::COOKIE), allowed);
            assert_eq!(req.headers().contains_key("x-csrf-token"), allowed);
        }
    }

    #[test]
    fn only_the_reserved_origin_receives_dashboard_cookies() {
        let mut h = HeaderMap::new();
        for pair in [
            "app=one",
            "__Host-parcela-session=two",
            "__Host-parcela-access=three",
            "__Host-parcela-session=four",
        ] {
            h.append(header::COOKIE, pair.parse().unwrap());
            h.append(header::SET_COOKIE, pair.parse().unwrap());
        }
        let mut local = h.clone();
        for (headers, dashboard, request, issued) in [
            (&mut local, false, "app=one", 1),
            (
                &mut h,
                true,
                "__Host-parcela-session=two; __Host-parcela-session=four",
                2,
            ),
        ] {
            prepare_request(headers, APP, "127.0.0.1".parse().unwrap(), false, dashboard);
            assert_eq!(headers[header::COOKIE], request);
            prepare_response(headers, false, dashboard);
            assert_eq!(headers.get_all(header::SET_COOKIE).iter().count(), issued);
        }
    }
}
