//! Fixed, offline KVM test fixture. Never invoked by a Parcela CLI.
#[cfg(not(all(feature = "native", target_os = "linux", target_arch = "x86_64")))]
fn main() {
    eprintln!("Requires the native Linux x86-64 KVM review fixture");
    std::process::exit(2);
}

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use parcela::{
        environment::supervisor::{self, Supervisor},
        process::VerifiedListener,
        review::channel::{APP_PORT, serve_guest},
    };
    use std::{fs, path::Path, time::Duration};
    use tokio::time::{interval, timeout};

    let boot = fs::read_to_string("/proc/cmdline")?;
    ensure!(
        std::env::args_os().len() == 1
            && boot
                .split_whitespace()
                .any(|s| s == "parcela_review_fixture")
            && fs::read_dir("/sys/class/net")?.count() == 1
            && Path::new("/sys/class/net/lo").exists()
            && Path::new("/dev/vport0p1").exists()
            && !Path::new("/usr/bin/parcela").exists()
            && !Path::new("/usr/bin/caddy").exists(),
        "requires the isolated review guest"
    );
    if boot.split_whitespace().any(|s| s == "unsolicited_open") {
        // Deliberately invert the first OPEN from a real guest. Keep the
        // port alive until the broker has detected the protocol violation.
        use std::io::{Read, Write};
        let mut port = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/vport0p1")?;
        port.write_all(b"PRVW0001")?;
        let mut challenge = [0; 32];
        port.read_exact(&mut challenge)?;
        port.write_all(&challenge)?;
        let mut open = [0; 23];
        port.read_exact(&mut open)?;
        port.write_all(&open)?;
        return std::future::pending().await;
    }
    let recipe = supervisor::literal(
        "app",
        &["/usr/bin/python3".into(), "-ISB".into(), "/app.py".into()],
        &[("PORT".into(), APP_PORT.to_string())].into(),
        Path::new("/app"),
    );
    let mut supervisor = Supervisor::new(vec![recipe], Path::new("/runtime"))?;
    let mut tick = interval(Duration::from_millis(40));
    let listener = timeout(Duration::from_secs(5), async {
        loop {
            tick.tick().await;
            supervisor.tick(|_| Ok(()))?;
            let app = supervisor
                .children()
                .remove("app")
                .context("app not started")?;
            let identity = app.identity.context("app exited")?;
            if let Some(listener) = VerifiedListener::pin(&identity, APP_PORT)? {
                break anyhow::Ok(listener);
            }
        }
    })
    .await??;
    let channel = serve_guest(&listener);
    tokio::pin!(channel);
    let result = loop {
        tokio::select! {
            result = &mut channel => break result,
            _ = tick.tick() => {
                supervisor.tick(|_| Ok(()))?;
                ensure!(supervisor.finished().is_none(), "app exited");
            }
        }
    };
    supervisor.stop();
    while supervisor.finished().is_none() {
        tick.tick().await;
        supervisor.tick(|_| Ok(()))?;
    }
    result?;
    Ok(())
}
