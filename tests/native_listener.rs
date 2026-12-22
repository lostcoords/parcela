//! The fixture re-executes this test binary as a supervised service with an
//! empty environment. No shell, lsof, ps or external server is needed.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use parcela::process::{Identity, OwnedChild, VerifiedListener, tree};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::process::CommandExt,
    process::{ChildStdin, ChildStdout, Command, Stdio},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const FIXTURE: &str = "PARCELA_TEST_NATIVE_LISTENER";
const MAIN: &str = "verify_accepted_connection_in_supervised_group";

fn fixture_command() -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", MAIN, "--nocapture", "--test-threads=1"]);
    command
        .env_clear()
        .env("PATH", "/nonexistent")
        .env(FIXTURE, "worker");
    command
}

// A free ephemeral IPv4 port can already have another process on ::1,
// and vice versa. Select the test port before exercising the real pin.
// Never retry or weaken a failed ownership check.
fn fixture_listener(address: &str) -> TcpListener {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    let address: SocketAddr = address.parse().unwrap();
    if address.port() != 0 || !address.ip().is_loopback() {
        return TcpListener::bind(address).unwrap();
    }
    let other = if address.is_ipv4() {
        IpAddr::V6(Ipv6Addr::LOCALHOST)
    } else {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    };
    for _ in 0..16 {
        let listener = TcpListener::bind(address).unwrap();
        match TcpListener::bind((other, listener.local_addr().unwrap().port())) {
            Ok(_) => return listener,
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(error) => panic!("cannot check the other loopback address: {error}"),
        }
    }
    panic!("no free dual-stack fixture port");
}

fn fixture(role: &str) {
    if role == "parent" {
        assert!(fixture_command().status().unwrap().success());
        return;
    }
    let mut sockets: Vec<TcpListener> = Vec::new();
    let mut held = None;
    println!("reply ready");
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        if line == "close" {
            sockets.clear();
            println!("reply closed");
        } else if line == "hold" {
            println!("reply accepting");
            held = Some(sockets.last().unwrap().accept().unwrap().0);
            println!("reply held");
        } else if line == "release" {
            let mut stream = held.take().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            assert_eq!(stream.read(&mut [0]).unwrap(), 0);
            println!("reply empty");
        } else if line == "serve" {
            println!("reply accepting");
            let (mut stream, _) = sockets.last().unwrap().accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut byte = [0];
            match stream.read(&mut byte).unwrap() {
                0 => println!("reply empty"),
                _ => {
                    stream.write_all(&byte).unwrap();
                    println!("reply echoed");
                }
            }
        } else {
            let listener = fixture_listener(&line);
            let port = listener.local_addr().unwrap().port();
            sockets.push(listener);
            println!("reply {port}");
        }
    }
}

struct Server {
    root: Identity,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    _child: OwnedChild,
    dir: tempfile::TempDir,
}

impl Server {
    fn new(role: &str) -> Self {
        Self::with_stderr(role, Stdio::inherit())
    }

    fn with_stderr(role: &str, stderr: Stdio) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut child = fixture_command()
            .env(FIXTURE, role)
            .stderr(stderr)
            .current_dir(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut server = Self {
            root: Identity::read(child.id()).unwrap().unwrap(),
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            _child: OwnedChild::from_child(child),
            dir,
        };
        assert_eq!(server.read(), "ready");
        server
    }

    fn read(&mut self) -> String {
        for line in (&mut self.output).lines() {
            if let Some((_, value)) = line.unwrap().split_once("reply ") {
                return value.to_owned();
            }
        }
        panic!("fixture exited without replying");
    }

    fn request(&mut self, command: &str) -> String {
        writeln!(self.input, "{command}").unwrap();
        self.read()
    }

    fn bind(&mut self, address: &str) -> u16 {
        self.request(address).parse().unwrap()
    }

    fn pin(&self, port: u16) -> VerifiedListener {
        VerifiedListener::pin(&self.root, port).unwrap().unwrap()
    }

