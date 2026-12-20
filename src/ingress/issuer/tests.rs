use super::*;
use rcgen::{KeyPair, PublicKeyData};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName},
};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::{net::UnixListener, task::JoinHandle};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use uuid::Uuid;

const BINDING: Uuid = Uuid::from_u128(42);
const NAME: &str = "project-k4h7nv2q5z.localhost";

fn provider() -> Arc<CryptoProvider> {
    std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

struct Fixture {
    _dir: TempDir,
    maintenance: PathBuf,
    signer: PathBuf,
    socket: PathBuf,
    anchor: Anchor,
}

fn private(path: &Path) {
    fs::create_dir(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let maintenance = base.join("maintenance");
        let signer = base.join("signer");
        let socket = base.join("issuer.sock");
        private(&maintenance);
        private(&signer);
        let anchor = provision(&maintenance, &signer, files::gid()).unwrap();
        Self {
            _dir: dir,
            maintenance,
            signer,
            socket,
            anchor,
        }
    }

    fn client(&self) -> Client {
        Client::new(self.socket.clone(), files::uid(), self.anchor.clone())
    }

    fn serve(
        &self,
        edge: u32,
        approved: impl Fn(&str, Uuid) -> Result<bool> + Send + Sync + 'static,
    ) -> JoinHandle<Result<()>> {
        let socket = UnixListener::bind(&self.socket).unwrap();
        tokio::spawn(
            Signer::open(&self.signer)
                .unwrap()
                .serve(socket, edge, approved),
        )
    }

    fn issue(&self) -> Certificate {
        let issuer = Signer::open(&self.signer).unwrap();
        let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let signed = issuer
            .sign(
                NAME,
                &key.subject_public_key_info(),
                OffsetDateTime::now_utc(),
            )
            .unwrap();
        Certificate::local(NAME, BINDING, signed, key.into(), &self.anchor, &provider()).unwrap()
    }

    fn roots(&self) -> RootCertStore {
        let mut roots = RootCertStore::empty();
        roots.add(self.anchor.der.clone()).unwrap();
        roots
    }
}

#[test]
fn root_and_signer_remain_separate_across_reconciliation() {
    let f = Fixture::new();
    let root = f.maintenance.join("root.pem");
    let signer = f.signer.join("issuer.pem");
    let maintenance = fs::read(&root).unwrap();
    let online = fs::read(&signer).unwrap();
    let sections = pem::parse_many(&maintenance).unwrap();
    let active = pem::parse_many(&online).unwrap();
    assert_eq!(sections.len(), 2);
    assert_eq!(active.len(), 3);
    assert_ne!(sections[0].contents(), active[0].contents());
    assert_eq!(sections[1].contents(), active[2].contents());
    for path in [&root, &signer] {
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o400);
    }
    let anchor = provision(&f.maintenance, &f.signer, files::gid()).unwrap();
    assert_eq!(f.anchor.fingerprint(), anchor.fingerprint());
    assert_eq!(fs::read(&root).unwrap(), maintenance);
    assert_eq!(fs::read(&signer).unwrap(), online);

    // Interrupted before publishing the signer. Re-running keeps the root.
    fs::remove_file(&signer).unwrap();
    let recovered = provision(&f.maintenance, &f.signer, files::gid()).unwrap();
    assert_eq!(recovered.fingerprint(), anchor.fingerprint());
    assert_ne!(fs::read(&signer).unwrap(), online);
    fs::remove_file(&root).unwrap();
    assert!(provision(&f.maintenance, &f.signer, files::gid()).is_err());
    assert!(!root.exists());
    assert!(f.issue().expires_at() < anchor.expires_at());
}

