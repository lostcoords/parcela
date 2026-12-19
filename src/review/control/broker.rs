//! One task owns each accepted operation through withdrawal and destruction.
//! Never give the blocking provider worker ownership of a running guest.
use super::{
    Phase, State,
    session::{Run, Session},
};
use crate::{
    ingress::{
        grant::preview::{self, Preview, Ticket},
        tailnet::CoverageLease,
    },
    review::{
        authority::{Browser, Launch, Revocation},
        boot_time,
        budget::Reservation,
        sandbox::Guest,
    },
};
use anyhow::{Context, Result, ensure};
use hyper::HeaderMap;
use std::{sync::Arc, time::Duration};
use tokio::sync::OwnedSemaphorePermit;

const RENEW: Duration = Duration::from_secs(8);
const HEARTBEAT: Duration = Duration::from_millis(250);

pub(super) async fn launch(
    state: Arc<State>,
    session: Arc<Session>,
    run: Arc<Run>,
    headers: HeaderMap,
    permit: OwnedSemaphorePermit,
) -> Result<()> {
    let task = Task {
        state,
        session,
        run,
    };
    match task.start(headers, permit).await {
        Ok(outcome) => task.run.finish(outcome),
        Err(_) => {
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
            task.run.finish(if clean && task.run.stop.ended() {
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
        ensure!(self.active(), "review withdrawn");
        // Consume the browser operation on busy as well. No API calls or
        // retry while a different approval holds the installation budget.
        if vm.budget.pending()?.is_some() {
            return Ok(None);
        }
        let Ok(mut authority) = state.authority.try_write() else {
            return Ok(None);
        };
        let browser = Browser {
            peer: self.session.peer.id(),
            headers,
        };
        let (approval, decision) =
            authority.confirm(browser, self.run.id, true, vm.manifest.inputs())?;
        ensure!(
            self.active() && decision.session() == self.session.id,
            "review session changed"
        );
        self.run.bind(decision.revocation())?;
        Ok(vm.budget.reserve(approval)?.map(|slot| (decision, slot)))
    }

    async fn cancelled(&self, decision: &Revocation) {
        tokio::select! {
            _=self.run.stop.revoked()=>(),
            _=self.session.revoked.revoked()=>(),
            _=self.session.peer.revoked()=>(),
            _=self.state.closed.revoked()=>(),
            _=self.state.site.revoked()=>(),
            _=decision.revoked()=>(),
        }
    }

    async fn preflight(&self, decision: &Launch) -> Result<(preview::Launch, CoverageLease)> {
        let peer = &self.session.peer;
        ensure!(self.active(), "inactive review");
        let claim = peer.launch(self.run.id, self.session.id)?;
        let name = claim.name();
        let revoked = decision.revocation();
        let coverage = tokio::select! {
            biased;
            _=self.cancelled(&revoked)=>anyhow::bail!("review withdrawn"),
            result=self.state.coverage.launch(peer,&name,self.run.id)=>result?,
        };
        ensure!(
            coverage.admits(peer) && coverage.name() == name && self.active(),
            "review site unavailable"
        );
        Ok((claim, coverage))
    }

    async fn start(&self, headers: HeaderMap, permit: OwnedSemaphorePermit) -> Result<Phase> {
        let task = self.clone();
        let reserved = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            task.reserve(&headers)
        })
        .await??;
        let Some((decision, slot)) = reserved else {
            return Ok(Phase::Busy);
        };
        let (claim, coverage) = self
            .preflight(&decision)
            .await
            .map_err(|error| slot.failed_start(error))?;
        let revoked = decision.revocation();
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
                    let authority = state
                        .authority
                        .read()
                        .map_err(|_| anyhow::anyhow!("review authority closed"))?;
                    let inputs = state.app.bind(&authority)?.prepare(
                        &vm.manifest,
                        decision,
                        slot,
                        &vm.kernel,
                        &vm.initrd,
                    )?;
                    if !task.active() {
                        return Ok(None);
                    }
                    let authorized = inputs.before_boot(&authority, id)?;
                    if !task.active() {
                        return Ok(None);
                    }
                    Ok(Some(authorized.start()?))
                },
                async {
                    tokio::select! {
                        _=self.cancelled(&revoked)=>(),
                        _=coverage.revoked()=>(),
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
            coverage,
            revoked,
        };
        let (mut owner, ticket) = match live.publish(claim, &mut guest).await {
            Ok(publication) => publication,
            Err(error) => {
                guest.stop().await?;
                return Err(error);
            }
        };
        let result = if live.active() && self.run.ready(live.coverage.name().to_string(), ticket) {
            live.serve(&mut guest, &mut owner).await
        } else {
            Ok(())
        };
        self.run.cancel();
        guest.revoke();
        // A failed drain must retain its audit. Guest's process guard still
        // stops the verified guest on this path.
        owner.withdraw().await?;
        guest.stop().await?;
        result?;
        Ok(Phase::Stopped)
    }
}

struct Live<'a> {
    task: &'a Task,
    coverage: CoverageLease,
    revoked: Revocation,
}
impl Live<'_> {
    fn active(&self) -> bool {
        self.task.active() && self.coverage.admits(&self.task.session.peer) && !self.revoked.ended()
    }
    async fn ended(&self) {
        tokio::select! {
            _=self.task.cancelled(&self.revoked)=>(),
            _=self.coverage.revoked()=>(),
        }
    }

    async fn recheck(&self, guest: &mut Guest, owner: Option<&Preview>) -> Result<()> {
        let probe = guest.probe(self.task.session.peer.id())?;
        let state = self.task.state.clone();
        let mut pending = self.task.state.tasks.blocking(move || {
            let authority = state
                .authority
                .read()
                .map_err(|_| anyhow::anyhow!("review authority closed"))?;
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
                _=self.ended()=>anyhow::bail!("review ended"),
                _=beat.tick()=>{
                    ensure!(self.active() && boot_time()? < guest.valid_until() && guest.alive()
                        && owner.is_none_or(|p|guest.live() && p.heartbeat()),"review expired");
                }
                result=&mut pending=>break result??,
            }
        };
        ensure!(self.active(), "review expired during check");
        guest.apply(proof)
    }

    async fn publish(
        &self,
        mut claim: preview::Launch,
        guest: &mut Guest,
    ) -> Result<(Preview, Ticket)> {
        let check = claim.start_check()?;
        self.recheck(guest, None).await?;
        claim.ready_private(guest.channel()?, check.cap_at(guest.valid_until()))
    }

    async fn serve(&self, guest: &mut Guest, owner: &mut Preview) -> Result<()> {
        let mut beat = tokio::time::interval(HEARTBEAT);
        loop {
            tokio::select! {
                biased;
                _=self.ended()=>break,
                _=beat.tick()=> {
                    if !self.active() || !guest.live() || !owner.heartbeat(){break}
                    if boot_time()? >= guest.decision().checked_at()+RENEW {
                        let check=owner.start_check()?;
                        self.recheck(guest,Some(owner)).await?;
                        owner.verified(check.cap_at(guest.valid_until()))?;
                    }
                }
            }
        }
        Ok(())
    }
}
