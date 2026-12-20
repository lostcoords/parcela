# Architecture

Two developers can open different copies of `shop` on the same HTTPS port. One machine service checks the requested name. Each developer's account controls which process can answer for its own checkout.

This page describes the native Linux pilot. The [published CLI](/docs/released) still runs a separate Caddy proxy per login. The two builds have separate installers and no automatic fallback between them.

## Ownership

![One HTTPS edge serves both accounts. Each agent controls only its own supervisor. A separate issuer signs local certificates.](../diagrams/native-ownership.mmd)

| Process | Runs as | Owns |
| --- | --- | --- |
| Installer | Administrator during maintenance | Executable, service definitions, machine policy and enrollment records |
| HTTPS edge | Dedicated service login | TLS sessions, reserved names and permission to open or close streams |
| Local issuer | Separate signing login | Certificate requests for authorized names |
| Account agent | Enrolled developer | Workspace catalog, dashboard actions and connections to verified application ports |
| Run supervisor | The same developer | The processes and logs for one run, including setup and shutdown |

The administrator keeps the root signing material offline from the running services. The issuer has an intermediate signing key and no TCP listener. The edge keeps its own TLS keys in memory. Neither service runs a command from `parcela.yaml`.

The CLI can exit while the supervisor keeps the project running. The edge checks the account identity and its active session before using the private channel to that agent. A project can't tell the edge to connect to an arbitrary address.

## Checkout and data ownership

![A workspace keeps its identity across runs. A second checkout gets a separate data directory even if the Git revision matches.](../diagrams/ownership.mmd)

The account catalog binds a workspace ID to a physical directory and repository. A label is for display. It can change or match someone else's. A new checkout at a missing path can't take over the old workspace's data.

Registration fixes the storage location. A later change to the account default only affects new registrations. The supervisor passes `PARCELA_DATA_DIR` to project commands. The application still decides where it stores records. [External services need their own separation](/docs/frameworks#separate-data).

## Startup and readiness

A terminal start can supply tool directories for this checkout. The agent keeps the list in private workspace storage. A browser can reuse the list but can't edit it. The supervisor checks the recorded input digest before executing commands, including a custom stop. The agent's own environment stays separate.

![A start reserves resources before setup. Only the current supervisor and a verified HTTP listener can publish the route.](../diagrams/lifecycle.mmd)

1. The agent checks the checkout and the approved command plan. It reserves names and ports before starting hooks.
2. The supervisor records the run and the processes it owns. It waits for declared dependencies before starting dependent commands.
3. An HTTP service has to answer its health check and own the expected loopback listener. A worker can use a command that exits successfully when ready.
4. The edge confirms the current route. `parcela status --wait` requires a fresh supervisor report and a new acknowledgment for each HTTP endpoint.

A workspace can report `application_ready: true` while its route is still pending. A lost listener takes that service out of circulation. A separately verified sibling can keep serving requests. The workspace as a whole must be ready for new sharing.

## Proxy and route leases

![The edge checks the HTTPS name and live route. The agent checks the listening process before it connects to the application.](../diagrams/request.mmd)

The installation listens on `127.0.0.1` and `::1`, normally on TCP port 1443. Both sockets belong to the installation. An administrator can select port 443 if both loopback addresses are available.

A **reservation** keeps a hostname for a workspace. A **lease** is time-limited permission to serve a particular run at that address. The agent renews it while the process and route still match. A stale run can't renew a replacement's lease.

The edge terminates HTTPS and forwards the request through the account channel. The agent verifies the process behind the port. Requests retain the browser's hostname. The application can stream a response or upgrade a WebSocket connection. The edge can close existing streams when access ends.

A stopped address can answer with HTTP 503. Visiting it never starts the project. Open the dashboard to review the current command plan and start a new run.

## Shutdown and recovery

The edge stops admitting requests before the supervisor releases the backend. `down --if-run` ties a stop to the run the caller saw. It refuses a newer run in the same workspace.

After a lost connection, the agent checks the saved process identities and the ownership lock. If evidence is missing, it keeps the reservation and reports the uncertainty. An interrupted external stop command may have already taken effect. [Recovery after reboot](/docs/troubleshooting#an-old-stop-is-still-pending) requires a separate owner decision.

A normal stop keeps workspace data and names. Retirement gives up the names. A final hook can have permanent effects and needs a separate local confirmation. See [Retire a checkout](/docs/worktrees#retire-a-checkout).

## Browser access

The dashboard and apps use different origins. A one-use local link opens a dashboard session. Application pages receive no dashboard credentials. The optional private dashboard binds a browser passkey to a specific network peer and account.

![The terminal approves a browser once. Dashboard sign-in and permission to open an app remain separate.](../diagrams/native-private.mmd)

A [shared app](/docs/sharing) has its own grant and visitor decisions. Removing one visitor closes that browser's streams. When you end a share, Parcela blocks new requests immediately. It keeps the name reserved until it confirms the network has stopped advertising it.

## Pull request isolation

![The control site checks identity and approval. The review service alone can start a guest and present its app on a fresh origin.](../diagrams/native-review.mmd)

In the [isolated launch tests](/docs/reviews), the review service owns the GitHub credentials and the single guest slot. It checks the reviewed commit and sends a verified snapshot into a disposable VM. The VM has no host checkout mount or network adapter. A private channel carries application traffic.

The browser runs the returned JavaScript. The preview uses a separate site and requires explicit consent. A working inbox, successful sign-in or available guest slot alone can never authorize execution.

## Source map

| To follow | Start here |
| --- | --- |
| Installation plans and service ownership | [Machine installer](https://github.com/lostcoords/parcela/tree/main/src/machine/install) |
| Account operations and supervisor recovery | [Account agent](https://github.com/lostcoords/parcela/tree/main/src/machine/account) |
| Names, leases and private channels | [HTTPS edge](https://github.com/lostcoords/parcela/tree/main/src/machine/edge) |
| HTTP forwarding and certificates | [Native ingress](https://github.com/lostcoords/parcela/tree/main/src/ingress) |
| Command environment and service checks | [Process supervisor](https://github.com/lostcoords/parcela/tree/main/src/environment) |
| Approval and guest lifetime | [Review service](https://github.com/lostcoords/parcela/tree/main/src/review) |

The [release checklist](https://github.com/lostcoords/parcela/blob/main/specs/native-ingress-evidence.md) separates installed checks from tests with synthetic devices. The full macOS install, live private network and independent PR approval still need verification.