#[test]
fn public_export_refuses_foreign_material_and_requires_exact_removal() {
    let f = Fixture::new();
    let other = Fixture::new();
    let path = f.socket.with_extension("pem");
    f.anchor.write(&path).unwrap();
    let fingerprint = f.anchor.fingerprint();
    assert_eq!(fingerprint.len(), 64);
    let exported = Anchor::read(&path, files::uid()).unwrap();
    assert_eq!(exported.fingerprint(), fingerprint);
    assert!(!exported.pem().contains("PRIVATE"));
    f.anchor.write(&path).unwrap();
    assert!(other.anchor.write(&path).is_err());
    assert!(Anchor::read(&path, files::uid() + 1).is_err());
    assert!(Anchor::remove_matching(&path, &other.anchor.fingerprint()).is_err());
    assert!(path.exists());
    Anchor::remove_matching(&path, &fingerprint).unwrap();
    assert!(!path.exists());
    fs::write(&path, f.anchor.pem() + &other.anchor.pem()).unwrap();
    assert!(Anchor::read(&path, files::uid()).is_err());
    assert!(Anchor::remove_matching(&path, &fingerprint).is_err());
    assert!(path.exists());
}

#[test]
fn keys_reject_links_tampering_permissions_and_untrusted_ancestors() {
    let f = Fixture::new();
    let path = f.signer.join("issuer.pem");
    let saved = f.signer.join("saved.pem");
    symlink(&f.signer, &f.socket).unwrap();
    assert!(Signer::open(&f.socket).is_err());
    fs::rename(&path, &saved).unwrap();
    symlink(&saved, &path).unwrap();
    assert!(rotate_intermediate(&f.maintenance, &f.signer, files::gid()).is_err());
    assert!(Signer::open(&f.signer).is_err());
    fs::remove_file(&path).unwrap();
    fs::hard_link(&saved, &path).unwrap();
    assert!(Signer::open(&f.signer).is_err());
    fs::remove_file(&saved).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(Signer::open(&f.signer).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&f.signer, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(Signer::open(&f.signer).is_err());
    fs::set_permissions(&f.signer, fs::Permissions::from_mode(0o700)).unwrap();
    let mut parts = pem::parse_many(fs::read(&path).unwrap()).unwrap();
    parts[0] = pem::Pem::new("PRIVATE KEY", KeyPair::generate().unwrap().serialize_der());
    fs::write(&path, pem::encode_many(&parts)).unwrap();
    assert!(Signer::open(&f.signer).is_err());
    assert!(provision(&f.maintenance, &f.signer, files::gid()).is_err());
    assert!(provision(&f.maintenance, &f.maintenance, files::gid()).is_err());
}

#[test]
fn local_signatures_have_one_san_and_end_no_later_than_the_issuer() {
    let f = Fixture::new();
    let signer = Signer::open(&f.signer).unwrap();
    let spki = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
        .unwrap()
        .subject_public_key_info();
    let now = OffsetDateTime::now_utc();
    for invalid in [
        "",
        "localhost",
        "*.localhost",
        "one.two.localhost",
        "a.localhost.",
        "Shop.local",
        "a.example",
        "127.0.0.1",
        "-a.local",
        "a.local:1443",
    ] {
        assert!(signer.sign(invalid, &spki, now).is_err());
    }
    assert!(signer.sign(NAME, b"arbitrary CSR", now).is_err());
    let [leaf, _] = signer.sign(NAME, &spki, now).unwrap();
    let parsed = authority::parse(&leaf).unwrap();
    let period = authority::Validity::of(&parsed);
    assert_eq!(period.end - period.start, 86400);
    assert!(!parsed.is_ca());
    assert_eq!(
        parsed
            .subject_alternative_name()
            .unwrap()
            .unwrap()
            .value
            .general_names
            .len(),
        1
    );
    let expiry = OffsetDateTime::from_unix_timestamp(signer.expires_at()).unwrap();
    let [short, _] = signer
        .sign("one.local", &spki, expiry - time::Duration::seconds(5))
        .unwrap();
    assert_eq!(
        authority::Validity::of(&authority::parse(&short).unwrap()).end,
        signer.expires_at()
    );
    assert!(signer.sign(NAME, &spki, expiry).is_err());
    assert!(
        signer
            .sign(NAME, &spki, now - time::Duration::days(1))
            .is_err()
    );
}

#[tokio::test]
async fn peer_ids_are_checked_in_both_directions_and_jobs_coalesce() {
    let f = Fixture::new();
    let uid = files::uid();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let issuer = f.serve(uid, move |name, binding| {
        count.fetch_add(1, Ordering::Relaxed);
        Ok(name == NAME && binding == BINDING)
    });
    let provider = provider();
    let spoof = Client::new(f.socket.clone(), uid + 1, f.anchor.clone());
    assert!(spoof.issue(NAME, BINDING, &provider).await.is_err());
    let client = f.client();
    assert!(
        client
            .issue("bad.example", BINDING, &provider)
            .await
            .is_err()
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let (a, b) = tokio::join!(
        client.issue(NAME, BINDING, &provider),
        client.issue(NAME, BINDING, &provider)
    );
    assert!(Arc::ptr_eq(&a.unwrap().key(), &b.unwrap().key()));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert!(
        client
            .issue("other.localhost", BINDING, &provider)
            .await
            .is_err()
    );
    assert!(
        client
            .issue("unapproved.local", BINDING, &provider)
            .await
            .is_err()
    );

    let other = Fixture::new();
    let wrong_root = Client::new(f.socket.clone(), uid, other.anchor);
    assert!(wrong_root.issue(NAME, BINDING, &provider).await.is_err());
    issuer.abort();
    let _ = issuer.await;
    let separate = Fixture::new();
    let blocked = separate.serve(uid + 1, |_, _| Ok(true));
    assert!(
        separate
            .client()
            .issue(NAME, BINDING, &provider)
            .await
            .is_err()
    );
    blocked.abort();
}

async fn handshake(
    certs: Arc<Certificates>,
    roots: RootCertStore,
    name: &'static str,
) -> Result<Vec<CertificateDer<'static>>> {
    let server = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_cert_resolver(certs);
    let client = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let server = TlsAcceptor::from(Arc::new(server));
    let client = TlsConnector::from(Arc::new(client));
    let (one, two) = tokio::io::duplex(64 * 1024);
    let (_, tls) = tokio::try_join!(
        server.accept(one),
        client.connect(ServerName::try_from(name)?, two)
    )?;
    Ok(tls.get_ref().1.peer_certificates().unwrap().to_vec())
}

#[tokio::test]
async fn tls_survives_signer_loss_rotates_chains_and_refuses_unknown_or_retired_names() {
    let f = Fixture::new();
    let certs = Arc::new(Certificates::default());
    let slot = certs.reserve(NAME, BINDING).unwrap();
    assert!(slot.renewal_due());
    assert!(certs.reserve(NAME, BINDING).is_err());
    assert!(handshake(certs.clone(), f.roots(), NAME).await.is_err());
    let original = f.issue();
    let expires_at = original.expires_at();
    slot.install(original).unwrap();
    assert!(!slot.renewal_due());
    assert_eq!(slot.status(), Status::Ready { expires_at });
    let before = handshake(certs.clone(), f.roots(), NAME).await.unwrap();
    assert_eq!(before.len(), 2);
    assert!(
        handshake(certs.clone(), f.roots(), "other.localhost")
            .await
            .is_err()
    );
    assert!(
        handshake(certs.clone(), RootCertStore::empty(), NAME)
            .await
            .is_err()
    );
    assert!(slot.renew(&f.client(), &provider()).await.is_err());
    assert!(slot.renewal_due());
    assert_eq!(slot.status(), Status::RenewalPending { expires_at });
    assert_eq!(
        handshake(certs.clone(), f.roots(), NAME).await.unwrap(),
        before
    );
    rotate_intermediate(&f.maintenance, &f.signer, files::gid()).unwrap();
    slot.install(f.issue()).unwrap();
    let after = handshake(certs.clone(), f.roots(), NAME).await.unwrap();
    assert_ne!(after[0], before[0]);
    assert_ne!(after[1], before[1]);
    assert!(certs.remove(&slot));
    let replacement = certs.reserve(NAME, BINDING).unwrap();
    assert!(slot.install(f.issue()).is_err());
    assert!(!certs.remove(&slot));
    assert_eq!(slot.status(), Status::Retired);
    assert_eq!(replacement.status(), Status::Unavailable);
    assert!(handshake(certs.clone(), f.roots(), NAME).await.is_err());
}

#[tokio::test]
async fn stale_or_malformed_requests_never_reach_the_signer_or_reauthorize_a_name() {
    use std::sync::atomic::AtomicBool;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixStream,
    };
    let f = Fixture::new();
    let allow = Arc::new(AtomicBool::new(true));
    let authorized = allow.clone();
    let issuer = f.serve(files::uid(), move |name, binding| {
        Ok(name == NAME && binding == BINDING && authorized.load(Ordering::SeqCst))
    });
    let invalid = [
        vec![2, 1, b'x', 0],
        vec![1, 255, b'a'],
        vec![1, 255, 0xff],
        vec![1; 513],
        [&[1, 11], b"web.example".as_slice(), b"bad-key"].concat(),
    ];
    for request in invalid {
        let mut socket = UnixStream::connect(&f.socket).await.unwrap();
        socket.write_all(&request).await.unwrap();
        socket.shutdown().await.unwrap();
        let mut out = Vec::new();
        let _ = socket.read_to_end(&mut out).await;
        assert!(out.is_empty());
    }
    let client = f.client();
    let certs = Certificates::default();
    let slot = certs.reserve(NAME, BINDING).unwrap();
    slot.renew(&client, &provider()).await.unwrap();
    assert!(slot.current().is_some());
    allow.store(false, Ordering::SeqCst);
    assert!(slot.renew(&client, &provider()).await.is_err());
    assert!(slot.current().is_none());
    assert_eq!(slot.status(), Status::Retired);
    assert!(!slot.renewal_due());
    assert!(slot.install(f.issue()).is_err());
    issuer.abort();
}

