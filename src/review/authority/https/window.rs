//! A blocking reviewer call can run during a suspend, explicit Stop or
//! peer logout. The network driver must observe the original boot clock.
use super::FAILED;
use crate::{
    ingress::lifetime::Deadline,
    review::authority::{Launch, Revocation},
};
use anyhow::{Result, ensure};
use std::time::Duration;

const POLL: Duration = Duration::from_millis(40);

#[derive(Clone)]
pub(in crate::review) struct Window {
    deadline: Deadline,
    stop: Option<[Revocation; 2]>,
}

impl Window {
    pub(in crate::review) fn after(ttl: Duration) -> Result<Self> {
        Ok(Self {
            deadline: Deadline::after(ttl)?,
            stop: None,
        })
    }

    pub(in crate::review) fn for_launch(launch: &Launch) -> Result<Self> {
        Ok(Self {
            deadline: Deadline::after(launch.remaining().ok_or_else(|| anyhow::anyhow!(FAILED))?)?
                .cap_at(launch.valid_until()),
            stop: Some([launch.revoked.clone(), launch.revocation()]),
        })
    }

    pub(in crate::review) fn capped(&self, timeout: Duration) -> Result<Self> {
        self.check()?;
        Ok(Self {
            deadline: self.deadline.capped(Deadline::after(timeout)?),
            stop: self.stop.clone(),
        })
    }

    pub(in crate::review) fn check(&self) -> Result<()> {
        ensure!(
            self.deadline.live()
                && !self
                    .stop
                    .as_ref()
                    .is_some_and(|pair| pair.iter().any(Revocation::ended)),
            FAILED
        );
        Ok(())
    }

    pub(super) fn slice(&self) -> Result<Duration> {
        self.check()?;
        Ok(self.deadline.remaining().min(POLL))
    }

    pub(super) async fn expired(&self) {
        let clock = async {
            while self.deadline.live() {
                tokio::time::sleep(self.deadline.remaining().min(POLL)).await;
            }
        };
        if let Some([session, launch]) = &self.stop {
            tokio::select! {
                _=clock=>{},
                _=session.revoked()=>{},
                _=launch.revoked()=>{},
            }
        } else {
            clock.await
        }
    }

    // After an issuance POST, keep reading the bounded credential reply
    // solely to recover and revoke the new token. No extra time is granted.
    pub(super) fn finish_issuance(&self) -> Self {
        Self {
            deadline: self.deadline,
            stop: None,
        }
    }
}
