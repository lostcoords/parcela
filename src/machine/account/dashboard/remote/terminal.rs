//! Only this operation on the private CLI socket owns a pairing window.
//! Approval requires the same connected terminal and live device evidence
//! through the durable commit. The one-use claim is passed in a URL fragment
//! or entered in the browser and sent only in its registration POST.
use super::*;
use crate::machine::account::{Command, Request, connect, link};
use crate::machine::{
    cli::{View, safe},
    control::{
        PairingClaims, PairingMethod, new_pairing_code, pairing_code_claim, pairing_link_claim,
    },
};
use parcela_browser::Window;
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
        invitation: Uuid,
        pairing_code: String,
    },
    Compare {
        node: String,
        user: u64,
        code: String,
        replacing: bool,
    },
    Paired,
    Closed,
}

pub(in crate::machine) async fn pair() -> Result<()> {
    ensure!(
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        "Pairing needs an interactive terminal. If you connect over SSH, use ssh -t with your server’s SSH destination."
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
    let Ok(Ok(Prompt::Open {
        host,
        account,
        tailnet,
        invitation,
        pairing_code,
    })) = timeout(Duration::from_secs(10), ipc::read(&mut stream)).await
    else {
        bail!(
            "Cannot start pairing. Check private access with parcela doctor and close any other pairing request."
        )
    };
    let view = View::stderr();
    let host = safe(&host);
    let account = safe(&account);
    let url = view.accent(&format!("https://{host}/"));
    let invitation = invitation.simple();
    let link = view.accent(&format!("https://{host}/sign-in#pair={invitation}"));
    eprintln!(
        "\n{}\n{}\n\nOpen this one-use link and choose Approve this browser\n{link}\n\nOr open {url} and enter this pairing code\n{pairing_code}\n\nKeep the link and code private. Anyone who can reach the dashboard and has the link can claim this invitation.\nKeep this terminal open. This invitation expires in five minutes.",
        view.title("Pair a browser"),
        view.fields(&[("Account", account.clone()), ("Tailnet", safe(&tailnet))])
    );
    match timeout(Duration::from_secs(301), ipc::read(&mut stream))
        .await
        .context("Pairing timed out. Check the browser and start a fresh invitation.")?
        .context("Pairing ended. Check the browser or run parcela ui --devices.")?
    {
        Prompt::Paired => {}
        Prompt::Compare {
            node,
            user,
            code,
            replacing,
        } => {
            compare(
                &mut stream,
                &view,
                &account,
                &host,
                (node, user, code, replacing),
            )
            .await?;
        }
        _ => bail!("pairing expired or cancelled"),
    }
    eprintln!(
        "{}\nBookmark this address. You can close the terminal.\n{url}",
        view.good("Browser paired.")
    );
    Ok(())
}

async fn compare(
    stream: &mut UnixStream,
    view: &View,
    account: &str,
    host: &str,
    comparison: (String, u64, String, bool),
) -> Result<()> {
    let (node, user, code, replacing) = comparison;
    let identity = format!(
        "Approve {} (user {user}) for {account} on {host}?",
        safe(&node)
    );
    eprintln!(
        "\n{}\n\nComparison code  {}\n",
        view.title(&identity),
        safe(&code)
    );
    if replacing {
        eprintln!("Approval replaces this device’s previous browser profile and signs it out.");
    }
    eprint!("If both match, type the code to approve. Enter cancels. ");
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
    ipc::send(stream, &code).await?;
    ensure!(
        matches!(
            timeout(Duration::from_secs(20), ipc::read(stream)).await??,
            Prompt::Paired
        ),
        "approval unavailable, review parcela ui --devices before retrying"
    );
    Ok(())
}

impl Access {
    fn confirm(
        &self,
        window: Window,
        typed: Option<String>,
        cli: UnixStream,
    ) -> Result<UnixStream> {
        let mut state = self.credentials()?;
        let visitor = state.comparison.take().ok_or(Denied)?;
        let review = state.account.agent().review(&window)?.ok_or(Denied)?;
        let code = match (self.ask(Check::PairingMethod(visitor.id))?, typed) {
            (Answer::PairingMethod(PairingMethod::Link), None) => review.code.to_owned(),
            (Answer::PairingMethod(PairingMethod::Code), Some(code)) => code,
            _ => return Err(Denied.into()),
        };
        let previous = review.previous.cloned();
        let current = || {
            if !link::reusable(&cli) {
                return None;
            }
            let peer = self.current(&visitor)?;
            link::reusable(&cli).then_some(peer)
        };
        let binding = state.account.confirm(
            window,
            &code,
            previous.as_ref(),
            current,
            |old, binding, guard| {
                guard.check()?;
                match self.ask(Check::Stage {
                    visitor: visitor.id,
                    binding: binding.clone(),
                    previous: old.cloned(),
                })? {
                    Answer::Confirmed(accepted) => Ok(accepted),
                    _ => Err(Denied),
                }
            },
        )?;
        if current().is_none()
            || self
                .done(Check::Activate {
                    visitor: visitor.id,
                    binding: binding.clone(),
                })
                .is_err()
        {
            state.account.suspend(&binding, Suspension::Edge)?;
            bail!("uncertain_approval")
        }
        self.prune(&mut state)?;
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
        let invitation = Uuid::new_v4();
        let pairing_code = new_pairing_code();
        let claims = PairingClaims {
            link: pairing_link_claim(invitation),
            code: pairing_code_claim(&pairing_code).context("invalid generated pairing code")?,
        };
        ensure!(
            matches!(
                self.edge.call(Check::Invite { id, claims }, CHECK).await?,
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
                invitation,
                pairing_code,
            },
        )
        .await?;
        let (visitor, prompt) = loop {
            ensure!(self.edge.live(), "edge_lost");
            let prompt = if let Ok(mut state) = self.credentials.try_lock() {
                let review = state
                    .account
                    .agent()
                    .review(&window)?
                    .map(|review| Prompt::Compare {
                        node: review.peer.node().into(),
                        user: review.peer.user(),
                        code: review.code.into(),
                        replacing: review.previous.is_some(),
                    });
                state
                    .comparison
                    .as_ref()
                    .zip(review)
                    .map(|(visitor, prompt)| (visitor.id, prompt))
            } else {
                None
            };
            if let Some((visitor, prompt)) = prompt {
                break (visitor, prompt);
            }
            tokio::select! {
                _=stream.read_u8()=>bail!("terminal_disconnected"),
                _=sleep(Duration::from_millis(200))=>{}
            }
        };
        // The browser proof must reach the edge before any approval can commit.
        let method = loop {
            tokio::select! {
                _=stream.read_u8()=>bail!("terminal_disconnected"),
                answer=self.edge.call(Check::PairingMethod(visitor), CHECK)=>{
                    if let Answer::PairingMethod(method) = answer? {
                        break method;
                    }
                }
            }
            sleep(Duration::from_millis(100)).await;
        };
        let typed = match method {
            PairingMethod::Link => None,
            PairingMethod::Code => {
                ipc::send(&mut stream, &prompt).await?;
                Some(ipc::read(&mut stream).await?)
            }
        };
        let mut stream = spawn_blocking(move || self.confirm(window, typed, stream)).await??;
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
}