fn ca(name: &str, depth: u8) -> rcgen::CertificateParams {
    use rcgen::{BasicConstraints, DnType, IsCa, KeyUsagePurpose};
    let mut ca = rcgen::CertificateParams::default();
    ca.distinguished_name.push(DnType::CommonName, name);
    ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(depth));
    ca.key_usages.push(KeyUsagePurpose::KeyCertSign);
    ca
}

#[tokio::test]
async fn operator_rotation_replaces_the_served_chain_even_when_the_leaf_is_identical() {
    use rcgen::{CertificateParams, Issuer};
    const APP: &str = "shop.dev.example";
    let f = Fixture::new();
    let root = ca("Test operator", 1);
    let key = KeyPair::generate().unwrap();
    let root_der = root.self_signed(&key).unwrap();
    let authority = Issuer::new(root, key);
    let mut trust = RootCertStore::empty();
    trust.add(root_der.der().clone()).unwrap();

    let mut intermediate = ca("Test intermediary", 0);
    let signing_key = KeyPair::generate().unwrap();
    let initial = intermediate.signed_by(&signing_key, &authority).unwrap();
    intermediate.serial_number = Some(42.into());
    let replacement = intermediate.signed_by(&signing_key, &authority).unwrap();
    let issuer = Issuer::new(intermediate, signing_key);
    let key = KeyPair::generate().unwrap();
    let wildcard = CertificateParams::new(vec!["*.dev.example".into()]).unwrap();
    let leaf = wildcard.signed_by(&key, &issuer).unwrap();

    let chain = f.socket.with_extension("chain");
    let secret = f.socket.with_extension("key");
    let operator = Operator {
        scope: Scope::Children("dev.example".into()),
        chain: chain.clone(),
        key: secret.clone(),
        owner_uid: files::uid(),
    };
    files::write(
        &secret,
        key.serialize_pem().as_bytes(),
        files::Access::Private(files::uid()),
        false,
    )
    .unwrap();
    fs::write(&chain, leaf.pem() + &initial.pem()).unwrap();
    let certs = Arc::new(Certificates::operator());
    let slot = certs.reserve(APP, BINDING).unwrap();
    slot.load_operator(&operator, &trust, &provider())
        .await
        .unwrap();
    let first = handshake(certs.clone(), trust.clone(), APP).await.unwrap();
    assert_eq!(first[1], *initial.der());
    for wrong in [
        "another.example",
        "nested.shop.dev.example",
        "dev.example",
        "foo.localhost",
    ] {
        assert!(operator.load(wrong, BINDING, &trust, &provider()).is_err());
    }
    assert!(
        handshake(certs.clone(), trust.clone(), "other.dev.example")
            .await
            .is_err()
    );

    fs::write(&chain, leaf.pem() + &replacement.pem()).unwrap();
    slot.load_operator(&operator, &trust, &provider())
        .await
        .unwrap();
    let second = handshake(certs.clone(), trust.clone(), APP).await.unwrap();
    assert_eq!(first[0], second[0]);
    assert_ne!(first[1], second[1]);
    assert_eq!(second[1], *replacement.der());

    let extra = CertificateParams::new(vec![APP.into(), "other.example".into()])
        .unwrap()
        .signed_by(&key, &issuer)
        .unwrap();
    let mut expired = wildcard.clone();
    expired.not_after = OffsetDateTime::now_utc() - time::Duration::seconds(2);
    let stale = expired.signed_by(&key, &issuer).unwrap();
    let wrong = wildcard
        .signed_by(&KeyPair::generate().unwrap(), &issuer)
        .unwrap();
    for invalid in [
        leaf.pem(),
        leaf.pem() + &initial.pem() + &replacement.pem(),
        extra.pem() + &initial.pem(),
        stale.pem() + &initial.pem(),
        wrong.pem() + &initial.pem(),
    ] {
        fs::write(&chain, invalid).unwrap();
        assert!(
            slot.load_operator(&operator, &trust, &provider())
                .await
                .is_err()
        );
        assert!(matches!(slot.status(), Status::RenewalPending { .. }));
        assert_eq!(
            handshake(certs.clone(), trust.clone(), APP).await.unwrap(),
            second
        );
    }
    fs::write(&chain, leaf.pem() + &replacement.pem()).unwrap();
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(operator.load(APP, BINDING, &trust, &provider()).is_err());
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o400)).unwrap();
    assert!(
        slot.load_operator(&operator, &f.roots(), &provider())
            .await
            .is_err()
    );
    assert_eq!(slot.status(), Status::Retired);
    assert!(handshake(certs, trust, APP).await.is_err());
}

