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
        previous: Option<&Binding>,
        activate: bool,
    ) -> Result<Answer> {
        let (_, proof) = self.current(account, id)?;
        let mut live = self.live()?;
        let invite = live.invitation.as_ref().context(UNAVAILABLE)?;
        invite.approval_method(account.session, id)?;
        ensure!(account.rpc.live(), UNAVAILABLE);
        live.ticket(account.session, id)?;
        if activate {
            account.channel.activate(&proof, binding)?;
            live.invitation = None;
            Ok(Answer::Done)
        } else {
            ensure!(invite.previous.as_ref() == previous, UNAVAILABLE);
            if let Some(old) = previous {
                account.channel.verify(&proof, old)?;
                account.channel.suspend(old)?;
                let ticket = live.tickets.get_mut(&id).context(UNAVAILABLE)?;
                ticket.sessions.clear();
                ticket.login_challenge = None;
                // Keep the selected ticket for this ceremony and close all
                // connections using its earlier approval.
                ticket.retired = watch::channel(()).0;
            }
            Ok(Answer::Confirmed(
                account.channel.stage(&proof, previous, binding)?,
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
            Check::Invite { id, claims } => {
                // The CLI may have been waiting at its menu since before
                // expiry. An existing control channel can outlive its leaf.
                ensure!(self.slot.current().is_some(), "certificate_unavailable");
                let mut live = self.live()?;
                ensure!(!id.is_nil() && live.invitation.is_none(), UNAVAILABLE);
                live.invitation = Some(Invitation {
                    session: account.session,
                    id,
                    ends: ipc::stamp()?.saturating_add(300_000),
                    selected: None,
                    claims: Some(claims),
                    code_attempts: 0,
                    compared: false,
                    previous: None,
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
            Check::PairingMethod(id) => {
                self.current(account, id)?;
                let live = self.live()?;
                let invite = live.invitation.as_ref().context(UNAVAILABLE)?;
                Ok(Answer::PairingMethod(
                    invite.approval_method(account.session, id)?,
                ))
            }
            Check::Stage {
                visitor,
                binding,
                previous,
            } => self.registration(account, visitor, &binding, previous.as_ref(), false),
            Check::Activate { visitor, binding } => {
                self.registration(account, visitor, &binding, None, true)
            }
            Check::Verify { visitor, binding } => {
                let (_, proof) = self.current(account, visitor)?;
                Ok(Answer::Confirmed(account.channel.verify(&proof, &binding)?))
            }
            Check::Detach { binding, previous } => {
                // Serialize against both steps of registration. A dropped
                // Stage request can leave a local-only pending credential.
                // A lost Detach reply has the same safe retry semantics.
                let mut live = self.live()?;
                let released = account.channel.detach(&binding, previous.as_ref())?;
                live.tickets.retain(|_, t| {
                    t.session != account.session || t.visitor.node != binding.node()
                });
                if let Some(peer) = released {
                    live.abandoned.push(transport(peer));
                }
                Ok(Answer::Done)
            }
        }
    }
}
