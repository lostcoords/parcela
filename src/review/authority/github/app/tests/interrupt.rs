//! Keep a real, partial HTTPS response open until the reviewer call exits.
//! The other browser has its own live approval for the very same revision.
use super::*;
use crate::review::{
    authority::{Launch, Revocation, https::fixture::Server},
    boot_time,
};
use std::{
    io::{ErrorKind, Read, Write},
    sync::mpsc,
    thread,
};

const REVIEWS: &str = "/repos/team/shop/pulls/42/reviews?per_page=100";

fn respond(server: &Server, replies: Vec<String>) -> Result<()> {
    for reply in replies {
        let (_, mut stream) = server.receive()?;
        stream.write_all(reply.as_bytes())?;
        stream.flush()?;
    }
    Ok(())
}

fn replay<T>(
    server: &Server,
    replies: Vec<String>,
    action: impl FnOnce() -> Result<T>,
) -> Result<T> {
    thread::scope(|scope| {
        let worker = scope.spawn(|| respond(server, replies));
        let result = action();
        worker.join().unwrap()?;
        result
    })
}

struct Pair {
    server: Server,
    service: Authority<GitHubApp>,
    second: SignedIn,
    first: Launch,
}

impl Pair {
    fn new() -> Result<Self> {
        let (server, client) = server()?;
        let mut service = Authority::new(policy(), app()?.with_fixture(client))?;
        let (first, second) = replay(&server, paired_replies(), || {
            let first = SignedIn::new(&mut service)?;
            let second = SignedIn::new(&mut service)?;
            Ok((first.serve(&mut service)?, second))
        })?;
        Ok(Self {
            server,
            service,
            second,
            first,
        })
    }

    fn offer(&self) -> Result<Uuid> {
        replay(&self.server, approved(), || {
            Ok(self
                .service
                .inspect(self.second.browser(), 42, &inputs())?
                .operation)
        })
    }

    fn confirm(&self) -> Result<Launch> {
        let operation = self.offer()?;
        replay(&self.server, approved(), || {
            Ok(self
                .service
                .confirm(self.second.browser(), operation, true, &inputs())?
                .1)
        })
    }

    fn interrupt<T>(
        &self,
        path: &str,
        work: impl FnOnce() -> Result<T> + Send,
        stop: impl FnOnce(),
    ) -> Result<()> {
        thread::scope(|scope| -> Result<()> {
            let (done, wait) = mpsc::channel();
            scope.spawn(move || {
                let _ = done.send(work().is_err());
            });
            if path == REVIEWS {
                let mut replies = approved();
                replies.pop();
                respond(&self.server, replies)?;
            }
            let (request, mut response) = self.server.receive()?;
            assert_eq!(request.line, format!("GET {path} HTTP/1.1"));
            response.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 1024\r\n\r\n ")?;
            response.flush()?;
            stop();
            assert!(wait.recv_timeout(Duration::from_secs(2))?);
            // No background reader can be left owning the provider socket.
            match response.read(&mut [0; 1]) {
                Ok(0) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset
                    ) => {}
                other => anyhow::bail!("reviewer socket still open: {other:?}"),
            }
            Ok(())
        })?;
        assert!(self.first.live());
        Ok(())
    }
}

#[test]
fn stop_before_bind_interrupts_confirmation_without_logging_out() -> Result<()> {
    for path in ["/user", REVIEWS] {
        let pair = Pair::new()?;
        let operation = pair.offer()?;
        let stop = Revocation::new();
        let browser = pair.second.browser();
        pair.interrupt(
            path,
            || {
                pair.service
                    .confirm_until(browser, operation, true, &inputs(), Some(&stop))
            },
            || stop.revoke(),
        )?;
        pair.service.control_session(browser)?;
        assert!(
            pair.service
                .confirm(browser, operation, true, &inputs())
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn preboot_stop_logout_and_peer_expiry_interrupt_real_reads() -> Result<()> {
    for action in ["stop", "logout", "peer"] {
        let pair = Pair::new()?;
        let mut launch = pair.confirm()?;
        let stop = launch.revocation();
        let peer = pair.second.peer;
        pair.interrupt(
            REVIEWS,
            || pair.service.before_boot(&mut launch, peer, &inputs()),
            || match action {
                "stop" => stop.revoke(),
                "logout" => pair.service.logout(pair.second.browser()).unwrap(),
                _ => pair.service.expire_peer(peer),
            },
        )?;
        assert!(stop.ended());
        assert_eq!(
            pair.service.control_session(pair.second.browser()).is_ok(),
            action == "stop"
        );
    }
    Ok(())
}

#[test]
fn final_read_ends_at_the_consent_deadline() -> Result<()> {
    let pair = Pair::new()?;
    let mut launch = pair.confirm()?;
    let until = boot_time()? + Duration::from_secs(1);
    launch.confirm_by = until;
    launch.valid_until = until;
    pair.interrupt(
        "/user",
        || {
            pair.service
                .before_boot(&mut launch, pair.second.peer, &inputs())
        },
        || {},
    )?;
    assert!(boot_time()? >= until);
    assert!(launch.revocation().ended());
    pair.service.control_session(pair.second.browser())?;
    Ok(())
}

#[test]
fn active_check_ends_when_its_decision_is_revoked() -> Result<()> {
    let pair = Pair::new()?;
    let mut launch = pair.confirm()?;
    let peer = pair.second.peer;
    replay(&pair.server, approved(), || {
        pair.service.before_boot(&mut launch, peer, &inputs())
    })?;
    let stop = launch.revocation();
    pair.interrupt(
        "/user",
        || pair.service.recheck(&mut launch, peer, &inputs()),
        || stop.revoke(),
    )?;
    pair.service.control_session(pair.second.browser())?;
    assert!(!launch.live());
    Ok(())
}