#[test]
fn unrelated_issuers_cannot_reuse_a_local_reservation() {
    let f = Fixture::new();
    let different = Fixture::new();
    let certs = Certificates::default();
    let slot = certs.reserve(NAME, BINDING).unwrap();
    slot.install(f.issue()).unwrap();
    assert!(slot.install(different.issue()).is_err());
    assert_eq!(slot.status(), Status::Retired);
    assert!(certs.get(NAME).is_none());
}

pub(super) fn issued() -> Certificate {
    Fixture::new().issue()
}

#[test]
fn independent_path_validation_enforces_ca_dns_and_ip_constraints() {
    // Exercise the CA extension apart from the signer's even narrower exact
    // reservation check. These keys belong only to this isolated fixture.
    let f = Fixture::new();
    let bundle = pem::parse_many(fs::read(f.signer.join("issuer.pem")).unwrap()).unwrap();
    let key = KeyPair::try_from(bundle[0].contents()).unwrap();
    let intermediate = CertificateDer::from(bundle[1].contents());
    let issuer = rcgen::Issuer::from_ca_cert_der(&intermediate, key).unwrap();
    let roots = f.roots();
    let provider = provider();
    for (name, valid) in [
        (NAME, true),
        ("project.local", true),
        ("other.example", false),
        ("evillocalhost", false),
        ("127.0.0.1", false),
        ("::1", false),
    ] {
        let leaf = rcgen::CertificateParams::new(vec![name.into()])
            .unwrap()
            .signed_by(&KeyPair::generate().unwrap(), &issuer)
            .unwrap();
        let cert = webpki::EndEntityCert::try_from(leaf.der()).unwrap();
        assert_eq!(
            cert.verify_for_usage(
                provider.signature_verification_algorithms.all,
                &roots.roots,
                std::slice::from_ref(&intermediate),
                rustls::pki_types::UnixTime::now(),
                webpki::KeyUsage::server_auth(),
                None,
                None
            )
            .is_ok(),
            valid,
            "{name}"
        );
    }
}

