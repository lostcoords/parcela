use super::*;
use crate::ingress::{Backend, Lease, Opening, Publication, issuer};
use std::{fs, os::unix::fs::DirBuilderExt, path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
    time::{sleep, timeout},
};
use uuid::Uuid;

const ACCOUNT: Uuid = Uuid::from_u128(1234);
const BINDING: Uuid = Uuid::from_u128(5678);
const LOCAL: &str = "web-shop-k4h7nv2q5z.localhost";
const LAN: &str = "web-shop-k4h7nv2q5z.local";
const FIRST: Publication = Publication {
    run: 1,
    revision: 1,
};
const PORT: u16 = 34577;

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn registry() -> (Registry, ServerLifetime) {
    let (edge, lifetime) = Edge::new(PORT, Arc::new(Certificates::default()), provider()).unwrap();
    (edge.routes, lifetime)
}

fn claim(registry: &Registry, access: Access) -> Claim {
    registry
        .reserve_for(LOCAL, ACCOUNT, BINDING, 1, Some(access))
        .unwrap()
}

#[test]
fn only_an_assigned_live_local_app_can_lend_its_origin_and_limits() -> Result<()> {
    let (private, _lifetime) = registry();
    for access in [Access::Local, Access::Dashboard, Access::Paired] {
        let (local, _local_server) = registry();
        let owner = claim(&local, access);
        assert!(alias(&private, LAN, &local, &owner).is_err());
        let app = owner.bind(FIRST, Arc::new(App), access)?;
        if access != Access::Local {
            assert!(alias(&private, LAN, &local, &owner).is_err());
            continue;
        }
        for invalid in [
            LOCAL,
            "other.local",
            "a.b.local",
            "web-shop-k4h7nv2q5z.example",
        ] {
            assert!(alias(&private, invalid, &local, &owner).is_err());
        }
        let (impostor, _impostor_server) = registry();
        let other = claim(&impostor, access);
        let _other = other.bind(FIRST, Arc::new(App), access)?;
        assert!(alias(&private, LAN, &local, &other).is_err());
        let reserved = alias(&private, LAN, &local, &owner)?;
        assert!(alias(&private, LAN, &local, &owner).is_err());
        let entry = private.entry(LAN).unwrap();
        assert!(Arc::ptr_eq(
            &local.entry(LOCAL).unwrap().limits,
            &entry.limits
        ));
        assert_eq!((entry.id, entry.account), (BINDING, ACCOUNT));
        assert!(reserved.bind(FIRST, Arc::new(App), Access::Local).is_err());
        assert!(
            reserved
                .bind(FIRST, Arc::new(App), Access::Dashboard)
                .is_err()
        );
        let wrong_run = Publication { run: 2, ..FIRST };
        assert!(
            reserved
                .bind(wrong_run, Arc::new(App), Access::Paired)
                .is_err()
        );
        let publication = reserved.bind(FIRST, Arc::new(App), Access::Paired)?;
        let Binding::Lan(target) = &entry.binding else {
            unreachable!()
        };
        assert!(
            target
                .admit(
                    LAN.into(),
                    Ipv4Addr::new(192, 168, 5, 11),
                    &entry.reservation
                )
                .is_none()
        );
        drop(publication);
        let next = Publication {
            revision: 2,
            ..FIRST
        };
        assert!(reserved.bind(next, Arc::new(App), Access::Paired).is_err());
        assert!(private.forget_durable(&reserved));
        let fresh = alias(&private, LAN, &local, &owner)?;
        assert!(!private.forget_durable(&reserved));
        assert!(private.forget_durable(&fresh));
        drop(app);
        assert!(alias(&private, LAN, &local, &owner).is_err());
    }
    Ok(())
}

// Exercise the real TLS/HTTP admission path without a separate backend listener.
struct App;

impl Backend for App {
    fn open(&self) -> Opening<'_> {
        Box::pin(async {
            let (client, mut app) = tokio::io::duplex(4096);
            tokio::spawn(async move {
                let mut data = Vec::new();
                while !data.ends_with(b"\r\n\r\n") && data.len() < 4096 {
                    data.push(app.read_u8().await.unwrap());
                }
                let headers = String::from_utf8(data).unwrap().to_ascii_lowercase();
                assert!(headers.contains("x-forwarded-for: 192.168.5.11\r\n"));
                assert!(!headers.contains("__host-parcela-"));
                if headers.starts_with("get /stream ") {
                    app.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 80\r\n\r\nping")
                        .await
                        .unwrap();
                    let _ = app.read_u8().await;
                } else {
                    app.write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                        .await
                        .unwrap();
                }
            });
            Ok(Box::new(client) as crate::ingress::Channel)
        })
    }
}

