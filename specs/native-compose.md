# Private Compose dependencies for a trusted Linux checkout

**B8 candidate.** The native account supervisor supports a small offline
subset of Compose. It can start a local application that runs commands
inside dependencies and consumes their results. Each dependency uses
[Docker's `none` network](https://docs.docker.com/engine/network/drivers/none/).
There is no host TCP address or forwarding for a container. Keep a database
that needs a host TCP connection in the separate loopback recipe. This
feature is disabled on macOS.

## Before granting access

[Docker daemon access is privileged](https://docs.docker.com/engine/security/).
Use a trusted account, project and preloaded images on an engine the account
is already allowed to operate. Giving the project access to this engine also
allows its own commands to control Docker. The checks here protect the
identity of resources managed by Parcela. Use a disposable VM for untrusted
code. The edge, issuer and review guests need no Docker socket.

For the Linux candidate install `/usr/bin/docker` and the system Compose
plugin separately. The operator starts and manages the daemon. Parcela
never grants Docker group access, starts Docker, pulls or builds images.
Docker has its own storage, account and backup policies.

Review both project files in the checkout. Run `parcela init --inputs`
there. In the owner-only JSON file it names, set `DOCKER_HOST` explicitly.
Use mode 600. This example selects the trusted local machine daemon.

```json
{"DOCKER_HOST":"unix:///run/docker.sock"}
```

For an account without access to a machine daemon, prefer
[Rootless Docker](https://docs.docker.com/engine/security/rootless/).
Set `DOCKER_HOST` to `unix:///run/user/UID/docker.sock` instead and
substitute the account's numeric ID. The runtime directory must be private
to the account. Keep the [systemd user manager, D-Bus session and delegated
cgroup](https://docs.docker.com/engine/security/rootless/tips/) available.
A daemon can answer inspection while it lacks permission to start containers.

Parcela checks that Docker reports the selected privilege mode. The
candidate accepts no remote socket, context alias or additional Docker or
Compose environment overrides. It never switches to the machine daemon
when a user daemon is unavailable. Reusing a checkout on another engine
requires inspecting its retained resources first.

## Example with a private named volume

This example assumes a trusted, preloaded `shop-fixtures:local` image with
`/usr/bin/bash`, `/usr/bin/sleep` and `/usr/bin/cat`. Put `compose.yaml`
at the checkout root.

```yaml
services:
  writer:
    image: shop-fixtures:local
    network_mode: none
    command: [/usr/bin/sleep, '900']
    volumes: [records:/data]
  reader:
    image: shop-fixtures:local
    network_mode: none
    command: [/usr/bin/sleep, '900']
    volumes: [records:/data:ro]
volumes:
  records: {}
```

In `parcela.yaml`, list every dependency and use its verified container
ID from the host process or hook. Here `bin/web` is the project's own
foreground server. It must listen on `127.0.0.1:$PORT` and answer at `/`.
The example dependencies exit after 15 minutes, which also stops this graph.

```yaml
version: 1
project: shop
hooks:
  setup:
    depends_on: [dependencies]
    command: |
      set -eu
      docker exec "$PARCELA_COMPOSE_WRITER_ID" /usr/bin/bash -c 'printf ready > /data/seed'
      test "$(docker exec "$PARCELA_COMPOSE_READER_ID" /usr/bin/cat /data/seed)" = ready
services:
  dependencies:
    compose:
      file: compose.yaml
      services: [writer, reader]
  web:
    depends_on: [dependencies]
    command: exec bin/web
    http:
      healthcheck: /
```

Use the enrolled account's CLI to run `parcela up`. The dashboard can
review and stop a Compose workspace. Ordinary setup and prestart hooks
wait for all selected container processes and any image health checks.
Each process receives `PARCELA_COMPOSE_<SERVICE>_ID`.
Letters become uppercase and dots and hyphens become underscores. Names
must stay unique after that conversion.

Only the fields shown in `compose.yaml` are accepted. The argument list
and private named volumes are optional. Use up to eight services and
sixteen named volumes. Every volume defined by an image must have an
explicit named mount. There are no file includes, overrides, interpolation,
builds, published ports, privileged options or bind mounts in the generated
configuration. The Compose node must be independent. A host command is
required.

## What happens on start and stop

After machine port reservation, the account supervisor verifies the local
socket and engine ID. It reserves a random claim and a Compose project name
based on the workspace UUID. It sends a generated document through a
private descriptor to [Compose create](https://docs.docker.com/reference/cli/docker/compose/create/)
with building, pulling and recreation disabled. It checks every stopped
object and records the exact IDs before starting a container. Labels, the
image and command fingerprint, named volumes, mount destinations and access
modes, network isolation and the original engine must agree.

Each start uses the [Docker Engine API](https://docs.docker.com/reference/api/engine/)
over the same verified local socket. The candidate requires API version
1.44. A daemon rejection stops already started siblings before setup.
A lost start reply leaves that exact ID pending until the original daemon
can prove the outcome.

Before recording pending setup and before releasing a host command,
the supervisor checks enrollment and the run's stop request again. If
the owner can prove it never authorized setup, cancelling leaves setup
available for the next explicit start. An uncertain setup still needs
inspection.

While the application runs, one background check inspects all pinned
containers together. The owner can keep reporting a healthy application
during a slow check. If the batch exceeds its two-second deadline or
reports a failed dependency, the owner withdraws the route and stops
the graph.

Use `parcela down` to stop the host graph and then the recorded containers.
If a custom host stop fails, private dependencies can still be running.
Inspect the failure and retry the exact run. The retry verifies the saved
engine and container IDs before supplying them to the unfinished hook.
The supervisor checks the engine and IDs again before stopping containers.
If a stop hook is still owed, restore the reviewed checkout, private
inputs and daemon before retrying. The containers remain assigned even
if a retry finds a changed file. Recovery never starts containers again
to retry a hook. Without an outstanding hook the owner can stop the
recorded containers even if the checkout went missing.

Containers and named volumes stay on the daemon between runs. Parcela
never runs `compose down` or removes volumes. Parcela data snapshots only
cover declared project files and SQLite data. Back up Docker volumes
separately.

The owner can inspect `~/.local/share/parcela/resources/WORKSPACE.json`
and compare the stored daemon, IDs and retained volumes with the original
engine. The inventory stays outside disposable settings. Do not disclose
its contents, edit it or delete it to bypass a check. An interrupted
creation or a changed Compose file requires inspection. An interrupted
launch retains the stop obligation until the original daemon proves which
containers started. After correcting an unavailable engine, inspect
`parcela status` and retry `parcela -w WORKSPACE down --if-run RUN`
when requested. A retry cannot select an identically named replacement.

## Isolated evidence

`scripts/check-compose-vm` boots a disposable 4 GiB Linux KVM guest with
no network adapter, a local daemon and an image assembled from signed
guest packages. Supply signed Arch bootstrap, Docker, Compose, containerd,
runc, libpathrs, Python and any required shared-library packages in that
order. Their detached signatures must be adjacent.

The installed checks require all of the following outcomes.

- Two same-label HTTPS checkouts use separate volumes and exact writer
  and reader IDs. A missing executable stops an already started sibling
  before setup and releases the lease.
- Pausing the real Docker inspection process for eight containers with
  `SIGSTOP` allows a checked stop before setup. Resuming a later inspection
  after 1.3 seconds preserves the same SSE connection. Holding the next
  check past its deadline closes that stream and withdraws the application.
- The dashboard refuses start, service restart, cross-account approvals,
  mismatched workspaces and stale stops. The owner's confirmed stop
  preserves container IDs and volume contents.
- A killed owner can resume or stop the exact graph. A failed host stop
  retains its dependencies through changed-input and changed-file retries.
  A lost dependency withdraws the route. A missing checkout with no
  outstanding host stop still permits cleanup.
- Five exact retries against a replacement daemon on the original socket
  retain the lease and never run a pending host stop. Only the original
  daemon and reviewed run finish cleanup.

Additional stopped-resource tests in the machine guest cover foreign
labels, cross-project network modes, interrupted cleanup and retained
volume bytes.

The default fixture uses an account with explicit access to the guest's
rootful Docker daemon. Run `scripts/check-compose-vm --rootless` with
the same packages and signed RootlessKit archive to test the private
account daemon in a second guest. It has no machine daemon or Docker group
access. It verifies the daemon's UID, denies another user, interrupts the
user bus before launch and repeats the installed two-workspace checks.

The reference guests ran Docker 29.9.2 and Compose 5.6.1. The separate
rootless proof used RootlessKit 3.3.0 in a delegated user scope with the
systemd cgroup driver. Docker Desktop and other cgroup drivers remain
unverified. Container port publication remains unavailable.
