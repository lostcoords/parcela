//! One task owns each accepted operation through withdrawal and destruction.
//! Never give the blocking provider worker ownership of a running guest.
use super::{
    Phase, Portal, State,
    session::{Run, Session},
};
use crate::review::{
    authority::{Browser, Launch, Revocation},
    boot_time,
    budget::Reservation,
    sandbox::Guest,
};
use anyhow::{Context, Result, ensure};
use hyper::HeaderMap;
use std::{sync::Arc, time::Duration};
use tokio::{
    net::UnixStream,
    sync::{OwnedSemaphorePermit, oneshot},
};

const RENEW: Duration = Duration::from_secs(8);
const HEARTBEAT: Duration = Duration::from_millis(250);

pub(super) async fn launch(
    state: Arc<State>,
    session: Arc<Session>,
    run: Arc<Run>,
    headers: HeaderMap,
    permit: OwnedSemaphorePermit,
    continuation: oneshot::Receiver<UnixStream>,
) -> Result<()> {
    let task = Task {
        state,
        session,
        run,
    };
    let Ok(stream) = continuation.await else {
        task.run.finish(Phase::Failed);
        return Ok(());
    };
    match task.start(headers, permit, stream).await {
        Ok(outcome) => task.run.finish(outcome),
        Err(error) => {
            let warning = task.state.warning(&error, Some(task.run.id));
            // Provider denial is an ordinary outcome. An unverified teardown
            // or an unreadable durable audit blocks clean shutdown.
            let vm = task.state.execution.as_ref().context("missing runtime")?;
            let run = task.run.id;
            let budget = vm.budget.clone();
            let clean = tokio::task::spawn_blocking(move || {
                budget
                    .pending()
                    .is_ok_and(|row| row.is_none_or(|p| p.approved.run != run))
            })
            .await?;
            task.run.finish(if let Some(issue) = warning {
                Phase::Token(issue)
            } else if clean && task.run.stop.ended() {
                Phase::Stopped
            } else {
                Phase::Failed
            });
            ensure!(clean, "review slot needs recovery");
        }
    }
    Ok(())
}

#[derive(Clone)]
struct Task {
    state: Arc<State>,
    session: Arc<Session>,
    run: Arc<Run>,
}

impl Task {
    fn active(&self) -> bool {
        self.session.active() && self.state.admits(&self.session.peer) && !self.run.stop.ended()
    }

    fn reserve(&self, headers: &HeaderMap) -> Result<Option<(Launch, Reservation)>> {
        let state = &self.state;
        let vm = state.execution.as_ref().context("no review runtime")?;
        state.check_enrollment()?;
        ensure!(self.active(), "review withdrawn");
        // Consume the browser operation on busy as well. No API calls or
        // retry while a different approval holds the installation budget.
        if vm.budget.pending()?.is_some() {
            return Ok(None);
        }
        let authority = &state.authority;
        let browser = Browser {
            peer: self.session.peer.id(),
            headers,
        };
        let (approval, decision) = authority.confirm_until(
            browser,
            self.run.id,
            true,
            vm.manifest.inputs(),
            Some(&self.run.stop),
        )?;
        ensure!(
            self.active() && decision.session() == self.session.id,
            "review session changed"
        );
        state.check_enrollment()?;
        self.run.bind(decision.revocation())?;
        Ok(vm.budget.reserve(approval)?.map(|slot| (decision, slot)))
    }

    async fn withdrawn(&self) {
        tokio::select! {
            _=self.run.stop.revoked()=>(),
            _=self.session.revoked.revoked()=>(),
            _=self.session.peer.revoked()=>(),
            _=self.state.closed.revoked()=>(),
        }
    }

    async fn cancelled(&self, decision: &Revocation) {
        tokio::select! {
            _=self.withdrawn()=>(),
            _=decision.revoked()=>(),
        }
    }