async fn until(app: &Lease, route: Option<&Lease>, done: impl Fn() -> bool) -> Result<()> {
    timeout(Duration::from_secs(15), async {
        while !done() {
            assert!(app.renew(), "lost original local publication");
            if let Some(route) = route {
                assert!(route.renew(), "lost private publication");
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await?;
    Ok(())
}

async fn establish(ad: &Advertisement, app: &Lease) -> Result<()> {
    until(app, None, || ad.ready() || !ad.live()).await?;
    ensure!(ad.ready(), "mDNS unavailable: {:?}", ad.failure());
    Ok(())
}

#[tokio::test]
#[ignore = "only scripts/check-native-lan sets up the required disposable network and private bus"]
async fn scoped_tls_and_mdns() -> Result<()> {
    let original = std::env::var("PARCELA_TEST_HOST_NETNS")?;
    ensure!(Path::new(&original) != fs::read_link("/proc/self/ns/net")?);
    ensure!(std::env::current_dir()? == Path::new("/tmp/work"));
    let status = fs::read_to_string("/proc/self/status")?;
    ensure!(status.contains("Uid:\t1001\t1001\t1001\t1001\n"));
    ensure!(status.contains("CapEff:\t0000000000000000\n"));
    let network = Network {
        interface: "fixture".into(),
        address: Ipv4Addr::new(192, 168, 5, 10),
        prefix: 24,
    };
    let certificates = Arc::new(Certificates::lan());
    let listen = |link: &Network| Listener::bind(link, PORT, certificates.clone(), provider());
    assert!(
        listen(&Network {
            prefix: 25,
            ..network.clone()
        })
        .is_err()
    );
    assert!(
        listen(&Network {
            interface: "other".into(),
            ..network.clone()
        })
        .is_err()
    );
    let listener = listen(&network)?;
    assert!(listen(&network).is_err());
    let (local, _local_server) = registry();
    let owner = claim(&local, Access::Local);
    let app = owner.bind(FIRST, Arc::new(App), Access::Local)?;
    let reserve = |listener: &Listener| -> Result<_> {
        let claim = listener.reserve(LAN, &local, &owner)?;
        let lease = claim.bind(FIRST, Arc::new(App), Access::Paired)?;
        Ok((claim, lease))
    };
    let (old, route) = reserve(&listener)?;
    assert!(listener.advertise(LAN).is_err());

    let root = Path::new("/tmp/work/root");
    let issuer = Path::new("/tmp/work/issuer");
    for path in [root, issuer] {
        fs::DirBuilder::new().mode(0o700).create(path)?;
    }
    let anchor = issuer::provision(root, issuer, 1001)?;
    fs::write("ca.pem", anchor.pem())?;
    let ipc = std::env::current_dir()?.join("issuer.sock");
    let socket = UnixListener::bind(&ipc)?;
    let signer = tokio::spawn(
        issuer::Signer::open(issuer)?.serve(socket, 1001, |name, id| {
            Ok(name == LAN && matches!(id, BINDING | ACCOUNT))
        }),
    );
    let client = issuer::Client::new(ipc, 1001, anchor);
    let unrelated = certificates.reserve(LAN, ACCOUNT)?;
    unrelated.renew(&client, &provider()).await?;
    assert!(listener.advertise(LAN).is_err());
    assert!(certificates.remove(&unrelated));
    let slot = certificates.reserve(LAN, BINDING)?;
    slot.renew(&client, &provider()).await?;
    let ad = listener.advertise(LAN)?;
    assert!(listener.advertise(LAN).is_err());
    establish(&ad, &app).await?;
    // A fixed test-only browser grant is scoped to the first visitor IP.
    let _grant = route.approve("192.168.5.11", &"a".repeat(32), Duration::from_secs(30))?;
    fs::write("ready", "")?;
    until(&app, Some(&route), || Path::new("withdraw").exists()).await?;
    ad.withdraw().await?;
    assert!(!route.witness().live());
    fs::write("withdrawn", "")?;

    until(&app, None, || Path::new("conflict").exists()).await?;
    let (_, collision) = reserve(&listener)?;
    let ad = listener.advertise(LAN)?;
    until(&app, None, || !ad.live() && !collision.witness().live()).await?;
    assert_eq!(ad.failure(), Some("mdns_conflict"));
    assert!(!collision.witness().live());
    drop(ad);
    fs::write("refused", "")?;
    until(&app, None, || Path::new("resume").exists()).await?;

    let (_, route) = reserve(&listener)?;
    let ad = listener.advertise(LAN)?;
    establish(&ad, &app).await?;
    assert!(!listener.retire(&old));
    let _grant = route.approve("192.168.5.11", &"b".repeat(32), Duration::from_secs(30))?;
    fs::write("reactivated", "")?;
    until(&app, None, || !listener.live() && !ad.live()).await?;
    assert!(!route.witness().live());
    ad.withdraw().await?;
    drop(listener);
    fs::write("offline", "")?;
    until(&app, None, || Path::new("restart").exists()).await?;

    let listener = listen(&network)?;
    let (_, route) = reserve(&listener)?;
    let ad = listener.advertise(LAN)?;
    establish(&ad, &app).await?;
    fs::write("restarted", "")?;
    until(&app, None, || !ad.live() && !route.witness().live()).await?;
    assert_eq!(ad.failure(), Some("mdns_unavailable"));
    assert!(!route.witness().live());
    assert!(listener.live());
    assert!(app.witness().live());
    signer.abort();
    Ok(())
}
