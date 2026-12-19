//! A Tailscale Service carries opaque TCP. Terminate TLS on a separate
//! loopback listener and never trust the forwarding process as an HTTP proxy.
use crate::share::service::Binding;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Listener<'a> {
    binding: Option<&'a Binding>,
    hosts: BTreeSet<String>,
    routes: Vec<Value>,
}

impl<'a> Listener<'a> {
    pub(super) fn add(&mut self, binding: &'a Binding, host: &str) -> Result<&mut Vec<Value>> {
        ensure!(
            self.binding.is_none_or(|other| other == binding),
            "inconsistent account Service bindings"
        );
        ensure!(
            host.len() <= 253
                && host.split_once('.').is_some_and(|(label, suffix)| {
                    suffix == binding.domain && crate::project::config::dns_label(label).is_ok()
                }),
            "host outside account Service wildcard"
        );
        self.binding = Some(binding);
        self.hosts.insert(host.into());
        Ok(&mut self.routes)
    }

    pub(super) fn install(mut self, config: &mut Value, state: &std::path::Path) {
        let Some(binding) = self.binding else {
            return;
        };
        if let Ok(tag) = binding.certificate_tag() {
            self.configure(config, binding, &tag);
            return;
        }
        // During a staggered rotation, retain only an unchanged, verified
        // in-memory listener. Never reload an invalid pair or keep it past expiry.
        let Ok(previous) =
            crate::state::private::read_json::<Value>(&super::proxy_dir(state).join("loaded.json"))
        else {
            return;
        };
        let Some(old_tag) =
            previous["apps"]["tls"]["certificates"]["load_files"][0]["tags"][0].as_str()
        else {
            return;
        };
        let mut candidate = config.clone();
        self.configure(&mut candidate, binding, old_tag);
        if candidate == previous && verify_loaded(&candidate).is_ok() {
            *config = candidate;
        }
    }

    fn configure(&mut self, config: &mut Value, binding: &Binding, tag: &str) {
        let port = binding.tls_port;
        self.routes.push(
            json!({"handle":[{"handler":"static_response","status_code":404}],"terminal":true}),
        );
        config["apps"]["tls"]["certificates"]["load_files"] = json!([{
            "certificate":binding.certificate,"key":binding.private_key,"tags":[tag]
        }]);
        config["apps"]["http"]["servers"][format!("service-{port}")] = json!({
            "listen":[format!("127.0.0.1:{port}")],
            "protocols":["h1","h2"],
            "strict_sni_host":true,
            "automatic_https":{"disable":true},
            "tls_connection_policies":[{
                "match":{"sni":self.hosts},
                "certificate_selection":{"any_tag":[tag]}
            }],
            "routes":self.routes
        });
    }
}

pub(super) fn verify_loaded(config: &Value) -> Result<()> {
    if config["apps"]["tls"]["certificates"]["load_files"].is_null() {
        return Ok(());
    }
    probe(
        config,
        rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        },
    )
}

/// Check the chain that Caddy actually presented. This is deliberately a local
/// TLS probe. It says nothing about remote reachability or Service grants.
fn probe(config: &Value, roots: rustls::RootCertStore) -> Result<()> {
    use std::{
        net::{SocketAddr, TcpStream},
        sync::Arc,
        time::{Duration, Instant},
    };
    let server = config["apps"]["http"]["servers"]
        .as_object()
        .and_then(|s| s.iter().find(|(name, _)| name.starts_with("service-")))
        .context("Service listener absent")?
        .1;
    let policy = &server["tls_connection_policies"][0];
    let name = policy["match"]["sni"][0]
        .as_str()
        .context("missing Service SNI")?
        .to_owned();
    let address: SocketAddr = server["listen"][0]
        .as_str()
        .context("missing Service address")?
        .parse()?;
    ensure!(
        address.ip().is_loopback(),
        "Service listener must use loopback"
    );
    // This loopback probe uses the same signature provider as preflight.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let client = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut tls = rustls::ClientConnection::new(Arc::new(client), name.try_into()?)?;
    let budget = Duration::from_millis(700);
    let deadline = Instant::now() + budget;
    let mut tcp = TcpStream::connect_timeout(&address, budget)?;
    tcp.set_write_timeout(Some(budget))?;
    while tls.is_handshaking() {
        tcp.set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))?;
        tls.complete_io(&mut tcp)?;
    }
    let chain = tls
        .peer_certificates()
        .filter(|chain| !chain.is_empty())
        .context("missing Service certificate")?;
    ensure!(
        policy["certificate_selection"]["any_tag"][0] == crate::share::service::fingerprint(chain),
        "unexpected Service certificate after reload"
    );
    Ok(())
}

