//! One explicit replacement, driven by the owner's normal loop. Never put the
//! slot back into Pending: a crash is not permission for a successor to retry.
use super::{Kind, Probe, Program, Running, STOP_GRACE, State, Supervisor};
use crate::process::{self, Identity};
use anyhow::{Context, Result, ensure};
use std::time::{Duration, Instant};

pub(crate) struct Restart {
    index: usize,
    previous: Vec<Identity>,
    began: Instant,
    pub(in crate::environment) spawned: bool,
}

impl Supervisor {
    /// A replacement can time out while its new process is still up. Do not
    /// report the previous worker's health while the new probe is failing.
    pub(in crate::environment) fn replacement_unhealthy(&self) -> bool {
        self.nodes.iter().zip(&self.slots).any(|(node, slot)| {
            node.kind == Kind::Service
                && slot.restarts > 0
                && (!matches!(slot.state, State::Running(_)) || !slot.healthy)
        })
    }

    pub(super) fn restart_index(&self, name: &str) -> Result<usize> {
        let index = self.position(name).context("unknown service in this run")?;
        let node = &self.nodes[index];
        ensure!(
            !self.stopping
                && node.kind == Kind::Service
                && matches!(node.program, Program::Shell(_))
                && node.stop.is_none(),
            "restart SERVICE requires a regular service without a custom stop command"
        );
        ensure!(
            matches!(
                self.slots[index].state,
                State::Running(_) | State::Exited(_)
            ),
            "service has not started"
        );
        for (other, dependent) in self.nodes.iter().enumerate() {
            if dependent.depends_on.iter().any(|(n, _)| n == name)
                && (matches!(self.slots[other].state, State::Running(_)) || self.stop_due(other))
            {
                anyhow::bail!(
                    "{} depends on {name}; restart the whole environment instead",
                    dependent.name
                );
            }
        }
        self.check_dependencies(index)?;
        Ok(index)
    }

    fn check_dependencies(&self, index: usize) -> Result<()> {
        for (name, condition) in &self.nodes[index].depends_on {
            let dependency = self.position(name).context("missing dependency")?;
            let slot = &self.slots[dependency];
            if self.nodes[dependency].kind == Kind::Service {
                ensure!(
                    matches!(slot.state, State::Running(_)),
                    "dependency {name} has stopped"
                );
            }
            ensure!(slot.satisfies(*condition), "dependency {name} is not ready");
        }
        Ok(())
    }

    pub(crate) fn prepare_restart(&self, name: &str) -> Result<Restart> {
        let index = self.restart_index(name)?;
        let node = &self.nodes[index];
        ensure!(node.working_dir.is_dir(), "service directory is missing");
        let previous = match &self.slots[index].identity {
            Some(id) => process::tree(std::slice::from_ref(id))?,
            None => Vec::new(),
        };
        Ok(Restart {
            index,
            previous,
            began: Instant::now(),
            spawned: false,
        })
    }

    /// Reap and probe through normal ticks. The owner persists any new child
    /// immediately, including its new birth identity, before acknowledging.
    pub(in crate::environment) fn advance_restart(
        &mut self,
        restart: &mut Restart,
    ) -> Result<Option<u32>> {
        ensure!(
            self.nodes[restart.index].launch.is_none(),
            "native restart requires durable registration"
        );
        self.advance_registered(restart, |_| Ok(()))
    }

    pub(crate) fn advance_registered(
        &mut self,
        restart: &mut Restart,
        mut record: impl FnMut(&Self) -> Result<()>,
    ) -> Result<Option<u32>> {
        ensure!(!self.stopping, "stop_in_progress");
        let index = restart.index;
        let node = &self.nodes[index];
        let slot = &mut self.slots[index];
        if restart.spawned {
            ensure!(
                matches!(slot.state, State::Running(_)),
                "{} exited during restart; inspect its logs",
                node.name
            );
            let Some(identity) = slot.identity.as_ref().filter(|id| id.alive()) else {
                return Ok(None);
            };
            if !slot.healthy {
                return Ok(None);
            }
            if let Some(Probe::Http { port, .. }) = node.probe {
                if node.launch.is_some() {
                    slot.listener
                        .as_ref()
                        .context("missing verified HTTP listener")?
                        .revalidate()?;
                } else if process::listener_identity(port, &[identity.pid])?.is_empty() {
                    return Ok(None);
                }
            }
            return Ok(Some(identity.pid));
        }

        if let State::Running(running) = &mut slot.state {
            let signal = match slot.terminated {
                None => libc::SIGTERM,
                Some(t) if t.elapsed() >= STOP_GRACE => libc::SIGKILL,
                Some(_) => return Ok(None),
            };
            match running {
                Running::Own(child) => child.signal(signal, true)?,
                Running::Native(task) => task.signal(signal)?,
                Running::Adopted => {
                    let identity = slot.identity.as_ref().context("missing process identity")?;
                    process::signal_verified(identity, signal, true)?;
                }
            }
            slot.terminated.get_or_insert_with(Instant::now);
            if slot.listener.take().is_some() {
                slot.healthy = false;
            }
            return Ok(None);
        }

        // A wrapper can exit before the processes it launched. Never use the
        // stale group ID for a signal, and never start a second copy over it.
        for id in &restart.previous {
            if Identity::read(id.pid)?.as_ref() == Some(id) {
                ensure!(
                    restart.began.elapsed() < STOP_GRACE,
                    "old service still has live descendants; restart the whole environment"
                );
                return Ok(None);
            }
        }
        if let Some(id) = &slot.identity {
            // SAFETY: signal zero only checks whether the old group exists.
            let gone = unsafe { libc::kill(-(id.pid as i32), 0) } == -1
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
            if !gone {
                ensure!(
                    restart.began.elapsed() < STOP_GRACE + Duration::from_secs(2),
                    "old service process group is still present"
                );
                return Ok(None);
            }
        }
        if let Some(Probe::Http { port, .. }) = node.probe {
            let free = if node.launch.is_some() {
                !process::VerifiedListener::bound(port)?
            } else {
                process::Listeners::inspect([port])?.on(port)?.is_empty()
            };
            ensure!(free, "service port {port} is occupied");
        }
        self.check_dependencies(index)?;
        self.spawn(index, &mut record)?;
        let slot = &mut self.slots[index];
        slot.restarts = slot.restarts.saturating_add(1);
        slot.healthy = false;
        slot.next_probe = Instant::now();
        slot.terminated = None;
        restart.spawned = true;
        Ok(None)
    }
}
