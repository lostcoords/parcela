//! Ordered requests in both directions on one authenticated socket.
//! A credential commit can call the edge repeatedly while the browser
//! request is pending. Release both directions on EOF, including when an
//! account is stalled inside a storage callback.
use crate::machine::ipc;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::HashMap, time::Duration};
use tokio::{
    net::UnixStream,
    sync::{mpsc, oneshot},
    task::JoinSet,
    time::timeout,
};

const CAPACITY: usize = 16;
const WRITE: Duration = Duration::from_secs(2);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Frame<Q, A> {
    Request { id: u64, body: Q },
    Reply { id: u64, body: A },
}

type Call<Q, A> = (Q, oneshot::Sender<A>);

pub struct Client<Q, A>(mpsc::Sender<Call<Q, A>>);
pub struct Server<Q, A>(mpsc::Receiver<Call<Q, A>>);

impl<Q, A> Clone for Client<Q, A> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<Q, A> Client<Q, A> {
    pub fn pair() -> (Self, Server<Q, A>) {
        let (sender, receiver) = mpsc::channel(CAPACITY);
        (Self(sender), Server(receiver))
    }

    pub async fn call(&self, body: Q, budget: Duration) -> Result<A> {
        let (sender, receiver) = oneshot::channel();
        ensure!(
            self.0.try_send((body, sender)).is_ok(),
            "control_unavailable"
        );
        timeout(budget, receiver)
            .await
            .context("control_timeout")?
            .context("control_disconnected")
    }

    pub async fn closed(&self) {
        self.0.closed().await;
    }

    pub fn live(&self) -> bool {
        !self.0.is_closed()
    }
}

impl<Q, A> Server<Q, A>
where
    Q: Serialize + Send + Sync,
    A: DeserializeOwned + Send,
{
    pub async fn run<I, O, F>(mut self, stream: UnixStream, handler: impl Fn(I) -> F) -> Result<()>
    where
        I: DeserializeOwned + Send,
        O: Serialize + Send + Sync + 'static,
        F: Future<Output = O> + Send + 'static,
    {
        let (mut reader, mut writer) = stream.into_split();
        let mut incoming = 0u64;
        let mut outgoing = 0u64;
        let mut pending = HashMap::<u64, oneshot::Sender<A>>::new();
        let mut jobs = JoinSet::<(u64, O)>::new();
        loop {
            // Never cancel read_exact in the middle of a frame.
            let frame = ipc::read::<Frame<I, A>>(&mut reader);
            tokio::pin!(frame);
            loop {
                let send = tokio::select! {
                    frame = &mut frame => {
                        match frame? {
                            Frame::Request{id,body} => {
                                incoming = incoming.checked_add(1).context("reconnect_required")?;
                                ensure!(id == incoming && jobs.len() < CAPACITY, "invalid_control_request");
                                let reply = handler(body);
                                jobs.spawn(async move {(id, reply.await)});
                            }
                            Frame::Reply{id,body} => {
                                let responder = pending.remove(&id).context("unexpected_reply")?;
                                let _ = responder.send(body);
                            }
                        }
                        break;
                    }
                    ready = jobs.join_next(), if !jobs.is_empty() => {
                        let (id,body) = ready.context("control_interrupted")??;
                        Frame::Reply{id,body}
                    }
                    call = self.0.recv(), if pending.len() < CAPACITY => {
                        let (body,ack) = call.context("control_closed")?;
                        if ack.is_closed() { continue; }
                        outgoing = outgoing.checked_add(1).context("reconnect_required")?;
                        pending.insert(outgoing,ack);
                        Frame::Request{id:outgoing,body}
                    }
                };
                timeout(WRITE, ipc::send(&mut writer, &send)).await??;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const BUDGET: Duration = Duration::from_secs(2);

    #[tokio::test]
    async fn independent_rechecks_can_complete_inside_an_active_request() -> Result<()> {
        let (a, b) = UnixStream::pair()?;
        let (edge, server) = Client::<u64, u64>::pair();
        let sender = edge.clone();
        let edge_job = tokio::spawn(server.run(a, |commit: u64| async move { commit + 1 }));
        let (account, server) = Client::<u64, u64>::pair();
        let agent_job = tokio::spawn(server.run(b, move |request: u64| {
            let verify = account.clone();
            async move {
                let checked = verify.call(request, BUDGET).await.unwrap();
                verify.call(checked, BUDGET).await.unwrap()
            }
        }));
        let mut checks = JoinSet::new();
        for n in 0..8 {
            let client = sender.clone();
            checks.spawn(async move { assert_eq!(client.call(n, BUDGET).await.unwrap(), n + 2) });
        }
        while let Some(done) = checks.join_next().await {
            done?;
        }
        agent_job.abort();
        assert!(timeout(BUDGET, edge_job).await??.is_err());
        assert!(!edge.live());
        assert!(edge.call(31, BUDGET).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_stale_reply_or_duplicate_request_closes_the_channel() -> Result<()> {
        for request in [
            Frame::Reply { id: 47, body: 1u64 },
            Frame::Request { id: 0, body: 1u64 },
        ] {
            let (mut a, b) = UnixStream::pair()?;
            let (client, server) = Client::<u64, u64>::pair();
            ipc::send(&mut a, &request).await?;
            assert!(
                timeout(BUDGET, server.run(b, |n: u64| async move { n }))
                    .await?
                    .is_err()
            );
            assert!(!client.live());
        }
        Ok(())
    }
}
