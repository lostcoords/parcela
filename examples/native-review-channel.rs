//! Trusted, offline Gate E VM check. Never runs user input.
#[cfg(not(all(feature = "native", target_os = "linux", target_arch = "x86_64")))]
fn main() {
    eprintln!("Requires the native Linux x86-64 KVM review fixture");
    std::process::exit(2);
}

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "native_review/vm.rs"]
mod vm;

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    use anyhow::{Context, Result, ensure};
    use parcela::{
        ingress::{Backend, Channel},
        review::channel::{MAX_STREAMS, ReviewChannel},
    };
    use serde_json::Value;
    use std::{
        io,
        time::{Duration, Instant},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        task::JoinSet,
        time::{sleep, timeout},
    };
    use uuid::Uuid;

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

    async fn response(stream: Channel) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        stream.take(512 * 1024).read_to_end(&mut data).await?;
        ensure!(data.starts_with(b"HTTP/1.1 200 "), "bad response");
        let start = data
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .context("missing body")?
            + 4;
        Ok(data.split_off(start))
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

    let mut first = vm::Fixture::start(Uuid::new_v4()).await?;
    let backend = &first.channel;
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
    first.stop()?;
    println!(
        "PASS WebSocket echo, withdrawal and verified QEMU exit in {} ms",
        start.elapsed().as_millis()
    );

    let mut second = vm::Fixture::start(Uuid::new_v4()).await?;
    let mut active = get(&second.channel, "/events").await?;
    until(&mut active, b"data: ready\n\n").await?;
    let other = api(&second.channel).await?;
    ensure!(
        other["launch"]
            .as_str()
            .is_some_and(|value| value != marker)
            && other["cancelled"] == false
            && other["state"] == serde_json::json!([false, false, false])
    );
    second.interrupt()?;
    timeout(LIMIT, second.channel.closed()).await?;
    ensure!(active.read_u8().await.is_err() && second.channel.open().await.is_err());
    second.stop()?;
    println!("PASS no file, SQLite row or environment marker reused and peer loss closed streams");
    vm::Fixture::reject_guest_open().await?;
    println!("PASS broker rejected a guest-initiated OPEN while QEMU remained alive");
    Ok(())
}
