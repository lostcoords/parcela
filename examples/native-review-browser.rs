//! The controller and reviewer identity are synthetic. Only an explicit
//! command from the disposable browser controller starts the fixed guest.
#[cfg(not(all(feature = "native", target_os = "linux", target_arch = "x86_64")))]
fn main() {
    eprintln!("Requires a native Linux x86-64 KVM review fixture");
    std::process::exit(2);
}

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "native_review/capacity.rs"]
mod capacity;
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "common/pki.rs"]
mod pki;
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "native_review/vm.rs"]
pub mod vm;

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use parcela::ingress::{Listener, grant::preview::Launch};
    use std::{
        net::Ipv4Addr,
        sync::Arc,
        time::{Duration, Instant},
    };
    use tokio::{
        io::{AsyncBufReadExt, BufReader},
        net::TcpListener,
    };
    use uuid::Uuid;
    if capacity::command()? {
        return Ok(());
    }
    let [port, control]: [u16; 2] = std::env::args()
        .skip(1)
        .map(|s| s.parse())
        .collect::<Result<Vec<_>, _>>()?
        .try_into()
        .ok()
        .context("supply edge and control ports")?;
    ensure!(
        port >= 1024 && control >= 1024 && port != control,
        "expected two test ports"
    );
    let id = Uuid::new_v4();
    let account = Uuid::new_v4();
    let name = format!("pr-{}.localhost", id.simple());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let certs = pki::server(&[&name], Some("review.localhost"), &provider)?;
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let (listener, registry) = Listener::local(vec![socket], Arc::new(certs), provider)?;
    let claim = registry.reserve(&name, account, id, 32)?;
    let mut serving = tokio::spawn(listener.run());
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    println!("{name}");
    let first = tokio::time::timeout(Duration::from_secs(20), lines.next_line()).await??;
    ensure!(
        first.as_deref() == Some("launch"),
        "expected explicit consent"
    );
    let mut slot = capacity::reserve(id, account)?;
    let mut launch = Launch::local_fixture(id, Uuid::new_v4(), control)?;
    let start = Instant::now();
    let pending = vm::Fixture::start_until(
        id,
        async {
            ensure!(
                matches!(lines.next_line().await?.as_deref(), None | Some("stop")),
                "unexpected command during boot"
            );
            Ok(())
        },
        || println!("booting"),
        Some(&mut slot),
    )
    .await?;
    let Some(mut fixture) = pending else {
        ensure!(registry.retire(&claim), "claim changed");
        println!("cancelled");
        return Ok(());
    };
    // Synthetic positive authorization after boot. No access to GitHub.
    let checked = launch.start_check()?;
    let (mut owner, ticket) = launch.ready(&claim, fixture.channel.clone(), checked)?;
    eprintln!(
        "Verified private guest attached in {}ms",
        start.elapsed().as_millis()
    );
    // A one-way pipe read by the controller, never inherited or logged.
    println!("{}", ticket.into_form_value());
    let mut heartbeat = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            _=heartbeat.tick()=>if !owner.heartbeat(){break},
            outcome=&mut serving=>{outcome??; anyhow::bail!("listener exited")},
            line=lines.next_line()=>match line?.as_deref() {
                Some("refresh") => {
                    let checked=owner.start_check()?;
                    owner.verified(checked)?;
                    println!("checked");
                },
                Some("stop")|None=> break,
                _=>anyhow::bail!("unexpected decision"),
            }
        }
    }
    let stop = Instant::now();
    owner.withdraw().await?;
    slot.drained()?;
    fixture.stop()?;
    drop(fixture);
    slot.finish()?;
    eprintln!(
        "Review withdrawal through verified guest exit in {}ms",
        stop.elapsed().as_millis()
    );
    println!("stopped");
    // Retain the stopped hostname until the browser checks old cookies.
    let _ = tokio::time::timeout(Duration::from_secs(4), lines.next_line()).await;
    ensure!(registry.retire(&claim), "claim changed");
    serving.abort();
    Ok(())
}