    async fn echo(&mut self, proof: &VerifiedListener) {
        assert_eq!(self.request("serve"), "accepting");
        let mut stream = proof.connect().await.unwrap();
        proof.verify_connected(&stream).unwrap();
        stream.write_all(b"Z").await.unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), b'Z');
        assert_eq!(self.read(), "echoed");
    }
}

#[tokio::test]
async fn verify_accepted_connection_in_supervised_group() {
    if let Ok(role) = std::env::var(FIXTURE) {
        fixture(&role);
        return;
    }
    for role in ["worker", "parent"] {
        let mut service = Server::new(role);
        let port = service.bind("127.0.0.1:0");
        let members = tree(std::slice::from_ref(&service.root)).unwrap();
        assert!(members.contains(&service.root));
        assert_eq!(members.len(), if role == "worker" { 1 } else { 2 });
        let proof = service.pin(port);
        assert!(proof.address().is_ipv4());
        for _ in 0..32 {
            service.echo(&proof).await;
        }
        drop(service);
        assert!(proof.revalidate().is_err());
    }
}

#[tokio::test]
async fn both_families_are_part_of_the_pinned_identity() {
    let mut service = Server::new("worker");
    let port = service.bind("[::1]:0");
    let v6 = service.pin(port);
    assert!(v6.address().is_ipv6());
    service.echo(&v6).await;
    assert_eq!(service.bind(&format!("127.0.0.1:{port}")), port);
    assert!(v6.revalidate().is_err());
    let both = service.pin(port);
    assert!(both.address().is_ipv4());
    service.echo(&both).await;
}

#[test]
fn every_listener_must_belong_to_the_saved_group() {
    let mut service = Server::new("worker");
    let port = service.bind("127.0.0.1:0");
    let proof = service.pin(port);
    let _foreign = TcpListener::bind(("::1", port)).unwrap();
    assert!(proof.revalidate().is_err());
    assert!(VerifiedListener::pin(&service.root, port).is_err());
    assert!(VerifiedListener::pin(&Server::new("worker").root, port).is_err());
}

