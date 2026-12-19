//! The controller and reviewer identity are synthetic. Only an explicit
//! command from the disposable browser controller starts the fixed guest.
#[cfg(not(all(feature = "native", target_os = "linux", target_arch = "x86_64")))]
fn main() {
    eprintln!("Requires a native Linux x86-64 KVM review fixture");
    std::process::exit(2);
}

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "native_review/capacity.rs"]
pub mod capacity;
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "native_review/control.rs"]
pub mod control;
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "common/pki.rs"]
pub mod pki;
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "native_review/repository.rs"]
pub mod repository;
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "native_review/vm.rs"]
pub mod vm;

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use control::{Command, Confirmed, Control};
    use parcela::{
        ingress::{Listener, grant::preview::Launch},
        process::Signals,
    };
    use std::{
        net::Ipv4Addr,
        sync::Arc,
        time::{Duration, Instant},
    };
    use tokio::{
        io::{AsyncBufReadExt, BufReader},
        net::TcpListener,
    };
    if capacity::command()? {
        return Ok(());
    }
    let [port, control, pull]: [u16; 3] = std::env::args()
        .skip(1)
        .map(|s| s.parse())
        .collect::<Result<Vec<_>, _>>()?
        .try_into()
        .ok()
        .context("supply edge and control ports and fixture PR")?;
    ensure!(
        port >= 1024 && control >= 1024 && port != control,
        "expected two test ports"
    );
    let issuer = pki::authority(Some("review.localhost"))?;
    let mut controller = Control::new(control, u64::from(pull))?;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    // The private pipe is the only link between the synthetic control site
    // and the broker. No decision, cookie or ticket goes to a log.
    println!("ready");
    let Confirmed {
        approval,
        launch: decision,
        login,
    } = tokio::time::timeout(Duration::from_secs(45), async {
        while let Some(line) = lines.next_line().await? {
            if let Some(confirmed) = controller.prepare(Command::parse(&line)?)? {
                return anyhow::Ok(confirmed);
            }
        }
        anyhow::bail!("no confirmed launch")
    })
    .await??;
    let id = decision.run();
    let session = decision.session();
    let account = approval.account;
    let approval_signal = decision.revocation();
    let slot = capacity::reserve(approval)?;
    let mut launch = Launch::local_fixture(id, session, control)?;
    let name = launch.name();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let certs = pki::resolve(&[&name], &issuer, &provider)?;
    drop(issuer);
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let (listener, registry) = Listener::local(vec![socket], Arc::new(certs), provider)?;
    let claim = registry.reserve(&name, account, id, 32)?;
    let mut serving = tokio::spawn(listener.run());
    let signals = Signals::new()?;
    let start = Instant::now();
    let controller = Arc::new(controller);
    let pending = vm::Fixture::start_until(
        controller.clone(),
        decision,
        slot,
        async {
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {
                        if signals.received() != 0 { break; }
                    },
                    _ = login.revoked() => break,
                    _ = approval_signal.revoked() => break,
                    line = lines.next_line() => {
                        let Some(line) = line? else { break };
                        let Command::Stop { proof } = Command::parse(&line)? else {
                            anyhow::bail!("unexpected command during boot");
                        };
                        if controller.owns(proof, session)? { break; }
                        println!("denied");
                    },
                }
            }
            Ok(())
        },
        || println!("booting"),
        vm::Fault::None,
    )
    .await?;
    let Some(mut fixture) = pending else {
        ensure!(registry.retire(&claim), "claim changed");
        println!("cancelled");
        serving.abort();
        return Ok(());
    };
    let mut controller = Arc::into_inner(controller).context("review worker still active")?;
    // A negative first check and a later authorization failure both need
    // verified guest destruction. A failed drain keeps the slot occupied.
    let ready = launch.start_check().and_then(|check| {
        controller.recheck(&mut fixture.decision)?;
        launch.ready(
            &claim,
            fixture.channel.clone(),
            check.cap_at(fixture.decision.valid_until()),
        )
    });
    let (mut owner, ticket) = match ready {
        Ok(ready) => ready,
        Err(error) => {
            ensure!(registry.retire(&claim), "claim changed");
            fixture.stop().await?;
            return Err(error);
        }
    };
    eprintln!(
        "Verified private guest attached in {}ms",
        start.elapsed().as_millis()
    );
    println!("{}", ticket.into_form_value());
    let mut heartbeat = tokio::time::interval(Duration::from_millis(100));
    let result = async {
        loop {
            let line = tokio::select! {
                biased;
                _ = login.revoked() => break,
                _ = approval_signal.revoked() => break,
                _ = heartbeat.tick() => {
                    if signals.received() != 0 || !fixture.decision.live() || !owner.heartbeat() { break; }
                    continue;
                },
                outcome = &mut serving => { outcome??; anyhow::bail!("listener exited") },
                line = lines.next_line() => line?,
            };
            let Some(line) = line else { break };
            match Command::parse(&line)? {
                Command::Refresh => {
                    let check = owner.start_check()?;
                    controller.recheck(&mut fixture.decision)?;
                    owner.verified(check.cap_at(fixture.decision.valid_until()))?;
                    println!("checked");
                }
                Command::Inspect { proof } => println!("{}", controller.inspect(proof)?),
                Command::Stop { proof } => {
                    if controller.owns(proof, session)? {
                        break;
                    }
                    println!("denied");
                }
                Command::LoseAccess => {
                    controller.change(Command::LoseAccess)?;
                    ensure!(
                        controller.recheck(&mut fixture.decision).is_err() && login.ended(),
                        "membership loss not observed"
                    );
                }
                Command::PeerLost => controller.change(Command::PeerLost)?,
                change @ (Command::ChangeHead | Command::Dismiss) => {
                    controller.change(change)?;
                    println!("changed");
                }
                _ => anyhow::bail!("unexpected control action"),
            }
        }
        anyhow::Ok(())
    }
    .await;
    let stop = Instant::now();
    fixture.decision.stop();
    owner.withdraw().await?;
    fixture.stop().await?;
    result?;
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