    async fn start(
        &self,
        headers: HeaderMap,
        permit: OwnedSemaphorePermit,
        stream: UnixStream,
    ) -> Result<Phase> {
        let task = self.clone();
        let mut pending = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            task.reserve(&headers)
        });
        // Before bind there is no decision for Stop to revoke. Forward
        // peer loss too, then join so a racing reservation is still owned.
        let reserved = tokio::select! {
            biased;
            _=self.withdrawn()=>{
                self.run.cancel();
                pending.await??
            }
            result=&mut pending=>result??,
        };
        let Some((decision, slot)) = reserved else {
            return Ok(Phase::SlotBusy);
        };
        let revoked = decision.revocation();
        let mut portal = tokio::select! {
            biased;
            _=self.cancelled(&revoked)=>Err(anyhow::anyhow!("review withdrawn")),
            result=Portal::reserve(stream,self.run.id,self.session.id)=>result,
        }
        .map_err(|error| slot.failed_start(error))?;
        let vm = self.state.execution.as_ref().expect("reserved runtime");
        let task = self.clone();
        let id = self.session.peer.id();
        let ready = vm
            .runtime
            .start_until(
                decision,
                slot,
                move |decision, slot| {
                    if !task.active() {
                        return Ok(None);
                    }
                    let state = &task.state;
                    let vm = state.execution.as_ref().context("missing review runtime")?;
                    state.check_enrollment()?;
                    let authority = &state.authority;
                    let inputs = state.app.bind(authority)?.prepare(
                        &vm.manifest,
                        decision,
                        slot,
                        &vm.kernel,
                        &vm.initrd,
                    )?;
                    if !task.active() {
                        return Ok(None);
                    }
                    let authorized = inputs.before_boot(authority, id)?;
                    if !task.active() {
                        return Ok(None);
                    }
                    state.check_enrollment()?;
                    Ok(Some(authorized.start()?))
                },
                async {
                    tokio::select! {
                        _=self.cancelled(&revoked)=>(),
                        _=portal.lost()=>(),
                    }
                    Ok(())
                },
                || self.run.started(),
            )
            .await?;
        let Some(mut guest) = ready else {
            return Ok(Phase::Stopped);
        };
        let live = Live {
            task: self,
            revoked,
        };
        let result = live.deliver(&mut guest, &mut portal).await;
        // Cancellation below is unconditional cleanup. Preserve the actual
        // outcome before marking the run closed and retiring the ticket.
        let failed = result.is_err() && !self.run.stop.ended();
        self.run.cancel();
        guest.revoke();
        // A failed drain must retain its audit. Guest's process guard still
        // stops the verified guest on this path.
        portal.withdraw().await?;
        guest.stop().await?;
        Ok(if failed {
            Phase::Failed
        } else {
            Phase::Stopped
        })
    }
}

struct Live<'a> {
    task: &'a Task,
    revoked: Revocation,
}
impl Live<'_> {
    fn active(&self) -> bool {
        self.task.active() && !self.revoked.ended()
    }
    async fn recheck(&self, guest: &mut Guest, portal: &mut Portal) -> Result<()> {
        let probe = guest.probe(self.task.session.peer.id())?;
        let state = self.task.state.clone();
        let mut pending = self.task.state.tasks.blocking(move || {
            let authority = &state.authority;
            authority.check(
                probe,
                state
                    .execution
                    .as_ref()
                    .context("missing runtime")?
                    .manifest
                    .inputs(),
            )
        })?;
        let mut beat = tokio::time::interval(HEARTBEAT);
        let proof = loop {
            tokio::select! {
                biased;
                _=self.task.cancelled(&self.revoked)=>anyhow::bail!("review ended"),
                // Before Publish no reply is due. If the edge withdrew the
                // reservation, release the verified guest without a drain.
                _=portal.lost(), if !portal.active()=>anyhow::bail!("review reservation lost"),
                _=beat.tick()=>{
                    ensure!(self.active() && boot_time()? < guest.valid_until() && guest.alive(),"review expired");
                    if portal.active(){ensure!(guest.live() && portal.heartbeat(None).await?,"preview withdrawn");}
                }
                result=&mut pending=>break result??,
            }
        };
        ensure!(self.active(), "review expired during check");
        guest.apply(proof)
    }

    async fn deliver(&self, guest: &mut Guest, portal: &mut Portal) -> Result<()> {
        self.recheck(guest, portal).await?;
        let ticket = portal.publish(&self.task.session.peer, guest).await?;
        if !self.active() || !self.task.run.ready(portal.name.clone(), ticket.into()) {
            return Ok(());
        }
        let mut beat = tokio::time::interval(HEARTBEAT);
        loop {
            tokio::select! {
                biased;
                _=self.task.cancelled(&self.revoked)=>break,
                _=beat.tick()=> {
                    if !self.active() || !guest.live() {break}
                    if boot_time()? >= guest.decision().checked_at()+RENEW {
                        self.recheck(guest,portal).await?;
                        if !portal.heartbeat(Some(guest)).await?{break}
                    }else if !portal.heartbeat(None).await?{break}
                }
            }
        }
        Ok(())
    }
}