#[tokio::test]
async fn database_unavailable_keeps_valid_material_until_recovery_or_confirmed_denial() {
    use rusqlite::{Connection, OpenFlags, params};
    let f = Fixture::new();
    let db = f.socket.with_extension("sqlite");
    let connection = Connection::open(&db).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE reservation(name TEXT PRIMARY KEY, binding BLOB, enrolled INTEGER)",
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO reservation VALUES(?, ?, 1)",
            params![NAME, BINDING.as_bytes()],
        )
        .unwrap();
    drop(connection);
    let source = db.clone();
    let signer = f.serve(files::uid(), move |name, binding| {
        let storage = Connection::open_with_flags(&source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(storage.query_row(
            "SELECT EXISTS(SELECT 1 FROM reservation WHERE name=? AND binding=? AND enrolled=1)",
            params![name, binding.as_bytes()],
            |row| row.get(0),
        )?)
    });
    let client = f.client();
    let certs = Certificates::default();
    let slot = certs.reserve(NAME, BINDING).unwrap();
    slot.renew(&client, &provider()).await.unwrap();
    let before = slot.current().unwrap();
    let offline = db.with_extension("offline");
    fs::rename(&db, &offline).unwrap();
    assert!(slot.renew(&client, &provider()).await.is_err());
    assert!(matches!(slot.status(), Status::RenewalPending { .. }));
    assert!(Arc::ptr_eq(&before, &slot.current().unwrap()));
    assert!(slot.renewal_due());
    fs::rename(&offline, &db).unwrap();
    slot.renew(&client, &provider()).await.unwrap();
    assert!(!Arc::ptr_eq(&before, &slot.current().unwrap()));
    assert!(matches!(slot.status(), Status::Ready { .. }));
    Connection::open(&db)
        .unwrap()
        .execute("UPDATE reservation SET enrolled=0", [])
        .unwrap();
    assert!(slot.renew(&client, &provider()).await.is_err());
    assert_eq!(slot.status(), Status::Retired);
    assert!(certs.get(NAME).is_none());
    signer.abort();
}

