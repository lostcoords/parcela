//! Count a worker at admission and retain its receipt through cancellation.
//! A shutdown waiter never owns a guest or a join handle. Cancelling the
//! waiter cannot abort teardown or let a second caller report success early.
use anyhow::{Result, ensure};
use tokio::{sync::watch, task::JoinHandle};

#[derive(Clone, Copy, Default)]
struct Status {
    closed: bool,
    failed: bool,
    pending: usize,
}

pub(super) struct Tasks(watch::Sender<Status>);
struct Receipt {
    status: watch::Sender<Status>,
    finished: bool,
}
impl Drop for Receipt {
    fn drop(&mut self) {
        self.status.send_modify(|s| {
            s.pending -= 1;
            s.failed |= !self.finished;
        });
    }
}

impl Tasks {
    pub fn new() -> Self {
        Self(watch::channel(Status::default()).0)
    }
    fn enter(&self) -> Result<Receipt> {
        ensure!(
            self.0.send_if_modified(|s| {
                if s.closed || s.failed {
                    return false;
                }
                s.pending += 1;
                true
            }),
            "review service closed"
        );
        Ok(Receipt {
            status: self.0.clone(),
            finished: false,
        })
    }
    pub fn start(&self, task: impl Future<Output = Result<()>> + Send + 'static) -> Result<()> {
        let mut receipt = self.enter()?;
        tokio::spawn(async move {
            let result = task.await;
            receipt.finish(result.is_ok());
        });
        Ok(())
    }
    pub fn blocking<T: Send + 'static>(
        &self,
        task: impl FnOnce() -> T + Send + 'static,
    ) -> Result<JoinHandle<T>> {
        let mut receipt = self.enter()?;
        Ok(tokio::task::spawn_blocking(move || {
            let result = task();
            receipt.finish(true);
            result
        }))
    }
    pub fn close(&self) {
        self.0.send_modify(|s| s.closed = true);
    }
    pub fn healthy(&self) -> bool {
        !self.0.borrow().failed
    }
    pub async fn drained(&self) -> Result<()> {
        let mut status = self.0.subscribe();
        let end = status.wait_for(|s| s.closed && s.pending == 0).await?;
        ensure!(
            !end.failed,
            "review shutdown incomplete, inspect the guest budget"
        );
        Ok(())
    }
}
impl Receipt {
    fn finish(&mut self, ok: bool) {
        self.finished = ok;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[tokio::test]
    async fn watchers_share_errors_and_never_cancel_pending_workers() -> Result<()> {
        let tasks = Tasks::new();
        let (send, wait) = std::sync::mpsc::channel::<()>();
        drop(tasks.blocking(move || wait.recv())?);
        tasks.start(async { anyhow::bail!("guest teardown failed") })?;
        tasks.close();
        assert!(tasks.blocking(|| ()).is_err());
        assert!(
            tokio::time::timeout(Duration::from_millis(15), tasks.drained())
                .await
                .is_err()
        );
        send.send(())?;
        let (first, second) = tokio::join!(tasks.drained(), tasks.drained());
        assert!(first.is_err() && second.is_err());
        Ok(())
    }
}
