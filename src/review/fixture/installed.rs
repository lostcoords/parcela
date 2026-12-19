//! Synthetic provider for the installed service in a networkless boot guest.
//! The guest driver controls it with files under /run/provider, never HTTP.
use super::*;
use crate::{
    machine::policy::{admin_directory, admin_file},
    state::private,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use std::{
    collections::BTreeSet, fs, io::Read, net::TcpListener, os::unix::fs::MetadataExt, path::Path,
};
use x509_parser::{prelude::FromDer, public_key::RSAPublicKey};

const CONTROL: &str = "review.parcela.test";

fn guest(root: &Path) -> Result<()> {
    // SAFETY: these kernel identity queries have no arguments.
    ensure!(
        unsafe { libc::getuid() == 0 && libc::geteuid() == 0 },
        "expected guest root"
    );
    ensure!(
        fs::read_to_string("/proc/cmdline")?
            .split_ascii_whitespace()
            .any(|arg| arg == "parcelavm"),
        "expected disposable boot guest"
    );
    let mut interfaces = fs::read_dir("/sys/class/net")?;
    ensure!(
        interfaces
            .next()
            .transpose()?
            .is_some_and(|e| e.file_name() == "lo")
            && interfaces.next().is_none(),
        "expected loopback only"
    );
    admin_directory(root)?;
    ensure!(fs::metadata(root)?.mode() & 0o7777 == 0o700);
    Ok(())
}

fn dispatch(state: &mut State, request: &Seen, public: &[u8], data: &Repository) -> Result<String> {
    ensure!(
        !request.headers.contains_key("transfer-encoding")
            && ["host", "authorization", "content-length"]
                .iter()
                .all(|name| request.headers.get_all(*name).iter().count() <= 1)
    );
    if request.line == EXCHANGE || state.users.contains_key(bearer(request)?) {
        state.reviewer(request, CONTROL, data)
    } else {
        state.installation(request, public, data)
    }
}

#[test]
fn dispatch_scopes_the_shared_listener_to_each_identity() -> Result<()> {
    let mut state = State::default();
    let data = Repository::new();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest("verifier"));
    let mut request = Seen {
        sni: "github.com".into(),
        line: EXCHANGE.into(),
        headers: hyper::HeaderMap::new(),
        body: format!(
            "client_id={CLIENT}&client_secret={SECRET}&code=fixture_{challenge}&code_verifier=verifier&redirect_uri=https%3A%2F%2F{CONTROL}%2Fgithub%2Fcallback&repository_id=1"
        ).into_bytes(),
    };
    request.headers.insert("host", "github.com".parse()?);
    dispatch(&mut state, &request, &[], &data)?;
    let token = state.users.keys().next().unwrap();
    request
        .headers
        .insert("authorization", format!("Bearer {token}").parse()?);
    request.body.clear();
    request.line = "GET /user HTTP/1.1".into();
    request.sni = "api.github.com".into();
    assert!(dispatch(&mut state, &request, &[], &data).is_err());
    request.headers.insert("host", "api.github.com".parse()?);
    assert!(dispatch(&mut state, &request, &[], &data)?.contains("reviewer"));

    request.line = "DELETE /installation/token HTTP/1.1".into();
    assert!(dispatch(&mut state, &request, &[], &data).is_err());
    state.issued = 1;
    state.active.insert("installed".into(), "pull_requests");
    request
        .headers
        .insert("authorization", "Bearer installed".parse()?);
    request.headers.append("host", "foreign.test".parse()?);
    assert!(dispatch(&mut state, &request, &[], &data).is_err());
    request.headers.insert("host", "api.github.com".parse()?);
    assert_eq!(dispatch(&mut state, &request, &[], &data)?, DELETED);
    assert!(dispatch(&mut state, &request, &[], &data).is_err());
    Ok(())
}

#[test]
#[ignore = "installed review service in a networkless parcelavm only"]
fn serve() -> Result<()> {
    let root = Path::new("/run/provider");
    guest(root)?;
    let chain = CertificateDer::pem_reader_iter(admin_file(&root.join("tls.pem"))?)
        .collect::<Result<_, _>>()?;
    let key = PrivateKeyDer::from_pem_reader(private::credential(&root.join("tls.key"))?)?;
    let mut public = Vec::new();
    admin_file(&root.join("app.der"))?.read_to_end(&mut public)?;
    ensure!(
        RSAPublicKey::from_der(&public)
            .is_ok_and(|(tail, key)| tail.is_empty() && (2048..=8192).contains(&key.key_size())),
        "expected the synthetic App's PKCS#1 public key"
    );
    let server = Server::new(TcpListener::bind(("127.0.0.1", 443))?, chain, key)?;
    let data = Repository::new();
    private::write_bytes(&root.join("counts"), b"0 0\n")?;
    let source = format!(
        "GET /repos/acme/shop/git/commits/{} HTTP/1.1",
        data.heads[0]
    );
    let mut reads = 0;
    private::write_bytes(&root.join("head-reads"), b"0\n")?;
    let mut provider = Provider::default();
    let mut racing = BTreeSet::new();
    provider.listen(server, move |state, request| {
        state.dismissed = root.join("dismiss").try_exists()?;
        state.changed = root.join("head").try_exists()?;
        state.lost = root.join("access").try_exists()?;
        state.hold = root.join("hold").try_exists()? && !root.join("release").try_exists()?;
        let before = state.counts();
        let response = dispatch(state, request, &public, &data)?;
        if request.line == source {
            reads += 1;
            private::write_bytes(&root.join("head-reads"), format!("{reads}\n").as_bytes())?;
        }
        // The guest arms this barrier only after both browser offers. Each
        // confirmation has passed the early busy check before GET /user.
        if request.line == USER && root.join("race").try_exists()? {
            ensure!(racing.insert(state.users[bearer(request)?].1.id));
            state.hold_user = Some(Box::new(|| true));
        }
        let (issued, revoked) = state.counts();
        if before != (issued, revoked) {
            private::write_bytes(
                &root.join("counts"),
                format!("{issued} {revoked}\n").as_bytes(),
            )?;
        }
        Ok(response)
    })?;

    private::write_bytes(&root.join("ready"), b"")?;
    let holding = root.join("holding");
    let paired = root.join("paired");
    while !root.join("stop").try_exists()? {
        if root.join("race").try_exists()? {
            if provider.state.lock().unwrap().held.len() == 2 && !paired.try_exists()? {
                private::write_bytes(&paired, b"")?;
            }
        } else if paired.try_exists()? {
            provider.hold_contents(false);
            fs::remove_file(&paired)?;
        } else if provider.holding() {
            if !holding.try_exists()? {
                private::write_bytes(&holding, b"")?;
            }
            if root.join("release").try_exists()? || !root.join("hold").try_exists()? {
                provider.hold_contents(false);
                fs::remove_file(&holding)?;
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    fs::remove_file(root.join("ready"))?;
    if holding.try_exists()? {
        fs::remove_file(holding)?;
    }
    Ok(())
}
