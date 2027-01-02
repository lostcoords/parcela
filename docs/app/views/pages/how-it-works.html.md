# How it works

Two copies of an app can't listen on the same port. Parcela gives each server its own port behind the scenes and one fixed HTTPS address to open. The browser always uses the same port, and the hostname selects the checkout.

## The pieces

![A project can have two checkouts. Each has its own workspace ID, data directory and running services.](../diagrams/ownership.mmd)

A **project** describes how to start your app. A **workspace** records one checkout and its data location. Each start creates a **run**. A run can include a web server, a worker or any other foreground command the project needs.

A workspace can exist without a run. You can change branches in the same directory and keep its local addresses. A sibling directory gets a different identity.

## Names

| What you open | Example host |
| --- | --- |
| Main checkout | `shop-k4h7nv2q5z.localhost` |
| Signup worktree | `signup-shop-p3v6wc4m7h.localhost` |
| API in the signup worktree | `api-signup-shop-b5w3mg36n4.localhost` |

Each HTTP service gets a reserved name. The readable part helps you recognize it. The suffix distinguishes reservations, even when two developers chose the same label. Read the complete URL from `parcela status`. The default installation adds `:1443`.

The service without a subdomain owns the main address. Workers have no browser address. The dashboard has a separate hostname and its own sign-in.

## A request

![The browser sends HTTPS to the edge. The user service checks the app server before connecting.](../diagrams/request.mmd)

The HTTPS edge checks the requested name against an active registration. The owner's user service checks the server listening on the assigned port. A different process that takes over the port can't inherit the old route.

Parcela forwards the hostname the browser used. Configure your app to accept that host. For links and callbacks, use the public HTTPS origin in `PARCELA_URL`.

## Sharing

![Starting an app doesn't share it over the network. Sharing one service and approving one visitor are separate decisions.](../diagrams/sharing.mmd)

A private network address in the launch plan tells the app which origin it may need to accept. Publishing the address requires a [share grant](/docs/sharing). Opening the app also requires browser approval.

## Lifecycle

`parcela down` ends the run. The reserved name stays in your account so a later run can use it again. The dashboard can show a reserved name even when there's no process behind it.

Stopping an app leaves its data in place. To give up a name permanently, [retire the registration](/docs/worktrees#retire-a-checkout). For the underlying permission checks, see [Architecture](/docs/architecture).