#[tokio::test]
async fn delayed_denial_and_removal_cannot_withdraw_a_new_binding_at_the_same_name() {
    use std::sync::{Mutex, mpsc};
    let f = Fixture::new();
    let client = Arc::new(f.client());
    let certs = Certificates::default();
    let old = certs.reserve(NAME, BINDING).unwrap();
    let next = Uuid::new_v4();
    let started = Arc::new(tokio::sync::Notify::new());
    let blocked = started.clone();
    let (tx, rx) = mpsc::channel();
    let rx = Mutex::new(rx);
    let signer = f.serve(files::uid(), move |name, binding| {
        if binding == BINDING {
            blocked.notify_one();
            rx.lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(2))?;
            return Ok(false);
        }
        Ok(name == NAME && binding == next)
    });
    let delayed = tokio::spawn({
        let slot = old.clone();
        let client = client.clone();
        async move { slot.renew(&client, &provider()).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    assert!(certs.remove(&old));
    let fresh = certs.reserve(NAME, next).unwrap();
    assert_eq!(fresh.binding(), next);
    fresh.renew(&client, &provider()).await.unwrap();
    tx.send(()).unwrap();
    assert!(delayed.await.unwrap().is_err());
    assert!(!certs.remove(&old));
    assert!(fresh.install(f.issue()).is_err());
    assert!(matches!(fresh.status(), Status::Ready { .. }));
    assert!(certs.get(NAME).is_some());
    signer.abort();
}

#[tokio::test]
async fn same_slot_renewals_observe_a_newer_revocation_after_a_delayed_success() {
    use std::sync::{Mutex, mpsc};
    let f = Fixture::new();
    let client = Arc::new(f.client());
    let slot = Certificates::default().reserve(NAME, BINDING).unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let blocked = started.clone();
    let (tx, rx) = mpsc::channel();
    let rx = Mutex::new(rx);
    let calls = AtomicUsize::new(0);
    let signer = f.serve(files::uid(), move |_, _| {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            blocked.notify_one();
            rx.lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(2))?;
            return Ok(true);
        }
        Ok(false)
    });
    let renew = || {
        let client = client.clone();
        let target = slot.clone();
        tokio::spawn(async move { target.renew(&client, &provider()).await })
    };
    let first = renew();
    tokio::time::timeout(std::time::Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    let second = renew();
    tokio::task::yield_now().await;
    tx.send(()).unwrap();
    assert!(first.await.unwrap().is_ok());
    assert!(second.await.unwrap().is_err());
    assert_eq!(slot.status(), Status::Retired);
    signer.abort();
}

#[test]
fn listener_namespaces_and_exact_control_policy_are_disjoint() {
    let local = Certificates::default();
    let lan = Certificates::lan();
    let external = Certificates::operator();
    for (index, name) in [NAME, "shop.local", "shop.dev.example"].iter().enumerate() {
        for (listener, certs) in [&local, &lan, &external].into_iter().enumerate() {
            assert_eq!(certs.reserve(name, BINDING).is_ok(), index == listener);
        }
    }
    assert!(local.reserve("other.localhost", Uuid::nil()).is_err());
    assert!(external.reserve("*.dev.example", BINDING).is_err());
    assert!(external.reserve("127.0.0.1", BINDING).is_err());
    let f = Fixture::new();
    let root = ca("Exact control test", 0);
    let root_key = KeyPair::generate().unwrap();
    let anchor = root.self_signed(&root_key).unwrap();
    let issuer = rcgen::Issuer::new(root, root_key);
    let mut roots = RootCertStore::empty();
    roots.add(anchor.der().clone()).unwrap();
    let key = KeyPair::generate().unwrap();
    const CONTROL: &str = "review.dev.example";
    let op = Operator {
        scope: Scope::Exact(CONTROL.into()),
        chain: f.socket.with_extension("pem"),
        key: f.socket.with_extension("key"),
        owner_uid: files::uid(),
    };
    files::write(
        &op.key,
        key.serialize_pem().as_bytes(),
        files::Access::Private(files::uid()),
        false,
    )
    .unwrap();
    for (names, requested, accepted) in [
        (vec![CONTROL], CONTROL, true),
        (vec!["*.dev.example"], CONTROL, false),
        (vec![CONTROL, "*.review.dev.example"], CONTROL, false),
        (
            vec!["*.review.dev.example"],
            "app.review.dev.example",
            false,
        ),
        (
            vec!["app.review.dev.example"],
            "app.review.dev.example",
            false,
        ),
    ] {
        let params =
            rcgen::CertificateParams::new(names.into_iter().map(str::to_owned).collect::<Vec<_>>())
                .unwrap();
        fs::write(&op.chain, params.signed_by(&key, &issuer).unwrap().pem()).unwrap();
        assert_eq!(
            op.load(requested, BINDING, &roots, &provider()).is_ok(),
            accepted
        );
    }
}

#[test]
fn maintenance_preflight_authenticates_keys_and_reports_expiry_without_writes()
-> Result<(), anyhow::Error> {
    let fixture = Fixture::new();
    let second = Fixture::new();
    let path = fixture.signer.join("issuer.pem");
    let original = fs::read(&path)?;
    let fingerprint = fixture.anchor.fingerprint();
    let inspect = |signer: &Path, root: &str, now| {
        inspect_intermediate(&fixture.maintenance, signer, files::gid(), root, now)
    };
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let expires = inspect(&fixture.signer, &fingerprint, now)?;
    assert!(expires > now);
    assert_eq!(inspect(&fixture.signer, &fingerprint, expires)?, expires);
    assert!(inspect(&fixture.signer, &second.anchor.fingerprint(), now).is_err());
    assert!(inspect(&second.signer, &fingerprint, now).is_err());
    assert!(inspect(&fixture.signer, &fingerprint, fixture.anchor.expires_at()).is_err());
    assert_eq!(fs::read(path)?, original);
    Ok(())
}

#[cfg(feature = "private-ingress")]
#[tokio::test]
async fn embedded_material_stays_pinned_to_one_name_slot_and_trust_store() -> Result<()> {
    use rcgen::{CertificateParams, Issuer};
    const DEVICE: &str = "parcela-abcdefghij234567.tail-test.ts.net";
    let root = ca("Private test root", 1);
    let key = KeyPair::generate()?;
    let mut trust = RootCertStore::empty();
    trust.add(root.self_signed(&key)?.der().clone())?;
    let signer = Issuer::new(root, key);
    let certs = Arc::new(Certificates::operator());
    let slot = certs.reserve(DEVICE, BINDING)?;
    let load = |hosts: Vec<String>, roots: &RootCertStore| -> Result<()> {
        let key = KeyPair::generate()?;
        let leaf = CertificateParams::new(hosts)?.signed_by(&key, &signer)?;
        slot.load_embedded(
            leaf.pem().as_bytes(),
            key.serialize_pem().as_bytes(),
            roots,
            &provider(),
        )
    };
    load(vec![DEVICE.into()], &trust)?;
    let original = handshake(certs.clone(), trust.clone(), DEVICE)
        .await
        .unwrap();
    for denied in [
        vec!["*.tail-test.ts.net".into()],
        vec!["alias.tail-test.ts.net".into()],
        vec![DEVICE.into(), "alias.tail-test.ts.net".into()],
    ] {
        assert!(load(denied, &trust).is_err());
        assert!(matches!(slot.status(), Status::RenewalPending { .. }));
        assert_eq!(
            handshake(certs.clone(), trust.clone(), DEVICE)
                .await
                .unwrap(),
            original
        );
    }
    load(vec![DEVICE.into()], &trust)?;
    assert_ne!(
        handshake(certs, trust.clone(), DEVICE).await.unwrap(),
        original
    );
    assert!(load(vec![DEVICE.into()], &RootCertStore::empty()).is_err());
    assert_eq!(slot.status(), Status::Retired);
    assert!(load(vec![DEVICE.into()], &trust).is_err());
    Ok(())
}

#[cfg(feature = "private-ingress")]
#[tokio::test]
async fn embedded_cross_signed_chain_uses_the_full_verified_path() -> Result<()> {
    use rcgen::{CertificateParams, Issuer};

    const DEVICE: &str = "parcela-abcdefghij234567.tail-test.ts.net";
    let older = ca("Older root", 3);
    let older_key = KeyPair::generate()?;
    let older_cert = older.self_signed(&older_key)?;
    let older = Issuer::new(older, older_key);

    // A client can trust the newer root directly or via its cross-sign.
    let newer = ca("Newer root", 2);
    let newer_key = KeyPair::generate()?;
    let newer_cert = newer.self_signed(&newer_key)?;
    let cross = newer.signed_by(&newer_key, &older)?;
    let newer = Issuer::new(newer, newer_key);
    let intermediate = ca("Intermediate CA", 1);
    let ca_key = KeyPair::generate()?;
    let middle = intermediate.signed_by(&ca_key, &newer)?;
    let intermediate = Issuer::new(intermediate, ca_key);
    let issuer = ca("Issuing CA", 0);
    let signing_key = KeyPair::generate()?;
    let issued = issuer.signed_by(&signing_key, &intermediate)?;
    let signer = Issuer::new(issuer, signing_key);
    let key = KeyPair::generate()?;
    let leaf = CertificateParams::new(vec![DEVICE.into()])?.signed_by(&key, &signer)?;

    let mut direct = RootCertStore::empty();
    direct.add(newer_cert.der().clone())?;
    let mut both = direct.clone();
    both.add(older_cert.der().clone())?;
    let mut legacy = RootCertStore::empty();
    legacy.add(older_cert.der().clone())?;

    let certs = Arc::new(Certificates::operator());
    let slot = certs.reserve(DEVICE, BINDING)?;
    let load = |chain: &str, roots| {
        slot.load_embedded(
            chain.as_bytes(),
            key.serialize_pem().as_bytes(),
            roots,
            &provider(),
        )
    };
    let short = leaf.pem() + &issued.pem() + &middle.pem();
    let full = short.clone() + &cross.pem();
    for invalid in [
        leaf.pem() + &middle.pem() + &issued.pem() + &cross.pem(),
        leaf.pem() + &issued.pem() + &cross.pem(),
        short.clone() + &newer_cert.pem(),
        full.clone() + &older_cert.pem(),
        full.clone() + &cross.pem(),
    ] {
        assert!(load(&invalid, &both).is_err());
    }
    assert!(load(&full, &direct).is_err());
    load(&full, &both)?;
    let expected = [
        leaf.der().clone(),
        issued.der().clone(),
        middle.der().clone(),
        cross.der().clone(),
    ];
    for trust in [direct.clone(), legacy] {
        assert_eq!(handshake(certs.clone(), trust, DEVICE).await?, expected);
    }
    // Removing the selected anchor must retire the old slot, even when
    // a shorter path would still work for some clients.
    assert!(load(&full, &direct).is_err());
    assert_eq!(slot.status(), Status::Retired);
    Ok(())
}