fn authority(route: &mut Value, host: &str) {
    // Caddy host matching ignores the port. Only the published authority
    // (with an optional explicit 443) is meaningful on this ingress.
    // Match the complete authority, since the port placeholder is also empty
    // for malformed authorities such as "shop.example.com:".
    let authority = format!(r"(?i)^{}(:443)?$", host.replace('.', r"\."));
    route["match"][0]["vars_regexp"] = json!({"{http.request.hostport}":{"pattern":authority}});
}

pub(super) fn protect(route: &mut Value, host: &str) {
    authority(route, host);
    let handlers = route["handle"].as_array_mut().expect("domain handlers");
    for handler in handlers.iter_mut() {
        if handler["headers"]["request"]["set"]["X-Parcela-Access"] == json!(["domain-device"]) {
            handler["headers"]["request"]["set"]["X-Parcela-Client"] = json!(["unavailable"]);
        }
    }
    let upstream = handlers.last_mut().expect("domain upstream");
    let req = &mut upstream["headers"]["request"];
    req["set"]["Host"] = json!([host]);
    req["set"]["X-Forwarded-Host"] = json!([host]);
    req["set"]["X-Forwarded-Proto"] = json!(["https"]);
    req["delete"] = json!(super::CLIENT_ADDRESS_HEADERS);
    handlers.insert(
        0,
        json!({"handler":"headers","request":{"delete":[
            "X-Forwarded-*","Forwarded","X-Real-IP","Tailscale-*","X-Parcela-*"
        ]}}),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::{
        RootCertStore,
        pki_types::{CertificateDer, pem::PemObject},
    };
    use std::{
        fs,
        net::TcpListener,
        os::unix::fs::PermissionsExt,
        process::Command,
        time::{Duration, Instant},
    };

    #[test]
    fn rejected_route_does_not_change_the_listeners_account() {
        let alice = Binding {
            version: 1,
            uid: 1001,
            service: "svc:alice".into(),
            domain: "alice.example.org".into(),
            tls_port: 24443,
            certificate: "/cert.pem".into(),
            private_key: "/key.pem".into(),
        };
        let wrong_account = Binding {
            uid: 1002,
            ..alice.clone()
        };
        let mut listener = Listener::default();
        let host = "shop.alice.example.org";
        listener.add(&alice, host).unwrap();
        assert!(
            listener
                .add(&wrong_account, "gallery-shop.alice.example.org")
                .is_err()
        );
        assert_eq!(listener.binding, Some(&alice));
        for name in [
            "shop.bob.example.org",
            "*.alice.example.org",
            "tenant.shop.alice.example.org",
        ] {
            assert!(listener.add(&alice, name).is_err());
        }
        assert_eq!(listener.hosts, BTreeSet::from([host.to_owned()]));
        listener
            .add(&alice, "gallery-shop.alice.example.org")
            .unwrap();
    }

    #[test]
    fn dedicated_listener_requires_its_own_chain_authority_and_sni() {
        for name in ["caddy", "curl", "openssl"] {
            assert!(
                crate::process::on_path(name).is_some(),
                "Caddy reference test requires {name} on PATH"
            );
        }
        let dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let root = dir.path();
        let run = |args: &str| {
            let out = Command::new("openssl")
                .args(args.split_ascii_whitespace())
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run("req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 2 -subj /CN=test");
        run(
            "req -new -newkey rsa:2048 -nodes -keyout key.pem -out leaf.csr -subj /CN=*.alice.example.org",
        );
        fs::write(root.join("extensions"),"subjectAltName=DNS:*.alice.example.org\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n").unwrap();
        run(
            "x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 1 -extfile extensions",
        );
        // Prepare the replacement before Caddy starts. Its paths stay
        // fixed while the key and then the certificate change underneath.
        run(
            "req -new -newkey rsa:2048 -nodes -keyout new.key -out new.csr -subj /CN=*.alice.example.org",
        );
        run(
            "x509 -req -in new.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out new.pem -days 1 -extfile extensions",
        );
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_file(root.join("ca.pem")).unwrap())
            .unwrap();
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let binding = Binding {
            version: 1,
            uid: 1001,
            service: "svc:alice".into(),
            domain: "alice.example.org".into(),
            tls_port: port,
            certificate: root.join("leaf.pem"),
            private_key: root.join("key.pem"),
        };
        let chain = fs::read(&binding.certificate).unwrap();
        let key = fs::read(&binding.private_key).unwrap();
        use crate::share::service::verify;
        assert!(verify(&chain, &key, "bob.example.org", &roots).is_err());
        assert!(
            verify(
                &chain,
                &fs::read(root.join("ca.key")).unwrap(),
                &binding.domain,
                &roots
            )
            .is_err()
        );
        assert!(verify(&chain, &key, &binding.domain, &RootCertStore::empty()).is_err());
        let tag = verify(&chain, &key, &binding.domain, &roots).unwrap();
        let host = "shop.alice.example.org";
        let preview = "gallery-shop.alice.example.org";
        let admin = root.join("admin.sock");
        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let render = |tag: &str| {
            let mut listener = Listener::default();
            let mut route = json!({"match":[{"host":[host]}],"handle":[{"handler":"reverse_proxy"}],"terminal":true});
            protect(&mut route, host);
            route["handle"][1]["upstreams"] =
                json!([{"dial":upstream.local_addr().unwrap().to_string()}]);
            listener.add(&binding, host).unwrap().push(route);
            let mut second = json!({
                "match":[{"host":[preview]}],"handle":[{"handler":"static_response","status_code":204}],"terminal":true
            });
            authority(&mut second, preview);
            listener.add(&binding, preview).unwrap().push(second);
            let mut config = json!({"admin":{"listen":format!("unix/{}",admin.display()),"config":{"persist":false}},"apps":{"http":{"servers":{}}}});
            listener.configure(&mut config, &binding, tag);
            config
        };
        let config = render(&tag);
        fs::write(root.join("caddy.json"), config.to_string()).unwrap();
        let log = root.join("caddy.log");
        let mut caddy = crate::process::OwnedChild::spawn_logged(
            Command::new("caddy")
                .args(["run", "--config", "caddy.json"])
                .current_dir(root)
                .env("HOME", root)
                .env("XDG_CONFIG_HOME", root)
                .env("XDG_DATA_HOME", root),
            fs::File::create(&log).unwrap(),
        )
        .unwrap();
        let probe = |authority: &str, name: &str| {
            Command::new("curl")
                .current_dir(root)
                .args([
                    "-q",
                    "-sS",
                    "--noproxy",
                    "*",
                    "--max-time",
                    "2",
                    "--http1.1",
                    "--cacert",
                    "ca.pem",
                    "--connect-to",
                    &format!("{name}:443:127.0.0.1:{port}"),
                    "-H",
                    &format!("Host: {authority}"),
                    "-H",
                    "X-Parcela-Action: bad",
                    "-H",
                    "Tailscale-User-Login: bad",
                    "-H",
                    "X-Forwarded-For: bad",
                    "-H",
                    "True-Client-IP: bad",
                    "-H",
                    "CF-Connecting-IP: bad",
                    "-H",
                    "Fastly-Client-IP: bad",
                    "-w",
                    "%{http_code}",
                    &format!("https://{name}/"),
                ])
                .output()
                .unwrap()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err()
            && Instant::now() < deadline
            && caddy.poll().unwrap().is_none()
        {
            std::thread::sleep(Duration::from_millis(25));
        }
        super::probe(&config, roots.clone())
            .unwrap_or_else(|e| panic!("{e:#}: {}", fs::read_to_string(&log).unwrap()));
        assert_eq!(probe(preview, preview).stdout, b"204");
        assert_eq!(probe(preview, host).stdout, b"421");
        assert_eq!(probe(&format!("{preview}:443"), preview).stdout, b"204");
        assert_eq!(probe(&preview.to_ascii_uppercase(), preview).stdout, b"204");
        assert_ne!(probe(&format!("{preview}:"), preview).stdout, b"204");
        assert_eq!(probe("shop.bob.example.org", host).stdout, b"421");
        assert!(
            !probe("shop.bob.example.org", "shop.bob.example.org")
                .status
                .success()
        );

        // An issuer chain can change at the same path with the leaf unchanged.
        // Include the disposable CA so the test checks what Caddy sends over TLS.
        let extended = [chain.as_slice(), &fs::read(root.join("ca.pem")).unwrap()].concat();
        let extended_tag = verify(&extended, &key, &binding.domain, &roots).unwrap();
        assert_ne!(tag, extended_tag);
        let extended_config = render(&extended_tag);
        fs::write(&binding.certificate, extended).unwrap();
        let (status, body) = crate::http::admin(
            &admin,
            "POST",
            "/load",
            &serde_json::to_vec(&extended_config).unwrap(),
        )
        .unwrap();
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        super::probe(&extended_config, roots.clone()).unwrap();
        assert!(super::probe(&config, roots.clone()).is_err());

        // A partially delivered pair cannot be published. The old certificate
        // is still live until the matching second file arrives.
        fs::rename(root.join("new.key"), &binding.private_key).unwrap();
        let replacement = fs::read(&binding.private_key).unwrap();
        assert!(verify(&chain, &replacement, &binding.domain, &roots).is_err());
        super::probe(&extended_config, roots.clone()).unwrap();
        fs::rename(root.join("new.pem"), &binding.certificate).unwrap();
        let next_tag = verify(
            &fs::read(&binding.certificate).unwrap(),
            &replacement,
            &binding.domain,
            &roots,
        )
        .unwrap();
        assert_ne!(tag, next_tag);
        let next = render(&next_tag);
        let (status, body) =
            crate::http::admin(&admin, "POST", "/load", &serde_json::to_vec(&next).unwrap())
                .unwrap();
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
        super::probe(&next, roots.clone()).unwrap();
        assert!(
            super::probe(&config, roots)
                .unwrap_err()
                .to_string()
                .contains("unexpected Service certificate")
        );
        assert_eq!(probe(preview, preview).stdout, b"204");
        let wrong = probe("parcela-dashboard.localhost", host);
        let bad_port = probe("shop.alice.example.org:80", host);
        let unknown = probe("unknown.alice.example.org", "unknown.alice.example.org");
        upstream.set_nonblocking(true).unwrap();
        let backend = std::thread::spawn(move || {
            use std::io::{BufRead, Write};
            let until = Instant::now() + Duration::from_secs(3);
            while Instant::now() < until {
                if let Ok((mut s, _)) = upstream.accept() {
                    s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                    let headers = std::io::BufReader::new(&s)
                        .lines()
                        .map_while(Result::ok)
                        .take_while(|l| !l.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                    return headers;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            String::new()
        });
        let ok = probe(host, host);
        caddy.kill_now();
        let headers = backend.join().unwrap().to_lowercase();
        assert_eq!(
            ok.stdout,
            b"200",
            "{} {}",
            fs::read_to_string(log).unwrap(),
            String::from_utf8_lossy(&ok.stderr)
        );
        assert_eq!(wrong.stdout, b"421");
        assert_eq!(bad_port.stdout, b"404");
        assert!(!unknown.status.success());
        assert!(
            headers.contains("x-forwarded-proto: https")
                && headers.contains("host: shop.alice.example.org")
                && !headers.contains("bad"),
            "{headers}"
        );
    }
}
