# Approving a browser profile

One trusted terminal issues an invitation for one browser profile and
enrolled login. Approving a shared or unlocked
profile gives anyone using it control of the registered workspaces.
Your usual personal profile works. A person with only the bookmark or a
different browser on the same computer gets no dashboard session.

## First visit

1. Open `ssh -t HOST parcela ui --pair` in a trusted terminal. The
   [user service](../src/machine/account/dashboard/remote/terminal.rs)
   reserves one invitation on the protected owner socket. It expires after
   five minutes or when the terminal disconnects. The terminal prints a
   private one-use link and an independent eight-letter pairing code.
   Each invitation allows five short-code attempts. Those attempts leave
   the high-entropy link available. Both methods claim the same invitation.
2. Open the link in the intended profile and select **Approve this browser**.
   Keep the link private. A permitted peer with the link can claim the
   invitation while the terminal is open. To use the short code instead,
   enter it at the exact dashboard address. Case and the separator are optional. The page removes the fragment immediately
   and sends the claim only in its same-origin registration POST. The
   edge checks its digest before binding the invitation to a peer. A bad
   code leaves the link available. A successful claim consumes both methods.
   An approved browser can open the dashboard with its existing session
   or a fresh proof before claiming the invitation. For a fresh profile on
   a peer already approved by the inviting account, the confirmation warns
   that approval replaces the previous profile. The
   old credential stays active through review. The account and edge pin
   its exact binding and suspend it during confirmed replacement.
   The browser creates a P-256 key pair and saves the non-extractable
   private key in IndexedDB at the dashboard origin. Its public key and
   signature go to the verifier.
3. For the short-code path, compare the hostname, account, network identity and comparison code before typing
   that code in the terminal. Enter without a code cancels. The code has no
   authority outside this specific terminal and pending comparison.
4. The [account verifier](../auth/browser) stores the public key and the
   account-specific binding under `browsers` in its private state. The
   [edge](native-dispatch-evidence.md) routes each allowed peer to one
   account and checks a digest for conflicts. A staged record grants no
   access. Both sides must confirm the same binding before activation.

## Opening the bookmark

Each new session requires a fresh proof. The browser signs a single-use
challenge scoped to registration or login and the exact HTTPS origin.
The verifier supplies the origin from the installed device identity.
AWS-LC verifies the signature against the stored public key. Challenges expire after two minutes, require a separate
`Secure`, `HttpOnly`, `SameSite=Strict` host-only cookie and belong to
one live peer, user and channel. A challenge is consumed before proof
verification. Responses never disclose other profiles or owners.

A successful proof creates a separate, host-only session lasting at most
eight hours. Signing in reads the public record and rechecks the current
edge binding without rewriting either. Session, stream and operation
checks use the live channel. Loss of authority or a restart ends the
session. Reopening the bookmark in the same profile can create a fresh
one.

Restored tabs use the browser’s Web Lock to check for an active session
before asking for a challenge. Only the first tab needs a new proof.
A failed mutation is never resubmitted after sign-in.

**Sign out** ends the current session and stops automatic sign-in.
**Open dashboard** resumes access from the approved profile. To remove
that authority, revoke the device in **Browser access** or use
`parcela ui --devices` and `parcela ui --revoke NODE`. An offline
suspension closes access immediately and needs confirmation after
reconnection. Clear site data only after revocation when possible.
A fresh invitation can replace an existing profile on the same peer.
If replacement is interrupted after suspension, revoke the pending record
and pair again. Another account cannot claim the same peer.

The public record uses version 3. Older experimental credentials cannot
authorize this flow. If an old installation has approvals, revoke them
with the original build before changing builds. Do not clear an existing
dispatch catalog to get around a refusal.

## Reproduce the checks

Run `auth/browser/check --browser` in a disposable Linux environment
with the [browser prerequisites](native-private-access.md#run-the-disposable-checks).
It creates an isolated network namespace, temporary test CA and browser
profile. The harness supplies synthetic identities and starts a real
browser. No host trust, network or account configuration changes.

On 20 December 2026, 22 account tests and 12 browser checks passed.
The cases cover mismatched profiles and origins, purpose, replay,
terminal loss, wrong comparison, stale identity, interrupted activation,
login without a credential rewrite, certificate rotation, disconnects
and revocation. The [guest checks](native-private-access.md) exercise
the installed UI and a separate browser. The [current pilot](native-ingress-evidence.md#private-dashboard)
confirmed that the owner paired their usual Brave profile on the Mac.
Tower reported one active approval. Return after restarting the owner's
browser still needs confirmation on the live device.
