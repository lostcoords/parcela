//! Only this operation on the private CLI socket owns a pairing window.
//! Approval requires the same connected terminal and live device evidence
//! through the durable commit. No URL contains a pairing secret.
use super::*;
use crate::machine::account::{Command, Request, connect, link};
use parcela_passkey::Window;
use serde::{Deserialize, Serialize};
use std::{
    io::{IsTerminal, Read, Write},
    os::fd::AsRawFd,
};
use tokio::io::AsyncReadExt;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Prompt {
    Open {
        host: String,
        account: String,
        tailnet: String,
    },
    Compare {
        node: String,
        user: u64,
        code: String,
    },
    Paired,
    Closed,
}

pub(in crate::machine) async fn pair() -> Result<()> {
    ensure!(
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        "pairing requires an interactive terminal on this host"
    );
    policy::require_installed_executable()?;
    let account = ipc::account()?;
    let mut stream = connect(&account).await?;
    ipc::send(
        &mut stream,
        &Request {
            protocol: ipc::VERSION,
            enrollment: account.id,
            command: Command::Pair,
        },
    )
    .await?;
    let Prompt::Open {
        host,
        account,
        tailnet,
    } = timeout(Duration::from_secs(10), ipc::read(&mut stream)).await??
    else {
        bail!("private dashboard unavailable or another pairing is active")
    };
    eprintln!(
        "Pair a control device for {account} on {tailnet}\nOpen https://{host}/ on your device and choose Pair this device.\nKeep this terminal open. This invitation expires in five minutes."
    );
    let Prompt::Compare { node, user, code } =
        timeout(Duration::from_secs(301), ipc::read(&mut stream)).await??
    else {
        bail!("pairing expired or cancelled")
    };
    eprintln!("Approve {node} (user {user}) for {account} on {host}?\nComparison code  {code}");
    eprint!("If the identity and code both match, enter the code to approve. Enter cancels. ");
    std::io::stderr().flush()?;
    // The account owns the deadline. Stop waiting for a human as soon
    // as it cancels this prompt, including on a control-channel reset.
    let mut input = std::io::stdin();
    let mut fds = [input.as_raw_fd(), stream.as_raw_fd()].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    // SAFETY: both descriptors remain open and the pollfd array is writable.
    let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, 300_000) };
    ensure!(
        ready == 1 && fds[0].revents == libc::POLLIN && fds[1].revents == 0,
        "pairing expired or cancelled"
    );
    let mut line = [0; 128];
    let n = input.read(&mut line)?;
    ensure!(
        line[..n].ends_with(b"\n") && line[..n].trim_ascii() == code.as_bytes(),
        "pairing cancelled"
    );
    ipc::send(&mut stream, &code).await?;
    ensure!(
        matches!(
            timeout(Duration::from_secs(20), ipc::read(&mut stream)).await??,
            Prompt::Paired
        ),
        "approval unavailable, review parcela ui --devices before retrying"
    );
    eprintln!("Paired. Sign in from the approved device at https://{host}/.");
    Ok(())
}

impl Access {
    fn confirm(&self, window: Window, code: String, cli: UnixStream) -> Result<UnixStream> {
        let mut state = self.credentials()?;
        let visitor = state.comparison.take().ok_or(Denied)?;
        let current = || {
            if !link::reusable(&cli) {
                return None;
            }
            let peer = self.current(&visitor)?;
            link::reusable(&cli).then_some(peer)
        };
        let binding =
            state
                .account
                .confirm(window, &code, None, current, |old, binding, guard| {
                    if old.is_some() {
                        return Err(Denied);
                    }
                    guard.check()?;
                    match self.ask(Check::Stage {
                        visitor: visitor.id,
                        binding: binding.clone(),
                    })? {
                        Answer::Confirmed(accepted) => Ok(accepted),
                        _ => Err(Denied),
                    }
                })?;
        if current().is_none()
            || self
                .done(Check::Activate {
                    visitor: visitor.id,
                    binding: binding.clone(),
                })
                .is_err()
        {
            state.account.suspend(&binding)?;
            bail!("uncertain_approval")
        }
        Ok(cli)
    }

    async fn invite(self: Arc<Self>, mut stream: UnixStream, id: Uuid) -> Result<()> {
        let start = self.clone();
        let window = spawn_blocking(move || {
            let mut state = start.credentials()?;
            let window = state.account.agent().invite()?;
            state.comparison = None;
            Ok::<_, anyhow::Error>(window)
        })
        .await??;
        ensure!(
            matches!(
                self.edge.call(Check::Invite(id), CHECK).await?,
                Answer::Done
            ),
            "another_invitation"
        );
        ipc::send(
            &mut stream,
            &Prompt::Open {
                host: self.scope.fqdn().into(),
                account: self.owner()?.account.login.clone(),
                tailnet: self.scope.tailnet().into(),
            },
        )
        .await?;
        let prompt = loop {
            ensure!(self.edge.live(), "edge_lost");
            let prompt = if let Ok(mut state) = self.credentials.try_lock() {
                state
                    .account
                    .agent()
                    .review(&window)?
                    .map(|review| Prompt::Compare {
                        node: review.peer.node().into(),
                        user: review.peer.user(),
                        code: review.code.into(),
                    })
            } else {
                None
            };
            if let Some(prompt) = prompt {
                break prompt;
            }
            tokio::select! {
                _=stream.read_u8()=>bail!("terminal_disconnected"),
                _=sleep(Duration::from_millis(200))=>{}
            }
        };
        ipc::send(&mut stream, &prompt).await?;
        let code: String = ipc::read(&mut stream).await?;
        let mut stream = spawn_blocking(move || self.confirm(window, code, stream)).await??;
        ipc::send(&mut stream, &Prompt::Paired).await
    }
}

impl Agent {
    fn private_access(&self) -> Result<Arc<Access>> {
        self.remote
            .read()
            .expect("remote dashboard")
            .upgrade()
            .filter(|a| a.edge.live())
            .context("private_dashboard_unavailable")
    }

    pub(in crate::machine::account) async fn pair_device(
        &self,
        mut stream: UnixStream,
    ) -> Result<()> {
        let Some(access) = timeout(Duration::from_secs(5), async {
            if !self.account.headless {
                return None;
            }
            loop {
                if let Ok(access) = self.private_access() {
                    return Some(access);
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .ok()
        .flatten() else {
            return ipc::send(&mut stream, &Prompt::Closed).await;
        };
        let id = Uuid::new_v4();
        let result = tokio::select! {
            biased;
            _ = access.edge.closed() => bail!("private_dashboard_disconnected"),
            reply = timeout(Duration::from_secs(300), access.clone().invite(stream, id)) => reply,
        };
        let _ = access.edge.call(Check::Cancel(id), CHECK).await;
        result?
    }

    pub(in crate::machine::account) async fn devices(&self, node: Option<String>) -> Result<Value> {
        let access = self.private_access()?;
        spawn_blocking(move||{
            let inventory=access.credentials()?.account.inventory();
            if let Some(node)=node {
                let record=inventory.iter().find(|r|r.binding.node()==node).context("no_matching_control_device")?;
                access.revoke(&record.binding)?;
                Ok(json!({"revoked":node}))
            } else {
                Ok(json!({"dashboard":format!("https://{}/",access.scope.fqdn()),"devices":inventory.iter().map(|s|json!({
                    "node":s.binding.node(),"user":s.binding.user(),"active":s.active
                })).collect::<Vec<_>>()}))
            }
        }).await?
    }
}
