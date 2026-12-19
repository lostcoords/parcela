//! Trusted, offline Gate E VM check. Never runs user input.
#[cfg(not(all(feature = "native", target_os = "linux", target_arch = "x86_64")))]
fn main() {
    eprintln!("Requires the native Linux x86-64 KVM review fixture");
    std::process::exit(2);
}

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "native_review/capacity.rs"]
pub mod capacity;
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "native_review/control.rs"]
pub mod control;
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "native_review/repository.rs"]
pub mod repository;
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "native_review/vm.rs"]
pub mod vm;

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    use anyhow::{Context, Result, ensure};
    use parcela::review::sandbox::Guest;
    use parcela::{
        ingress::{Backend, Channel},
        review::channel::{MAX_STREAMS, ReviewChannel},
    };
    use repository::Fault;
    use serde_json::Value;
    use std::sync::Arc;
    use std::{
        io,
        time::{Duration, Instant},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        task::JoinSet,
        time::{sleep, timeout},
    };

    const HOST: &str = "shop.preview.example";
    const LIMIT: Duration = Duration::from_secs(2);

    async fn get(backend: &ReviewChannel, path: &str) -> Result<Channel> {
        let mut stream = backend.open().await?;
        stream
            .write_all(
                format!("GET {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await?;
        Ok(stream)
    }

    async fn response_with_status(stream: Channel, status: u16) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        stream.take(512 * 1024).read_to_end(&mut data).await?;
        ensure!(
            data.starts_with(format!("HTTP/1.1 {status} ").as_bytes()),
            "bad response"
        );
        let start = data
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .context("missing body")?
            + 4;
        Ok(data.split_off(start))
    }

    async fn response(stream: Channel) -> Result<Vec<u8>> {
        response_with_status(stream, 200).await
    }

    async fn api(backend: &ReviewChannel) -> Result<Value> {
        let body = response(get(backend, "/api").await?).await?;
        Ok(serde_json::from_slice(&body)?)
    }

    async fn until(stream: &mut Channel, marker: &[u8]) -> Result<()> {
        let mut data = Vec::new();
        while !data.ends_with(marker) {
            ensure!(data.len() < 4096, "missing stream marker");
            data.push(stream.read_u8().await?);
        }
        Ok(())
    }

    async fn fill(backend: &ReviewChannel) -> Result<Channel> {
        let mut held = Vec::new();
        for _ in 0..MAX_STREAMS {
            held.push(backend.open().await?);
        }
        ensure!(matches!(backend.open().await, Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        drop(held);
        timeout(LIMIT, async {
            loop {
                match backend.open().await {
                    Ok(stream) => return Ok(stream),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        sleep(Duration::from_millis(5)).await
                    }
                    Err(e) => return Err(e),
                }
            }
        })
        .await?
        .map_err(Into::into)
    }

    async fn guest(pull: u64, fault: Fault) -> Result<(Arc<control::Control>, Guest)> {
        let mut control = control::Control::new(14443, pull, fault)?;
        let confirmed = control.channel_fixture()?;
        let slot = capacity::reserve(confirmed.approval)?;
        let control = Arc::new(control);
        let mut guest = vm::start_until(
            control.clone(),
            confirmed.launch,
            slot,
            std::future::pending(),
            || {},
        )
        .await?
        .context("unexpected boot cancellation")?;
        ensure!(
            guest.channel().is_err(),
            "channel usable before post-boot approval"
        );
        control.recheck(&mut guest)?;
        Ok((control, guest))
    }

    fn exact(reply: &Value, pull: u64) -> Result<()> {
        ensure!(
            reply["source"] == repository::Source::new(pull)?.code
                && reply["pull"] == pull
                && reply["uid"] == 1501
                && reply["state"] == serde_json::json!([false, false, false]),
            "wrong revision, privilege or initial state"
        );
        Ok(())
    }

    if capacity::command()? {
        return Ok(());
    }
    let (_owner, first) = guest(42, Fault::None).await?;
    let backend = &first.channel()?;
    exact(&api(backend).await?, 42)?;
    println!("PASS verified PR 42 Python and binary seed under UID 1501 in empty scratch");
    let mut slow = fill(backend).await?;
    println!("PASS {MAX_STREAMS} streams, refusal at capacity, cancellation and reuse");

    slow.write_all(
        format!("GET /large HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await?;
    until(&mut slow, b"\r\n\r\nx").await?;
    let mut events = get(backend, "/events").await?;
    until(&mut events, b"data: ready\n\n").await?;
    let mut tasks = JoinSet::new();
    for index in 0..8 {
        let backend = backend.clone();
        tasks.spawn(async move {
            let path = format!("/asset/{index}");
            let body = response(get(&backend, &path).await?).await?;
            ensure!(body == path.as_bytes(), "misdelivered asset");
            anyhow::Ok(())
        });
    }
    while let Some(result) = tasks.join_next().await {
        result??;
    }
    until(&mut events, b": heartbeat\n\n").await?;
    println!("PASS eight barrier-synchronized assets and live SSE beside a stalled 8 MiB download");
    drop(slow);
    let start = Instant::now();
    drop(events);
    timeout(LIMIT, async {
        while api(backend).await?["cancelled"] != true {
            sleep(Duration::from_millis(20)).await;
        }
        anyhow::Ok(())
    })
    .await??;
    println!(
        "PASS guest app observed cancellation in {} ms",
        start.elapsed().as_millis()
    );

    let mut post = backend.open().await?;
    let data = "A".repeat(256 * 1024);
    post.write_all(format!("POST /api?x=%2F HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", data.len()).as_bytes()).await?;
    post.write_all(data.as_bytes()).await?;
    post.shutdown().await?;
    let echo: Value = serde_json::from_slice(&response(post).await?)?;
    ensure!(
        echo["path"] == "/api?x=%2F"
            && echo["method"] == "POST"
            && echo["host"] == HOST
            && echo["body"] == data
    );
    ensure!(echo["state"] == serde_json::json!([true, true, true]));
    let marker = echo["launch"].as_str().context("missing guest marker")?;
    println!("PASS 256 KiB upload, half close, streamed response and escaped query");

    let mut websocket = backend.open().await?;
    websocket.write_all(format!("GET /ws HTTP/1.1\r\nHost: {HOST}\r\nOrigin: https://{HOST}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").as_bytes()).await?;
    until(&mut websocket, b"HTTP/1.1 101 ").await?;
    until(&mut websocket, b"\r\n\r\n").await?;
    websocket
        .write_all(&[0x81, 0x82, 1, 2, 3, 4, b'o' ^ 1, b'k' ^ 2])
        .await?;
    let mut frame = [0; 4];
    websocket.read_exact(&mut frame).await?;
    ensure!(frame == [0x81, 2, b'o', b'k']);
    let start = Instant::now();
    backend.close();
    timeout(LIMIT, backend.closed()).await?;
    ensure!(!backend.available() && backend.open().await.is_err());
    ensure!(websocket.read_u8().await.is_err());
    first.stop().await?;
    println!(
        "PASS WebSocket echo, withdrawal and verified QEMU exit in {} ms",
        start.elapsed().as_millis()
    );

    let (_owner2, second) = guest(43, Fault::None).await?;
    let backend = &second.channel()?;
    let mut active = get(backend, "/events").await?;
    until(&mut active, b"data: ready\n\n").await?;
    let other = api(backend).await?;
    exact(&other, 43)?;
    ensure!(other["source"] != echo["source"]);
    ensure!(
        other["launch"]
            .as_str()
            .is_some_and(|value| value != marker)
            && other["cancelled"] == false
            && other["state"] == serde_json::json!([false, false, false])
    );
    capacity::interrupt(second.decision().run())?;
    timeout(LIMIT, backend.closed()).await?;
    ensure!(active.read_u8().await.is_err() && backend.open().await.is_err());
    second.stop().await?;
    println!("PASS no file, SQLite row or environment marker reused and peer loss closed streams");

    let (_index_owner, index) = guest(44, Fault::StaticSite).await?;
    let backend = &index.channel()?;
    for path in ["/", "/index.html", "/?file=app.py", "/index.html?x=%2F"] {
        ensure!(response(get(backend, path).await?).await? == repository::INDEX);
    }
    for (path, content_type, body) in [
        ("/", "text/html; charset=utf-8", repository::INDEX),
        (
            "/assets/app.mjs?v=44",
            "text/javascript; charset=utf-8",
            repository::MODULE,
        ),
        (
            "/assets/theme.css",
            "text/css; charset=utf-8",
            repository::STYLE,
        ),
        ("/assets/cards/tag.svg", "image/svg+xml", repository::ICON),
    ] {
        ensure!(response(get(backend, path).await?).await? == body);
        let mut head = backend.open().await?;
        head.write_all(
            format!("HEAD {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await?;
        until(&mut head, b"HTTP/1.1 200 ").await?;
        until(&mut head, b"X-Content-Type-Options: nosniff\r\n").await?;
        until(
            &mut head,
            format!("Content-Type: {content_type}\r\n").as_bytes(),
        )
        .await?;
        until(
            &mut head,
            format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes(),
        )
        .await?;
        ensure!(head.read(&mut [0]).await? == 0, "unexpected HEAD body");
    }
    for path in [
        "/app.py",
        "/assets/",
        "/assets/cards/",
        "/assets%2Fapp.mjs",
        "/assets/cards/../theme.css",
        "/assets//theme.css",
        "/assets/theme.css.map",
        "/preview/",
        "/preview/index.html",
        "//index.html",
        "/%69ndex.html",
        "/../index.html",
    ] {
        ensure!(
            response_with_status(get(backend, path).await?, 404)
                .await?
                .is_empty()
        );
    }
    index.stop().await?;
    println!(
        "PASS static site served the exact approved HTML, module, CSS and nested image for GET and HEAD"
    );

    let (_missing_owner, missing) = guest(45, Fault::MissingIndex).await?;
    let mut check = timeout(LIMIT, missing.channel()?.open()).await??;
    let mut marker = [0; 8];
    timeout(LIMIT, check.read_exact(&mut marker)).await??;
    ensure!(&marker == b"NOINDEX!", "missing index rejection");
    missing.stop().await?;
    println!("PASS guest refused a valid export missing index.html before writing files");

    let (_owner3, bad) = guest(42, Fault::Open).await?;
    let backend = &bad.channel()?;
    ensure!(
        matches!(timeout(LIMIT, backend.open()).await?, Err(e) if e.kind() == io::ErrorKind::ConnectionAborted)
    );
    timeout(LIMIT, backend.closed()).await?;
    ensure!(!backend.available() && bad.alive());
    bad.stop().await?;
    println!("PASS broker rejected a guest-initiated OPEN while QEMU remained alive");
    let (owner, refusal) = guest(42, Fault::Digest).await?;
    let retained = refusal.channel()?;
    let mut diagnostic = timeout(LIMIT, retained.open()).await??;
    let mut marker = [0; 8];
    timeout(LIMIT, diagnostic.read_exact(&mut marker)).await??;
    ensure!(&marker == b"BADHASH!", "missing source digest rejection");
    println!("PASS guest refused mismatched source digest before writing files");

    // Dropping the authority ends only the login. Keep the guest, a
    // channel clone and the open diagnostic stream. No controller loop
    // calls recheck, revoke, close or stop before observing withdrawal.
    let login = refusal.decision().session_revocation();
    let decision = refusal.decision().revocation();
    ensure!(retained.available() && !login.ended() && !decision.ended());
    drop(owner);
    ensure!(
        login.ended() && !decision.ended(),
        "expected login-only revocation"
    );
    timeout(LIMIT, retained.closed())
        .await
        .context("retained channel outlived login")?;
    ensure!(
        timeout(LIMIT, diagnostic.read_u8()).await?.is_err()
            && retained.open().await.is_err()
            && !retained.available()
            && !decision.ended()
            && refusal.alive(),
        "login loss did not close the retained backend independently"
    );
    refusal.stop().await?;
    println!("PASS login loss closed a retained channel and stream before guest shutdown");
    Ok(())
}
