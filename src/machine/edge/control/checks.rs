//! Account RPCs can only refer to a capability issued on this live channel.
//! Never trust a binding or owner supplied by a project or browser.
use super::*;

impl Broker {
    pub(super) fn current(&self, account: &Account, id: Uuid) -> Result<(Visitor, Proof)> {
        let verified = self.live()?.ticket(account.session, id)?.verified.clone();
        self.network.recheck(&verified)?;
        let live = self.live()?;
        let ticket = live.ticket(account.session, id)?;
        ensure!(
            ticket.verified == verified && account.rpc.live() && live.active(account.session),
            UNAVAILABLE
        );
        let peer = ticket.visitor.peer(account.session.id, &self.tailnet)?;
        Ok((
            ticket.visitor.clone(),
            Proof::verified(monitor(&verified.binding), &peer)?,
        ))
    }

    fn registration(
        &self,
        account: &Account,
        id: Uuid,
        binding: &Binding,
        activate: bool,
    ) -> Result<Answer> {
        let (_, proof) = self.current(account, id)?;
        let mut live = self.live()?;
        let invite = live.invitation.as_ref().context(UNAVAILABLE)?;
        ensure!(
            invite.session == account.session
                && invite.compared
                && invite.selected == Some(id)
                && ipc::stamp()? < invite.ends
                && account.rpc.live(),
            UNAVAILABLE
        );
        live.ticket(account.session, id)?;
        if activate {
            account.channel.activate(&proof, binding)?;
            live.invitation = None;
            Ok(Answer::Done)
        } else {
            Ok(Answer::Confirmed(
                account.channel.stage(&proof, None, binding)?,
            ))
        }
    }

    pub(super) fn check(&self, account: &Account, request: Check) -> Result<Answer> {
        self.expire()?;
        ensure!(
            account.rpc.live() && self.live()?.active(account.session),
            UNAVAILABLE
        );
        match request {
            Check::Reconcile(inventory) => {
                account.reconciled.store(false, Ordering::Release);
                let closed = account.channel.reconcile(&inventory)?;
                account.reconciled.store(true, Ordering::Release);
                Ok(Answer::Closed(closed))
            }
            Check::Invite(id) => {
                let mut live = self.live()?;
                ensure!(!id.is_nil() && live.invitation.is_none(), UNAVAILABLE);
                live.invitation = Some(Invitation {
                    session: account.session,
                    id,
                    ends: ipc::stamp()?.saturating_add(300_000),
                    selected: None,
                    compared: false,
                });
                Ok(Answer::Done)
            }
            Check::Cancel(id) => {
                let unused = {
                    let mut live = self.live()?;
                    let invite = live.invitation.as_ref().context(UNAVAILABLE)?;
                    ensure!(
                        invite.id == id && invite.session == account.session,
                        UNAVAILABLE
                    );
                    live.cancel()
                };
                if let Some(peer) = unused {
                    self.forget_if_free(peer)?;
                }
                Ok(Answer::Done)
            }
            Check::Current(id) => Ok(Answer::Current(self.current(account, id)?.0)),
            Check::Stage { visitor, binding } => {
                self.registration(account, visitor, &binding, false)
            }
            Check::Activate { visitor, binding } => {
                self.registration(account, visitor, &binding, true)
            }
            Check::Verify { visitor, binding } => {
                let (_, proof) = self.current(account, visitor)?;
                Ok(Answer::Confirmed(account.channel.verify(&proof, &binding)?))
            }
            Check::Detach(binding) => {
                // Serialize against both steps of registration. A dropped
                // Stage request can leave a local-only pending credential.
                // A lost Detach reply has the same safe retry semantics.
                let mut live = self.live()?;
                let owner = live
                    .accounts
                    .iter()
                    .find_map(|(id, p)| {
                        p.upgrade()
                            .filter(|entry| entry.session == account.session)
                            .map(|_| *id)
                    })
                    .context(UNAVAILABLE)?;
                ensure!(
                    binding.scope()
                        == &Scope::new(self.installation, owner, &self.tailnet, &self.fqdn)?,
                    UNAVAILABLE
                );
                let assigned = account
                    .channel
                    .snapshot()?
                    .into_iter()
                    .find(|item| item.node() == binding.node());
                if let Some(current) = &assigned {
                    ensure!(*current == binding, UNAVAILABLE);
                    account.channel.suspend(&binding)?;
                }
                live.tickets.retain(|_, t| {
                    t.session != account.session || t.visitor.node != binding.node()
                });
                if assigned.is_some() {
                    let peer = account.channel.unbind(&binding)?;
                    live.abandoned.push(transport(peer));
                }
                Ok(Answer::Done)
            }
        }
    }
}