#[test]
fn a_sibling_in_the_service_group_is_not_a_descendant() {
    let mut service = Server::new("worker");
    let original = service.bind("127.0.0.1:0");
    let listener = fixture_listener("127.0.0.1:0");
    let port = listener.local_addr().unwrap().port();
    let mut sibling = fixture_command()
        .current_dir(service.dir.path())
        .process_group(service.root.pid as i32)
        .stderr(std::os::fd::OwnedFd::from(listener))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(sibling.stdout.take().unwrap());
    assert!(
        (&mut output)
            .lines()
            .any(|line| line.unwrap().contains("reply ready"))
    );
    let result = VerifiedListener::pin(&service.root, port);
    drop(sibling.stdin.take());
    assert!(sibling.wait().unwrap().success());
    assert!(result.is_err(), "{result:?}");
    service.pin(original).revalidate().unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn reject_an_ipv4_mapped_ipv6_listener() {
    let mut service = Server::new("worker");
    let port = service.bind("[::ffff:127.0.0.1]:0");
    let error = VerifiedListener::pin(&service.root, port).unwrap_err();
    assert!(error.to_string().contains("unsafe listener"), "{error}");
}

#[test]
fn replacing_a_listener_invalidates_an_already_accepted_stream() {
    let mut service = Server::new("worker");
    let port = service.bind("127.0.0.1:0");
    let proof = service.pin(port);
    assert_eq!(service.request("hold"), "accepting");
    let stream = TcpStream::connect(proof.address()).unwrap();
    assert_eq!(service.read(), "held");
    proof.verify_connected(&stream).unwrap();
    assert_eq!(service.request("close"), "closed");
    assert_eq!(service.bind(&proof.address().to_string()), port);
    assert!(proof.verify_connected(&stream).is_err());
    #[cfg(target_os = "macos")]
    assert!(service.pin(port).verify_connected(&stream).is_err());
    drop(stream);
    assert_eq!(service.request("release"), "empty");
}

#[tokio::test]
async fn an_already_bound_socket_can_become_a_conflicting_listener() {
    let mut service = Server::new("worker");
    let port = service.bind("127.0.0.1:0");
    let other = tokio::net::TcpSocket::new_v6().unwrap();
    other
        .bind((std::net::Ipv6Addr::LOCALHOST, port).into())
        .unwrap();
    let proof = service.pin(port);
    proof.revalidate().unwrap();
    // No new socket allocation between the two checks. A generation
    // counter alone cannot stand in for a fresh listener observation.
    let _second = other.listen(1).unwrap();
    assert!(proof.revalidate().is_err());
}

#[tokio::test]
async fn distinct_sockets_sharing_one_address_are_ambiguous() {
    let service = Server::new("worker");
    let bind = |port| {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_reuseport(true).unwrap();
        socket.bind(([127, 0, 0, 1], port).into()).unwrap();
        socket.listen(1).unwrap()
    };
    let first = bind(0);
    let port = first.local_addr().unwrap().port();
    let _other = bind(port);
    let err = VerifiedListener::pin(&service.root, port).unwrap_err();
    assert!(err.to_string().contains("multiple TCP sockets"), "{err}");
}

#[test]
fn pid_or_port_alone_never_restores_an_old_publication() {
    let mut service = Server::new("worker");
    let port = service.bind("127.0.0.1:0");
    let original = service.pin(port);
    let saved = serde_json::to_vec(original.stamp()).unwrap();
    let durable: parcela::process::ListenerStamp = serde_json::from_slice(&saved).unwrap();
    assert_eq!(service.pin(port).stamp(), &durable);
    for (key, wrong) in [
        ("birth", serde_json::json!(1)),
        ("boot", serde_json::json!("old")),
    ] {
        let mut identity = serde_json::to_value(&service.root).unwrap();
        identity[key] = wrong;
        let stale = serde_json::from_value(identity).unwrap();
        assert!(VerifiedListener::pin(&stale, port).is_err());
        assert!(tree(&[stale]).unwrap().is_empty());
    }
    assert_eq!(service.request("close"), "closed");
    assert!(
        VerifiedListener::pin(&service.root, port)
            .unwrap()
            .is_none()
    );
    assert_eq!(service.bind(&format!("127.0.0.1:{port}")), port);
    assert!(original.revalidate().is_err());
    let replacement = service.pin(port);
    assert_ne!(replacement.stamp(), &durable);
    replacement.revalidate().unwrap();
}

#[tokio::test]
async fn a_foreign_replacement_receives_no_request_bytes() {
    let mut service = Server::new("worker");
    let port = service.bind("127.0.0.1:0");
    let proof = service.pin(port);
    assert_eq!(service.request("close"), "closed");
    let foreign = TcpListener::bind(proof.address()).unwrap();
    assert!(proof.connect().await.is_err());
    let client = TcpStream::connect(proof.address()).unwrap();
    let (mut accepted, _) = foreign.accept().unwrap();
    assert!(proof.verify_connected(&client).is_err());
    drop(client);
    accepted
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    assert_eq!(accepted.read(&mut [0]).unwrap(), 0);
}

#[test]
fn a_shared_listener_does_not_prove_who_accepted_the_connection() {
    // Keep the listener open in both processes. Give the supervised child
    // an inherited copy and have the *other* process accept this client.
    let listener = fixture_listener("127.0.0.1:0");
    let duplicate = std::os::fd::OwnedFd::from(listener.try_clone().unwrap());
    let service = Server::with_stderr("worker", duplicate.into());
    let proof = service.pin(listener.local_addr().unwrap().port());
    let client = TcpStream::connect(proof.address()).unwrap();
    let (_other_process, _) = listener.accept().unwrap();
    let err = proof.verify_connected(&client).unwrap_err();
    assert!(
        err.to_string().contains("no supervised file descriptor"),
        "{err}"
    );
    proof.revalidate().unwrap();
}

#[tokio::test]
async fn a_udp_descriptor_with_identical_addresses_is_not_the_tcp_stream() {
    let mut service = Server::new("worker");
    let port = service.bind("127.0.0.1:0");
    let proof = service.pin(port);
    assert_eq!(service.request("serve"), "accepting");
    let stream = proof.connect().await.unwrap();
    let udp = std::net::UdpSocket::bind(stream.local_addr().unwrap()).unwrap();
    udp.connect(stream.peer_addr().unwrap()).unwrap();
    let err = proof.verify_connected(&udp).unwrap_err();
    assert!(err.to_string().contains("descriptor"), "{err}");
    drop(stream);
    assert_eq!(service.read(), "empty");
}

#[tokio::test]
async fn a_queued_connection_is_not_an_owned_file_descriptor() {
    let mut service = Server::new("worker");
    let port = service.bind("127.0.0.1:0");
    let error = service.pin(port).connect().await.unwrap_err();
    assert!(error.to_string().contains("no accepted socket"), "{error}");
    assert_eq!(service.request("serve"), "accepting");
    assert_eq!(service.read(), "empty");
}

// This test must be run explicitly inside a private network namespace.
// Never bind wildcard addresses in the host's network namespace.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires unshare -Urn with only the test loopback interface"]
fn reject_real_wildcards_in_a_disposable_network_namespace() {
    require_private_network();
    for address in ["0.0.0.0:0", "[::]:0"] {
        let mut service = Server::new("worker");
        let port = service.bind(address);
        let err = VerifiedListener::pin(&service.root, port).unwrap_err();
        assert!(err.to_string().contains("unsafe listener"), "{err}");
    }
    let mut service = Server::new("worker");
    let port = service.bind("[::1]:0");
    let proof = service.pin(port);
    assert_eq!(service.bind(&format!("0.0.0.0:{port}")), port);
    assert!(proof.revalidate().is_err());
    assert!(VerifiedListener::pin(&service.root, port).is_err());
}

#[cfg(target_os = "linux")]
fn require_private_network() {
    let interfaces = std::fs::read_to_string("/proc/net/dev").unwrap();
    let names: Vec<_> = interfaces
        .lines()
        .skip(2)
        .map(|s| s.split_once(':').unwrap().0.trim())
        .collect();
    assert_eq!(names, ["lo"]);
    assert_ne!(
        std::fs::read_link("/proc/self/ns/net")
            .unwrap()
            .to_str()
            .unwrap(),
        std::env::var("PARCELA_HOST_NETNS").unwrap()
    );
}

// Launched twice concurrently by scripts/check-native-listener. The private
// tmpfs is shared by two unprivileged UIDs only within the test namespaces.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires two subordinate UIDs in scripts/check-native-listener"]
async fn concurrent_accounts_in_a_disposable_network_namespace() {
    use std::{fs, os::unix::fs::MetadataExt, path::Path, time::Instant};
    require_private_network();
    let uid = fs::metadata("/proc/self").unwrap().uid();
    let (mine, theirs, conflict, other) = match uid {
        1001 => (35601, 35602, "127.0.0.1:35603", 1002),
        1002 => (35602, 35601, "[::1]:35603", 1001),
        _ => panic!("unexpected test UID {uid}"),
    };
    let barrier = |phase: &str| {
        fs::File::create_new(format!("{uid}-{phase}")).unwrap();
        let peer = format!("{other}-{phase}");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !Path::new(&peer).exists() {
            assert!(Instant::now() < deadline, "other UID failed at {phase}");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(fs::metadata(peer).unwrap().uid(), other);
    };
    let mut service = Server::new("parent");
    assert_eq!(service.bind(&format!("127.0.0.1:{mine}")), mine);
    let proof = service.pin(mine);
    service.echo(&proof).await;
    assert_eq!(service.bind(conflict), 35603);
    barrier("bound");
    let members = tree(std::slice::from_ref(&service.root)).unwrap();
    assert_eq!(members.len(), 2);
    assert!(members.contains(&service.root));
    for port in [theirs, 35603] {
        let err = VerifiedListener::pin(&service.root, port).unwrap_err();
        assert!(err.to_string().contains("unverified owner"), "{err}");
    }
    proof.revalidate().unwrap();
    barrier("verified");
}

#[tokio::test]
#[ignore = "requires Node in scripts/check-native-listener"]
async fn accept_handoff_to_a_node_cluster_worker() {
    use std::{collections::BTreeSet, fs, time::Instant};
    #[cfg(target_os = "linux")]
    require_private_network();
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("server.cjs"),
        r#"
        const cluster = require("node:cluster");
        if (cluster.isPrimary) {
            const deadline = setTimeout(() => process.exit(1), 10000);
            let ready = 0;
            cluster.on("listening", (_, {port}) => {
                if (++ready === 2) {
                    clearTimeout(deadline);
                    console.log(port);
                }
            });
            cluster.fork();
            cluster.fork();
        } else {
            require("node:http").createServer((_, res) => {
                res.end(String(process.pid));
            }).listen(0, "127.0.0.1");
        }
    "#,
    )
    .unwrap();
    let mut child = Command::new(std::env::var_os("PARCELA_TEST_NODE").unwrap())
        .arg("server.cjs")
        .current_dir(dir.path())
        .env_clear()
        .env("PATH", "/nonexistent")
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = BufReader::new(child.stdout.take().unwrap());
    let child = OwnedChild::from_child(child);
    let port = output.lines().next().unwrap().unwrap().parse().unwrap();
    let root = Identity::read(child.id()).unwrap().unwrap();
    let proof = VerifiedListener::pin(&root, port).unwrap().unwrap();
    let mut workers = BTreeSet::new();
    let mut times = Vec::new();
    let descriptors = || fs::read_dir("/dev/fd").unwrap().count();
    let request = || async {
        let start = Instant::now();
        let mut stream = proof.connect().await.unwrap();
        let elapsed = start.elapsed().as_micros();
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        tokio::time::timeout(Duration::from_secs(2), stream.read_to_string(&mut response))
            .await
            .unwrap()
            .unwrap();
        assert!(response.starts_with("HTTP/1.1 200"));
        let pid = response
            .split_once("\r\n\r\n")
            .unwrap()
            .1
            .parse::<u32>()
            .unwrap();
        (pid, elapsed)
    };
    for _ in 0..20 {
        request().await;
    }
    let before = descriptors();
    for _ in 0..1_000 {
        let (pid, elapsed) = request().await;
        workers.insert(pid);
        times.push(elapsed);
    }
    for _ in 0..16 {
        // Exercise descriptor churn while other handoffs are being checked.
        let (a, b, c, d) = tokio::join!(request(), request(), request(), request());
        for (pid, _) in [a, b, c, d] {
            assert!(workers.contains(&pid), "unexpected cluster worker");
        }
    }
    let after = descriptors();
    assert_eq!(workers.len(), 2);
    assert!(after <= before, "FD count grew from {before} to {after}");
    times.sort_unstable();
    eprintln!(
        "1,000 verified Node HTTP connections, p95 {} µs, {before} → {after} descriptors",
        times[949]
    );
    let members = tree(&[root]).unwrap();
    assert!(
        workers
            .iter()
            .all(|pid| members.iter().any(|member| member.pid == *pid))
    );
    drop(child);
    let deadline = Instant::now() + Duration::from_secs(2);
    while members.iter().any(Identity::alive) {
        assert!(Instant::now() < deadline, "Node fixture survived shutdown");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(proof.revalidate().is_err());
    TcpListener::bind(proof.address()).unwrap();
}
