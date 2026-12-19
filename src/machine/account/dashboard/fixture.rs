//! Companion to the N12 browser check. A private, empty account and the
//! native loopback listener share this process. No installed services,
//! account credentials or machine CA participate in the test.
use super::{Agent, connection, ipc, policy};
use crate::{
    ingress::{Access, Backend, Channel, Listener, Opening, Publication},
    machine::{account::catalog::Catalog, edge::store::Store},
    state::private,
};
use anyhow::{Result, bail, ensure};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use rustls::{
    crypto::CryptoProvider, pki_types::PrivatePkcs8KeyDer, server::ResolvesServerCertUsingSni,
    sign::CertifiedKey,
};
use serde_json::json;
use std::{
    env, fs,
    net::{Ipv4Addr, Ipv6Addr},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{TcpListener, UnixStream},
    time::{interval, sleep},
};

struct Dashboard(Arc<Agent>);

impl Backend for Dashboard {
    fn open(&self) -> Opening<'_> {
        Box::pin(async {
            let (edge, agent) = UnixStream::pair()?;
            tokio::spawn(connection(self.0.clone(), agent));
            Ok(Box::new(edge) as Channel)
        })
    }
}

fn certificates(
    host: &str,
    provider: &CryptoProvider,
) -> Result<(ResolvesServerCertUsingSni, String, String)> {
    let mut root = CertificateParams::default();
    root.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    root.distinguished_name
        .push(DnType::CommonName, "N12 local fixture");
    root.key_usages.push(KeyUsagePurpose::KeyCertSign);
    let now = time::OffsetDateTime::now_utc();
    root.not_before = now - time::Duration::minutes(1);
    root.not_after = now + time::Duration::minutes(15);
    let ca_key = KeyPair::generate()?;
    let ca = root.self_signed(&ca_key)?;
    let mut params = CertificateParams::new(vec![host.to_owned()])?;
    params.distinguished_name.push(DnType::CommonName, host);
    params.not_before = root.not_before;
    params.not_after = root.not_after;
    params.key_usages.push(KeyUsagePurpose::DigitalSignature);
    params
        .extended_key_usages
        .push(ExtendedKeyUsagePurpose::ServerAuth);
    params.use_authority_key_identifier_extension = true;
    let key = KeyPair::generate()?;
    let cert = params.signed_by(&key, &Issuer::new(root, ca_key))?;
    let mut resolver = ResolvesServerCertUsingSni::new();
    resolver.add(
        host,
        CertifiedKey::from_der(
            vec![cert.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
            provider,
        )?,
    )?;
    Ok((resolver, ca.pem(), cert.pem()))
}

#[tokio::test]
#[ignore = "N12 browser driver with a disposable directory and dedicated loopback port"]
async fn local_dashboard() -> Result<()> {
    let root = PathBuf::from(env::var("PARCELA_TEST_DASHBOARD_DIR")?);
    let port: u16 = env::var("PARCELA_TEST_DASHBOARD_PORT")?.parse()?;
    ensure!(env::var("PARCELA_NO_TRUST")? == "1" && ipc::uid() != 0 && port >= 1024);
    private::existing_directory(&root)?;
    ensure!(root.is_absolute() && fs::read_dir(&root)?.next().is_none());
    let sockets = vec![
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?,
        TcpListener::bind((Ipv6Addr::LOCALHOST, port)).await?,
    ];
    let home = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root.canonicalize()?)?;
    let mut machine = policy::tests::fixture();
    machine.local.port = port;
    machine.edge_uid = ipc::uid();
    let account = &mut machine.accounts[0];
    account.uid = ipc::uid();
    account.gid = fs::metadata(home.path())?.gid();
    account.alias = "local-fixture".into();
    account.login = account.alias.clone();
    account.fixture_state = Some(home.path().join("state"));
    private::directory(&account.state())?;
    Catalog::open(account, true)?;
    let store = Store::fixture(home.path(), &machine)?;
    let account = machine.account(ipc::uid())?;
    let name = store.dashboard(account)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let (resolver, ca, cert) = certificates(&name.hostname, &provider)?;
    let (listener, registry) = Listener::local(sockets, Arc::new(resolver), provider)?;
    let claim = registry.reserve_for(
        &name.hostname,
        account.id,
        name.binding,
        account.streams,
        Some(Access::Dashboard),
    )?;
    let agent = Arc::new(Agent::new(account.clone(), machine));
    let lease = claim.bind(
        Publication {
            run: 1,
            revision: 1,
        },
        Arc::new(Dashboard(agent.clone())),
        Access::Dashboard,
    )?;
    let renew = || -> Result<()> {
        ensure!(lease.renew(), "local dashboard lease expired");
        agent.routes.write().expect("routes").applied(
            ipc::stamp()?,
            Some(name.clone()),
            Default::default(),
            Vec::new(),
        );
        Ok(())
    };
    renew()?;
    let login = agent.launch_dashboard().await?;
    let ready = root.join("ready.json");
    private::write_json(
        &ready,
        &json!({
            "host": name.hostname, "port": port, "origin": name.url(port),
            "launch": login["launch"], "alias": agent.account.alias,
            "ca_pem": ca, "cert_pem": cert,
        }),
    )?;

    // The driver unlinks the private handoff to stop the listener. Bound
    // the lifetime even if the driver disappears before it can clean up.
    let mut heartbeat = interval(Duration::from_millis(200));
    tokio::select! {
        result = listener.run() => { result?; bail!("loopback listener stopped") }
        _ = sleep(Duration::from_secs(600)) => {
            fs::remove_file(&ready)?;
            bail!("local dashboard fixture timed out")
        }
        result = async {
            while ready.try_exists()? {
                heartbeat.tick().await;
                renew()?;
            }
            Ok(())
        } => result,
    }
}
