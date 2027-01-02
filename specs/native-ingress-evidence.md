# Native release evidence

The [acceptance contract](native-ingress-contract.md) defines B1–B12 and N1–N12. A reference result records historical behavior, including failures. Only a successful test against the replacement counts towards its gate. The offline checks use disposable guests, private filesystem roots and temporary browser profiles. The live device test and Tower pilot below had separate operator approval.

## Release decision

**The source builds only the native CLI.** Published v0.14 binaries remain separate.
This change does not authorize a release or installation upgrade. Each capability needs its own evidence. The authorized
Tower pilot runs the Linux candidate with one private dashboard and two
local apps. Its results apply only to that installation. They do not authorize
changes to another installation or a public release.

| Gate | Evidence available | Still required |
| --- | --- | --- |
| A · Baseline | Pinned v0.14.0 reference, six broken streams, counted behavior checks and required native CI | Compare native behavior against the recorded baseline |
| B · Forwarding | [Rails, Vite and H2](native-rails-evidence.md), HTTP cases, cancellation and [two-account budgets](native-budget-evidence.md) on Linux | Keep HTML unchanged. Gate optional widget injection independently |
| C · Trust | [Exact issuer, chain rotation and selective removal](native-ingress-issuer.md), [Arch sudo approval and removal](native-ingress-issuer.md#interactive-approval-in-an-arch-guest), temporary Linux browser trust, read-only Apple policy | Confirm system approval and retirement on disposable macOS. Verify the distribution-specific tools before claiming support |
| D · Installation | [Installed Linux lifecycle](native-lifecycle-evidence.md), [listener ownership](native-listener-evidence.md), [worktrees](native-worktrees.md), [Compose](native-compose.md) and [boot](native-headless-boot.md) | Exercise clean multi-user macOS installation, launchd, logout, recovery and removal. Verify physical sleep separately from guest S3 |
| E · Dashboard | [Browser approval](native-browser-approval.md), [pilot update](#private-dashboard) and [previous live HTTPS check](native-private-access.md#live-dashboard-result) | Verify return after a browser restart on the live Mac, peer loss and certificate renewal |
| E · Sharing | [LAN](native-lan.md), [device](native-private-access.md) and both private naming strategies in isolated tests | Verify both app naming strategies on real devices, direct and relayed paths, renewal, withdrawal and retirement on supported hosts |
| E · Reviews | [Installed inbox and isolated launch](native-review-control.md), [read-only private GitHub check](native-review-github.md#private-repository-check), real nested guests | Test an independently approved private revision over the actual private device, physical power loss and representative resource use. Optional write reporting stays disabled |
| F · Replacement | [Offline v0.14 retirement](native-cutover.md) and [candidate archives](native-core-evidence.md) | Meet the local gates, test all target archive and OS combinations, account for retained resources, verify retirement on existing installations and recheck every user entry point |

## Remembered access, port 443 and faster checks on 2027-01-03

- **N11, isolated Linux VM.** `scripts/check-native-device-vm --apps` passed
  on Linux x86-64 with the synthetic SDK. A device paired with the owner's
  dashboard opened that owner's app without a request, and the other owner's
  app refused it. A browser on another device needed approval and kept it
  after the share ended and started again. After revocation it was refused in
  the next share too. A refused proof on a second device is a unit test.
- **Two loopback ports, fixture only.**
  `tests/fixtures/hmr/check-dashboard-alias.mjs` passed. Both ports served the
  same names and certificates from one listener.
- **Tower pilot.** The first installation with port 443 failed to start. The
  startup cleanup closed the second pair of sockets, and the journal accepted
  only the same broken build. Both are fixed: the cleanup keeps the number of
  sockets systemd passed, and a corrected build can finish an interrupted
  installation. Tower then answered on 443 and 1443. The VM policy now turns
  on both ports. A private domain serves one app on the real tailnet. From
  the paired Mac, `curl` followed the short name to the app and loaded its
  page and stylesheet without an approval. The zone's dashboard name
  redirected to the device and answered 200. Rails accepted the shared host
  from Parcela's own variable. No browser check was recorded,
  and no other person's device has asked for access.
- **N8, fixture only.** `tests/fixtures/hmr/check-dashboard.mjs` covers the
  actions that no longer ask for confirmation.
- CI now runs the checks that need no compiler first, then Linux, then macOS.
  The new order has not run on GitHub yet.
- **Not run.** The other VM modes and macOS as a host.

## Sharing on start and the connection map on 2027-01-02

- **N11, isolated Linux VM.** `scripts/check-native-device-vm --apps` passed
  on Linux x86-64 with the synthetic SDK. With **Share apps on Tailscale when
  they start** on, a healthy app was shared once in each run. An ended share
  did not return in the same run, and the other owner's app stayed private.
  The run also covered sharing from the paired dashboard, separate browser
  approval, Services, an operator domain, renewal and retirement. The browser
  steps now follow the current dashboard layout.
- **N8, fixture only.** `tests/fixtures/hmr/check-dashboard.mjs` passed with
  the map, project colors, the sharing switch and its review.
- `cargo fmt --check`, Clippy, `cargo test` and `scripts/check` passed.
- **Not run.** The other VM modes, `scripts/check-native`, macOS and a share
  on a real tailnet.

## Dashboard rebuilt around checkouts on 2027-01-02

- **N8, N11, fixture only.** Projects shows one card per checkout. Each
  checkout has its own page with Services, Commands & data and Details.
  Services holds the links, shares and visitor approvals of each app. Issues moved to the top of Projects, and the dashboard is light
  only. `tests/fixtures/hmr/check-dashboard.mjs` passed in headless Chromium
  for local and paired browsers, including one-use approvals, stale
  revisions, rejected writes, focus, Back and Forward, and widths from 320
  to 1366 pixels.
- `cargo fmt --check`, Clippy, `cargo test` and `scripts/check` passed on
  Linux x86-64.
- The templates and controls were rebuilt with the published Lostcoords UI
  0.33.0 package. `bun run check` passed. The fixture also covers the
  collapsed rail, its keyboard labels, its saved width and, on
  every frame of the slide, that no icon moves. The other checks run with
  reduced motion. `scripts/live/native-device-browser.mjs`
  follows the new paired-device text but has not been run.
- **Not run.** `scripts/check-native`, the VM checks and macOS were not
  exercised with this layout.

## Checkout disclosure and icon controls on 2026-12-28

- **B1, B3, partial.** For jj change `ulmuooqr` the macOS dashboard
  fixture passed in headless Chromium and Brave with simulated local and
  paired responses. The checkout chevron, status, logs and stop controls
  held their positions through expansion at five widths from 320 to
  1366 pixels. The fixture checked icon labels, keyboard focus hints,
  phone targets, service controls, host-only addresses and reservations.
  Chromium previews checked long names and URLs at 12 widths.
- **B5, N2, N5, partial.** The macOS standard and native checks passed,
  including 100 forwarding cycles without a WebSocket or HTTP/2 reconnect,
  27 HTTP cases and grant withdrawal. Ignored tests, the Linux suite,
  installation guests and live device pairing remain unverified here.

## Checkout card and actions on 2026-12-28

- **B1, B3, partial.** On macOS, headless Chromium and Brave passed the
  local and paired dashboard fixture for jj change `vrnwuxvz`. It covered the
  **Checkouts** source picker, Git and jj reviews, local links, host-only
  text, reservations, service actions and separate hooks. Chromium also
  displayed long checkout names, service names and URLs at 12 widths
  from 320 to 1366 pixels without horizontal overflow. These tests used
  simulated dashboard responses. The installed device guest, live pairing
  and Linux browser checks were not run.
- **B5, N2, N5, partial.** On macOS, `scripts/check` passed with Python
  3.14 and the physical path to the user temporary directory. The default
  symlinked path failed SQLite checks, and system Python lacked
  `Path.hardlink_to`. Ignored and platform-specific tests remain unverified.
  `scripts/check-native` passed 100 forwarding cycles without a WebSocket
  or HTTP/2 reconnect, 27 HTTP cases and the grant withdrawal checks.

## Compact checkout services on 2026-12-28

- **B1, B3.** The service rows share a compact list with aligned names,
  statuses and actions. Endpoint details sit under their service. Startup
  hooks have their own heading and spacing. Chromium previews covered
  seven widths from 320 to 1366 pixels. The full dashboard fixture passed
  in Chromium on macOS and in Chromium and Brave on Linux.
- **B5, N2, N5, N8, N11, partial.** The standard and native checks passed
  on macOS and Linux. Tower installed `db1b119650f6`. Running services,
  the existing CA and paired approvals matched verification. The Mac
  received the expected dashboard assets over HTTPS. Wariwari returned
  HTTP 200 at `/` and `/up` with zero shares.

## Checkout spacing and Tailnet sharing on 2026-12-28

- **B1, B3.** The expanded checkout aligns Services, service names, hooks,
  and disclosure labels. The paired preview fit seven widths from 320 to
  1366 pixels. Dashboard fixtures passed in Chromium on macOS and in
  Chromium and Brave on Linux. They verified the until-stopped review
  and the link shown for a verified short address.
- **B5, N2, N5, N8.** Standard and native forwarding checks passed on
  macOS and Linux. Linux private checks passed 614 library tests and the
  status schema check. The browser approval gate and isolated embedded
  transport edge check passed. The private tests covered a share beyond
  one hour and a redirect tied to the original publication. The isolated
  Linux LAN check passed TLS, discovery, conflict and withdrawal.
- **N8, N11, partial.** Tower installed `e2bbd0708188`. Its running services
  matched the built executable, and the CA and existing browser approvals
  matched the preflight. The Mac received the expected JavaScript and CSS
  over verified HTTPS. Wariwari returned HTTP 200 at `/` and `/up` with
  zero shares.
- **E · Sharing, open.** Tower uses Tailscale Services. An operator-zone
  redirect still needs DNS and a matching certificate on the tailnet.
  Live publishing, the disposable archive install, and the device and
  LAN guest checks were not exercised. Tower lacked the guest emulator
  and the signed guest inputs.

## Checkout card and disclosure motion on 2026-12-28

- **B1, B3.** The checkout title, details and actions share one surface.
  Chromium and Brave fixtures verified animated expansion and collapse,
  reopening during a collapse, retained focus and immediate keyboard
  toggles with reduced motion. The paired preview was checked at 1366 and
  320 pixels. Chromium also passed the dashboard fixture on macOS.
- **B5, N2, N5.** Standard and native forwarding checks passed on Linux
  and macOS. Linux private checks passed. The Lostcoords UI checks passed
  with their existing two warnings.
- **N8, N11, partial.** Tower installed `288063c7095c` and cleared the
  operator-approved pending Wariwari share. The CA and paired browser
  approvals matched the preflight. The Mac received the updated JavaScript
  and CSS over verified HTTPS. Wariwari returned HTTP 200 at `/` and `/up`
  with zero shares.

## Dashboard layout and Lostcoords UI 0.32 on 2026-12-28

- **B1, B3.** The paired dashboard previews covered Projects, an expanded
  checkout and Services at 1366 and 320 pixels in both themes. Chromium
  and Brave verified the inset checkout actions, aligned service statuses,
  startup hooks outside the service index, host-only routes and checkout
  actions for Git and jj. The documentation suite passed 24 tests. Both
  app guides were regenerated from Lostcoords UI 0.32.0 at `7f3e1bad4137`.
- **B5, N2, N5.** The macOS and Linux standard and native forwarding checks
  passed. Linux private checks passed 612 library tests and the status
  schema check. The installed checkout guest fixture labels were updated.
  That guest was not rerun.
- **N8, N11, partial.** Tower installed `48d060014847`. The executable
  and running services matched the build. Existing dashboard approvals
  and the CA matched the preflight. The Mac received the tested JavaScript
  and CSS byte for byte over verified HTTPS. Wariwari returned HTTP 200
  at `/` and `/up` with zero shares.

## Browser approval from a one-use link on 2026-12-28

- **B1, B3.** Chromium and Brave fixtures left the invitation unclaimed
  until browser consent. Approval opened the dashboard without a terminal
  comparison. The short-code flow still waited for its terminal comparison.
  Returning profiles could use a session or fresh proof before claiming a
  link. The documentation suite passed 24 tests.
- **B5, N2, N5.** Standard checks passed on macOS and Linux. The macOS
  native forwarding checks and the Linux private suite passed. The latter
  passed 612 library tests and the status schema check. The isolated browser
  proof and synthetic transport edge suites passed.
- **N8, N11, N12, partial.** Tower installed `44d3e9b74dbe`. The running
  edge, issuer and user service matched the new binary. The private
  dashboard became ready after the service restart and served the exact
  updated script to the Mac over verified HTTPS. The CA and enrolled
  approval matched the preflight. Wariwari returned HTTP 200 at `/` and
  `/up` with zero shares. A new live pairing, the release archive
  installation check and the five installed guest modes remain unverified.

## Returning browsers and profile replacement on 2026-12-28

- **B1, B3.** Chromium and Brave fixtures opened the dashboard from an
  invitation using a valid session or a fresh browser proof. A fresh profile
  waited for terminal confirmation. The Linux isolated browser proof suite
  kept the existing session open after a wrong code, signed it out after
  confirmation, and accepted the new key. Explicitly suspended approvals
  could still be replaced in the proof fixture.
- **B5, N2, N5.** `scripts/check` and `scripts/check-native --private`
  passed on Linux. The private suite passed 612 library tests and the
  status schema check. The synthetic transport edge suite passed. On
  macOS, `scripts/check`, `scripts/check-native` and the standalone browser
  proof unit tests passed.
- **N8, N11, N12, partial.** Tower installed `e5173c5e1efc`. The running
  edge, issuer and user service matched the new binary. The CA and active
  approval matched the preflight. The Mac received the exact dashboard
  script over verified HTTPS. Wariwari returned HTTP 200 at `/` and `/up`
  with zero active shares. The live browser profile, phone pairing, the
  release archive installation check and the five installed private-access
  guest modes remain unverified. Tower lacks QEMU and guest inputs.

## Short dashboard pairing codes on 2026-12-28

- **B1, B3.** Chromium and Brave covered the eight-letter code, the
  one-use link, replay refusal and the recovery message for an existing
  approval. The documentation suite passed 24 tests.
- **B5, N2, N5.** The macOS and Linux standard suites passed, along with
  the macOS forwarding suite. The Linux private suite passed 611
  library tests and the status schema check. The Linux browser proof
  suite and synthetic transport edge suite passed.
- **N8, N11, N12, partial.** Tower installed development revision
  `8998eecfd5d2` with the existing feature set. The edge, issuer and user
  service matched the new binary. The CA and active Mac approval
  matched the preflight. The Mac received the new pairing form and
  script over trusted HTTPS. Wariwari returned HTTP 200 at both its
  root and readiness path with zero active shares. Fresh owner approval,
  phone pairing and the installed VM checks remain unverified.

## Tower development upgrade on 2026-12-28

- **N8, N11, partial.** The owner authorized installing development
  revision `6712326531c8` on Tower. Tower built an optimized Linux x86-64
  executable with `native-lan,native-tailnet` from a verified source
  export. The plan preserved the two enrollments, listeners, tailnet
  policy and CA, and identified one active account. After stopping the
  exact Wariwari run, the idle plan matched. The installed CLI, HTTPS
  edge, issuer and user service matched the new binary digest
  `3f4f0c577e35989b072d0db00f0346ffe34d66dfc3e298738dd8f4287062c282`.
- **B1.** Wariwari restarted with its saved tools and its original
  registration. The app and its readiness path returned HTTP 200 over
  verified loopback HTTPS. The run reported no active shares.
- **N12, partial.** The approved browser records matched the preflight.
  The Mac fetched the new pairing form and exact script over trusted
  private HTTPS. This upgrade did not exercise a new live approval or
  a phone. The installed VM checks remain open.

## One-use dashboard invitations on 2026-12-28

- **B1, B3.** Chromium and Brave ran the intercepted private dashboard
  fixture. An incorrect code left the invitation available. Opening the
  link stripped the fragment, sent the claim in the registration POST,
  waited for terminal approval and opened the dashboard. Reuse was
  refused. The 320-pixel check covered the manual entry and recovery
  controls. The documentation suite passed 24 tests.
- **B5, N2, N5.** `scripts/check` passed on macOS and Linux x86-64.
  The macOS `scripts/check-native` passed the 100-cycle test, 27 HTTP
  cases, withdrawal and revocation.
- **N12, partial.** Linux x86-64 `scripts/check-native --private` passed
  610 library tests and the status schema check. The new tests covered
  wrong, expired and reused claims and rejection of a registration body
  without a valid code. The isolated `auth/browser/check --browser`
  suite and the Linux synthetic `transport/tsnet/check --edge` passed.
  This change has no live Tower, phone or installed VM pairing result.

## Dashboard onboarding on 2026-12-28

- **B1, B3, B9.** Headless Chromium and Brave ran the intercepted Dashboard
  fixture. At 320 CSS pixels the private sign-in page kept pairing instructions
  and a refused invitation usable, and Services showed the Tailnet action.
  The fixture exercised copying the new checkout's start command and opening
  Browser access for the exact share. The app link appeared only after the
  simulated publication. The documentation suite passed 24 tests.
- **B5, N2, N5.** `scripts/check` passed on macOS and Linux x86-64.
  `scripts/check-native` passed on macOS, including the 100-cycle check,
  27 HTTP cases, withdrawal and revocation. The Linux x86-64 private
  build passed `scripts/check-native --private` with 608 library tests
  and the status schema check. The macOS `transport/tsnet/check --archive`
  passed offline linkage and the two Rust archive tests.
- **N12, partial.** The Linux `auth/browser/check --browser` passed the
  network-isolated browser proof suite. The Linux synthetic edge suite
  passed `transport/tsnet/check --edge` after pruning unused transport
  lockfile entries. Tower reported a healthy private dashboard and one
  active approval on the installed version. The live
  browser profile, phone pairing and installed private-access guests were
  not exercised with this candidate. The available Tower test host lacked
  QEMU and the signed guest bootstrap for the installed checks.

## Dashboard controls on 2026-12-28

Apple silicon, native.9, protocol 12. The dashboard moved from
`@lostcoords/ui` 0.30.0 to the local 0.31.0 build at `c892edc25387`.
A clean build from that checkout and the frozen Bun lockfile reproduced
the embedded HTML, CSS, fonts and notices byte for byte.

- **B1, B3.** The dependency change alone produced identical Chromium
  screenshots of Projects, Services and a failed restart review. After
  adopting the kit icons, row buttons and outlined fields, all six
  fixture service rows still measured 56 pixels at 1366 pixels wide.
  Production control CSS grew from 56,874 to 56,959 bytes. Local colors
  preserve the orange selection and navy actions. The kit checker still
  flags the native dialog and clipboard handlers.
- **B1.** In a 320 × 568 Chromium fixture the kit's focus and layout
  assertions passed after a rejected restart review and after Back
  returned to Restart. A rejected start submitted once, removed the
  approval and focused Cancel. At the same size, a keyboard restart
  from Logs received a simulated HTTP 409. Cancel took focus, Enter
  returned focus to the log button and a retry required a new review.
  Simulated composition events, including key code 229, preserved search
  and worktree drafts. Physical keyboard input remains unverified.
- **B1, B3.** Headless Chromium loaded both fonts and the generated navigation
  controls from the compiled Rust HTTPS fixture. The single-account and
  remembered-account shortcut checks passed with disposable profiles.
- **B1, B3, B9.** Chromium and Brave passed the intercepted local and paired
  dashboard fixtures, including pending routes, host-only addresses and
  returning to filtered logs after a rejected restart review. Additional
  Chromium checks used 48 synthetic services at nine widths from 320 to
  1440 CSS pixels. Back preserved the log filter and scroll position. Late
  responses could not replace the current logs or enable restart on a new
  run. The Rust log reader rejected a stale checkout revision.
- **B1, B3.** Chromium and WebKit kept the Projects and Services headings,
  search, filters and content aligned at six widths from 320 to 1440 CSS
  pixels. The disclosure stayed centered beside Logs when expanded.
  Chromium checked 24 checkouts in 12 groups at 19 widths from 320 to
  1440 pixels. Project names, checkout names and stacked URL text shared
  the same left edge without horizontal page overflow. Only checkouts
  within the same project retained an inset divider. At 320 and 1366
  pixels, axe reported no violations on Projects, Services, Logs,
  Settings, Issues or Browser access in light and dark mode.
- **B1, partial.** The intercepted WebKit fixture passed local sign-in and
  sent the expected Origin without a Referer on the registration request.
  Playwright WebKit raised `DataCloneError` while storing the non-extractable
  browser key in IndexedDB. Pairing stopped before approval. Chromium and
  Brave completed the simulated registration and sign-in.
- **B5, N2, N5.** `scripts/check` passed with Python 3.12 and a physical
  `TMPDIR` (`cd "$TMPDIR" && pwd -P`). The default symlinked directory failed
  SQLite's path checks and the system Python 3.9 lacked `Path.hardlink_to`.
  The library had 356 passes and 12 ignored tests. One integration case was
  ignored and one Python case skipped. `scripts/check-native` passed 27 HTTP
  cases, 100 cycles with 302 acknowledged pings and SSE events, and the
  withdrawal and revocation tests.

### Tower pilot at `52dfc7374a06`

The authorized pilot used a verified Linux x86-64 release-profile archive
with `native-lan,native-tailnet`. Both accounts were idle before installation.

- **B1, B3.** Headless Brave and Chromium on Tower signed in with temporary
  local profiles, loaded both fonts and the kit navigation, switched between
  Projects and Services and signed out. The project mark and action buttons
  aligned with the filter bar at 320, 390, 1024 and 1376 CSS pixels. A Mac
  fetched the existing private sign-in page over trusted HTTPS and received
  the matching dashboard JavaScript, kit CSS and app CSS.
- **B5, N2, N5.** Linux `scripts/check` passed with 483 library tests and
  18 ignored. The 23 Python tests passed. `scripts/check-native` passed the
  27 HTTP cases, 100 cycles and withdrawal and revocation checks. The
  isolated HTTPS shortcut tests passed on both Linux and macOS.
- **N8, N11, partial.** The upgrade from native.4 to native.9 retained both
  enrollments, the policy, CA, loopback port 1443, device receipt and
  browser approvals. Both accounts passed doctor. The CLI, issuer, edge
  and boot-enabled user service reported native.9 with protocol 12. The
  next installation plan had no changes.
- **B1, partial.** A start review caught two missing saved tool directories.
  After a database backup, an approved start inside the updated Wariwari
  checkout refreshed the tool path. Both services ran at the previous local
  origin. The home page and health check returned HTTP 200 over verified
  HTTPS. Brave listed three jj workspaces, canceled a creation review,
  switched service logs and returned from restart review to the same stream.

The paired owner's return after this upgrade, actual workspace creation,
restart, live sharing and the full release matrix remain unverified here.

## Dashboard shortcut on 2026-12-23

Native.9, protocol 12. These are partial results.

- **B1, B3.** The new Chromium fixture exercised two isolated HTTPS listeners
  on Apple silicon. It followed the single-account redirect and selected an
  account with a second enrollment offline. It checked the saved preference
  on both ports, a fresh signed-out browser, the authenticated return visit,
  fragment replacement and a separate confirmation for links from another
  site. Account selection initially failed in Chromium. The picker now sends
  same-origin referrers for its own form and completes the submission before
  navigating to the dashboard. The shortcut received no dashboard session.
- **B5, N2, N5.** On macOS, `scripts/check` passed with 356 library tests
  passing and 12 ignored. One Python case was skipped. `scripts/check-native`
  passed the forwarding, cancellation and withdrawal checks.
- **N3, N8, N11.** The extra listener rejected application and account
  dashboard SNI. The Mac listener and read-only trust suites passed, as did
  the separate four-socket activation test. Linux arm64 passed 42 targeted
  checks and a separate kernel descriptor handoff. The default Linux
  x86-64 target passed cross-compiled Clippy. These checks do not cover
  the full Linux x86-64 private build, installation VMs or two real OS logins.

**N8, N11 · Installed Mac at `86e0eb84`.** The first staging attempt
stopped on an outdated directory check in the local upgrade helper before
changing the running installation. After correcting that check, the approved
upgrade from native.8 preserved enrollment, CA fingerprint and the primary
port. The CLI, edge, issuer and user service reported native.9. The existing
app restarted and returned HTTP 200 on its original HTTPS health URL.
The shortcut returned HTTP 303 to the existing account dashboard on both
loopback families at 443 and 1443. A separate request to
`https://parcela.localhost/` with system trust and ordinary name resolution
also returned HTTP 303 over HTTP/2. The dashboard JavaScript and CSS matched
the local build byte for byte.

To repeat the local browser check with Playwright and Chromium installed
under `tests/fixtures/hmr`, run as an ordinary developer in the repository.

```sh
libtest=$(cargo test --locked --lib --no-run --message-format=json | jq -r 'select(.profile.test and .executable) | .executable')
node tests/fixtures/hmr/check-dashboard-alias.mjs "$libtest"
```

## Local dashboard update on 2026-12-23

Apple silicon, native.8, protocol 12. These are partial results for one Mac.

- **B1, B3, B9.** The local and paired dashboard fixtures passed in headless
  Chromium and Brave. The address and Open action share one link in Projects,
  Services and Browser access. The fixtures checked pointer actionability,
  pending routes, host-only addresses, expired grants and stale run IDs.
  They used intercepted requests. No live private network was involved.
  After Brave exited, its crash reporter held the fixture's output pipe open.
  Stopping that orphan let the test runner finish.
- **B5, N2, N5.** `scripts/check` passed with 351 library tests passing,
  12 ignored, and one Python case skipped. `scripts/check-native` passed
  the 100-cycle forwarding fixture, 27 HTTP cases and grant withdrawal.
- **N8, N11.** A local upgrade from native.7 kept the enrollment, trust
  fingerprint and listener port. The installed CLI, user service, edge and
  issuer reported native.8. The existing dashboard bookmark served the
  exact JavaScript and CSS from the build over verified HTTPS. The restarted
  application returned HTTP 200 at its original address. This did not cover
  interrupted installation, a second login or Linux.

## Single runtime verification on 2026-12-21

Linux x86-64, built from source. These checks cover the change that removes the
Caddy runtime and the Rails dashboard generator. The archive results below
belong to earlier revisions.

- **Gate A.** `scripts/check` passed 471 library tests, 13 integration tests and
  23 Python tests. Rust 1.100.1 Clippy passed on the default build,
  `private-ingress` and `native-review,native-lan`. The private check passed
  both Go race suites, 596 library tests and the separate status schema test.
- **B1, B5–B7, N2, N5.** The Chromium fixture exercised the local and paired
  dashboard. The forwarding fixture passed 100 cycles without a WSS or HTTP/2
  reconnect and verified withdrawal. The listener suite passed the two-account
  and systemd checks and all 24 supervisor tests. The first run exposed a race
  in the test before the child started. The fixture now waits for an echo before
  racing exit against ownership checks.
- **B2, N2, N5, N8.** The Chromium Vite check recorded 100 cycles and 12
  edits over one WebSocket with no reloads or disconnects. Two profiles
  exercised consent and revocation. The isolated issuer test covered rotation,
  crash recovery and preservation of unrelated trust.
- **B7, B8, N3, N4, N11.** The first installation guest lacked Git's
  libz-ng dependency. With the signed library included, all 47 checks passed
  in the networkless Linux guest, including service recovery, tool paths,
  Git and jj worktrees, setup, teardown and installation interruption.
- **B8.** All 22 rootful Docker Compose guest checks passed after updating
  the isolated engine fixture to declare a host command. This includes volume
  retention, interrupted cleanup and rejection of a replacement daemon.
  Rootless Docker was not rerun.
- **B9, N9.** The Linux LAN namespace check, 14 installed guest checks and both
  Chromium and Brave guest flows passed. No physical LAN or tailnet was used.
- **B10–B12, N10.** The isolated review channel passed. Brave completed all 15
  review cases. Chromium reached a guest startup timeout in the expiry case.
  Expiry and the remaining static site case passed on a targeted rerun. Each
  browser also completed 12 Vite edits over one WebSocket in a disposable VM.
  These runs used synthetic authorization and local source fixtures.
  A separate certificate test raced the control DNS worker by advancing
  simulated time early. Waiting for both renewals passed 30 consecutive
  repetitions and all 173 private ingress and review tests.

This run does not establish macOS installation, signed package behavior, a
live private review or an upgrade of the Tower pilot.

## Projects and service management at `b38191ab0262`

The Linux x86-64 archive with `native-lan,native-tailnet` has SHA-256
`6c69fd07e533378cbaa4f3b949fee40bca9e642b1ec254ef6af5523856e1e8ee`.
The executable has SHA-256
`0783a009fef5f02ceefb62f01a575adb9a092f86a61c668f9faf13158836437e`.
These are local pilot builds. The installed account and LAN checks use this
archive. The HMR browser fixture and embedded-device fixtures use separate builds.

| Scope | Observed on 20 December 2026 |
| --- | --- |
| Repository | `scripts/check`, `scripts/check-native`, `scripts/check-native --private`, the review VM Clippy check and the combined LAN and tailnet account tests passed. A concurrent VM build initially replaced the released CLI during the environment suite. With the outputs separated all 18 environment tests passed. |
| B · Browser and transport | The forwarding fixture passed 27 HTTP cases and 100 cycles with 302 pings. In a separate installed Linux guest, Chromium and Brave each applied 12 Vite changes during 100 supervised cycles in 89.7 seconds. Each received 897 Rails Live events. Neither reloaded or reconnected its WebSocket, HTTP/2 or event stream. The edge kept its PID. |
| D · Installation | All 47 installer checks passed with Git and jj installed. The guest created and removed a stopped jj workspace while preserving source edits. The headless guest passed 16 checks over four boots upgrading the previous Tower binary to this archive. The headless test has no enrolled device. |
| D · Worktrees | Linux jj 0.46 and macOS jj 0.47.1 created a sibling from the recorded revision with unrecorded edits and private configuration IDs present. Both platforms checked clean linked removal and refused dirty and unsupported layouts. Listing and creation leave the original files alone. New workspaces use the exact operation ID because jj 0.47 rejects `--ignore-working-copy` on creation. |
| E · Controls | Chromium and Brave passed the local and paired dashboard fixture, including per-service log paging, safe colors, following, filtering, stale responses and separate folder confirmation. The installed account tests verified private logs, a service restart, replay denial and independent sessions. |
| E · LAN | The network namespace test covered interface changes and daemon loss. The archive passed 16 checks across two guests, including separate accounts, exact TLS, browser comparison, cancellation, revocation and withdrawal in Chromium and Brave. |
| E · Private upgrade | A one-off two-boot guest passed 19 checks. It built both `731e09f10ebc` and `b38191ab0262` with the same synthetic device SDK and guest issuer. It paired two accounts on the first build, stopped the test app, upgraded in place and retained both approvals, policy, device and service URL. After reboot both saved profiles rejected the old sessions and signed back in. Brave created a stopped Git sibling, kept and registered the folder again, rejected stale deletion after a file changed and removed only the clean sibling after a fresh review. |
| E · Mac client | On Apple silicon, Clippy, 83 focused Rust tests and five driver tests passed. One opt-in test was excluded from the unit run. The separate Mac client check passed 21 checks in headless Brave against a Linux guest with a synthetic peer, including automatic return, revocation and preservation of the local session. This does not establish macOS service installation or trust approval. |
| E · Sharing and reviews | The synthetic app, recovery, review and logout checks ran at `ef02b2a3c5b8` before the final jj and discovery changes. The two naming modes, delayed withdrawal, review site and logout recovery passed in offline guests. Live sharing and a real approved private PR remain open. |
| F · Retirement | `scripts/check-native-cutover-vm --browsers` passed 20 checks in an offline guest using the pinned published binary and a separate native core release build. It preserved an unrelated Caddy service. |
| Site | Rails passed 25 tests with 1,589 assertions. All nine worker tests and the browser and SEO checks passed. |

An early disposable jj fixture created two metadata entries under the
tester's normal configuration directory. The matching fixture entries were
identified and removed. Dashboard commands now use an operation-specific
temporary home. The tests reject legacy files before launching jj, check
the temporary directory permissions and confirm cleanup. See the
[worktree checks](native-worktrees.md#verification).

## Browser approval at `731e09f10ebc`

The Linux x86-64 `native-lan,native-tailnet` archive has SHA-256
`0099f2fa292b77b01dea4e409d5fe3ed674f607cd9dc3fc5873837f1ddf3392b`.
Guests built from signed packages use the packaged executable for installation and
upgrades. The [five device modes](native-private-access.md#run-the-disposable-checks)
use their own synthetic SDK and private test issuer.

| Scope | Observed on 20 December 2026 |
| --- | --- |
| Repository | `scripts/check`, `scripts/check-native` and `scripts/check-native --private` passed, including the status schema. The forwarding check ran 100 cycles without reconnects, covered 27 HTTP cases and withdrew active streams. Opt-in Rust cases stay separate. The Linux Python run skipped two zsh cases. All 12 skill installation tests passed on macOS, including those two. |
| Installation | All 46 installation groups passed. The 16 headless checks over four boots used the previously installed Tower executable and this archive. They confirmed recovery, account replacement, old-session refusal and removal. A terminal with all streams attached can request a local link. With no private dashboard, plain SSH returns an error and no ticket. |
| Browser | The [account verifier](native-browser-approval.md) passed 22 Rust and 12 browser checks. Chromium and Brave ran the packaged scripts against the dashboard fixture. Eight simultaneous tabs used one proof. Sign-out waited for a pending preference save, paused automatic opening across tabs and handled quota and read-only storage errors. The client did not resubmit an interrupted write. |
| Installed device | Two accounts on a Linux guest used separate profiles. A first check failed because Brave restored other tabs and the driver watched only the foreground tab. The final check rejected the old cookie before reopening three tabs per profile, counted proofs across the whole profile and required one successful sign-in. It also exercised targeted removal, peer change and certificate expiry. |
| Sharing and reviews | Both Service and wildcard names required independent approval. The app checks covered cookie isolation, SSE, withdrawal, DNS loss and renewal. An interrupted host wrapper was rerun to completion. The five installed modes passed 16 dashboard, 16 app, 14 inbox, 13 logout and 8 recovery groups. This is synthetic transport evidence. |
| Mac client | Apple silicon Clippy and 47 focused tests passed. The opt-in local dashboard fixture ran through the Mac client driver. Headless Brave passed 21 checks over SSH to a networkless guest, including bookmark return after cold boot, revocation and continued access to the separate local dashboard. The five transport driver tests passed. |
| Site | Rails passed 25 tests with 1,583 assertions. All nine worker tests, the production build, browser check, social cards and SEO checks passed. Brave decoded the six architecture diagrams at desktop and phone widths. |

## Linux candidate at `223c49e3892e`

The core archive for Linux x86-64 has SHA-256
`5c79a28e5bb6354b0c21f92e4a569b735900d2a0d500fcdcf4071a482fb74460`.
The installed executable has SHA-256
`7c0ea112d599cb8f8e5154f1e30f98c4838fd564bee4b77eca3b8195eb9c0eaf`.

- The [core](native-core-evidence.md) and [lifecycle](native-lifecycle-evidence.md)
  checks passed 33 groups on disposable Arch machines. The previous
  binary was the exact Tower pilot build at `23be81e91383`. Upgrading
  kept the CA, origin and project data. Interrupted writes, an occupied
  port and retirement all exercised recovery.
- A separate native development build passed 45 installed groups with
  Git and jj. Alice and Bob each started a checkout with their own
  tools. Starting again from the dashboard reused the right directories.
  A changed directory blocked a delayed service. Restoring the directory
  let the owner retry a custom stop.
- On the release archive, Chromium 155 and Brave 156 kept the same edge
  process, two Rails Live streams and their WebSocket and HTTP/2
  connections through 100 starts and stops in 90 seconds. They received
  901 and 898 events. Each applied 12 Vite edits without a page reload.
  Both also completed a Rails form submission with a session cookie.
  The guest recorded all 16 passes and its completion marker before
  powering off. The calling shell exited early, so the browser results
  come from the guest console.
- The installed dashboard kept Rails streaming while a sibling service
  failed and restarted. Separate browser profiles retained distinct
  sessions, origins and site data across account and installation tests.
  The browsers rejected the untrusted certificate before the guest
  installed its test CA.

These runs cover the local Linux build. They leave the macOS, private
network, live review and release requirements in the table above open.

## Tower pilot on 20 December 2026 UTC

### Projects and services

Tower received the verified `b38191ab0262` executable. The documentation
checkout advanced to `085e5bad360f`. The only installation differences in the
preview were the new binary and the restart of the existing boot-enabled
user service. The idle plan matched the preview. Both accounts passed
`parcela doctor`. The root CA, access policy, other HTTPS sites, device
receipt and active browser approval matched the preflight. The second
account stayed idle. Both pilots reported new runs at the previous local
addresses, with no app shares.

Brave on Tower loaded both apps, the architecture diagrams and the local
dashboard at 390 and 1,376 pixels with temporary certificate pins. Both
projects returned live jj inventories and a **New workspace** preview
with a recorded commit and proposed folder. Both reviews were canceled.
No pilot worktree was created or deleted.

The first connection from the Mac timed out. A subsequent HTTPS request
validated the certificate, and two fresh headless Brave sessions reached the
private address over TLS 1.3 and waited for browser approval without
displaying project data. The owner's paired profile was left untouched.
Return after restarting that profile, loss of its peer identity and live
certificate renewal still need direct observation.

### Private dashboard

The update to `731e09f10ebc` replaced the sign-in flow on the existing
installation. No browser was enrolled at upgrade time. Before either pilot stopped,
the new plan identified one restart for the approved user service.
It matched the idle plan after both stops by workspace and run ID. The
installer kept both enrollments, the device receipt, the local root CA,
loopback listeners and existing access policy. A second plan showed no
changes. Both accounts passed `parcela doctor`. Only the selected login
received a private address. Three other services kept their certificates.

On the authorized Mac, `ssh tower parcela ui` returned just the private
bookmark. The terminal menu showed the same address and **Pair a browser**.
Brave verified HTTPS on the live dashboard and displayed **Pair this browser**
with the one-time SSH command. The owner completed the comparison in
their usual Brave profile. The installed service then reported one active
browser approval. The separate [Mac guest check](#browser-approval-at-731e09f10ebc)
covers automatic return and revocation using a synthetic peer.

Wariwari and the docs reopened at their existing local URLs with new run
IDs and no shares. All four services used Ruby 4.0.2. The two private tool
lists had mode `0600` and resolved Node 22.12.0 for Wariwari and 26.8.2
for the docs. Brave on Tower opened both apps, the six architecture diagrams
and the dashboard at widths of 390 and 1,376 pixels. The local checks
used temporary certificate pins. System trust stayed unchanged.

### Earlier private dashboard

This records the earlier `f56594e1fc41` pilot. [Browser profile approval](native-browser-approval.md) subsequently replaced the passkey flow.

The verified Linux `native-lan,native-tailnet` archive at `f56594e1fc41`
passed 46 installation checks. A separate [four-boot upgrade](native-headless-boot.md#reproduce-in-isolation)
used Tower's existing core executable. The [live dashboard check](native-private-access.md#live-dashboard-result)
then passed with the same archive on a disposable installation.

On Tower, the installer first refused to replace the binary while the two
pilot runs were active. The operator stopped each by workspace and run ID.
The plan matched the original preview. Applying it retained both logins,
the CA and both loopback sockets. Only one login starts at boot. A second
plan showed no changes.

The operator checked the new device receipt on the Mac before granting
dashboard access to that login alone. The tailnet permits only the Mac to
reach this device on TCP 443. The other login's local dashboard stayed
available. It received no private URL. Both accounts passed `parcela doctor`.
A repeat policy plan showed no changes. The app, Service and LAN grant lists
were empty.

Brave on the Mac opened the sign-in page with a trusted HTTPS connection.
An SSH terminal from that Mac displayed the same bookmark and the pairing
option. Exiting the menu disclosed no local ticket. The owner retains control
of pairing. No approval or passkey was created on their behalf.

Both local checkouts returned to the same URLs with fresh run IDs and
no shares. Brave on Tower opened Wariwari, the docs, all six architecture
diagrams and the dashboard at 390 and 1,376 pixels without horizontal
overflow. The certificate fingerprints of three unrelated services matched
their pre-upgrade values.

### Earlier loopback installation

The administrator replaced the executable at `23be81e91383` with the
verified `223c49e3892e` core build above. The plan listed no other
changes. Both operator accounts passed `parcela doctor` in fresh
sessions on protocol 10. A repeat plan had no changes. The installation
kept its root CA, and the service listened on `127.0.0.1:1443` and
`[::1]:1443`. The certificate fingerprints of three unrelated HTTPS
services stayed the same.

The operator started two trusted checkouts from their own directories.
Their Rails servers and CSS watchers all ran the operator's existing
Ruby 4.0.2. The saved directories selected Node 22.12.0 for Wariwari
and 26.8.2 for the docs. Both lists had mode `0600`. Neither checkout
needed a private environment file.

A fresh, headless Brave session on Tower started Wariwari again from
the dashboard after a stop by run ID. The two Ruby processes used the
same executable and the app kept its address. The docs kept both
service PIDs. Brave opened both apps, the architecture page and the
dashboard at widths of 390 and 1,376 pixels. All six architecture
diagrams loaded at each width. The test verified local TLS against
the existing CA and used temporary browser certificate pins.

No machine trust, remote access or live review permission changed.
The [worker checks](native-review-control.md) used disposable guests.
A shared emulator alone gives no project permission to run a PR.

## Integrated checks at `161dae782944`

The Linux and Mac runs used the same source. The counts below overlap
between feature sets. Each number is a test count for one suite, never
a count of completed product requirements.

| Check | Result |
| --- | --- |
| Linux x86-64 | `scripts/check` passed, including 470 library tests and 48 Python cases with two skipped. The separate native, private ingress, tailnet plus LAN, private review and VM selections passed 374, 169, 471, 490 and 119 respectively. The status schema, listener namespace, trust and two-browser checks passed. |
| macOS 26.7.3 arm64 | The ordinary run passed 439 library tests. Python ran 48 cases with six skipped. The native selection passed 248 library tests. The listener, read-only trust and three opt-in installer checks passed. |
| Linux release-profile guests | The [archives](native-core-evidence.md#archive-checks-at-161dae782944) passed core installation and upgrade, 42 multi-user installation groups, 100 Git sibling cycles and 20 retirement groups. |
| Documentation site | Rails passed 24 tests with 1,513 assertions. All nine JavaScript tests passed. The production build, social cards and browser test succeeded. |

An earlier `317a3c30` archive returned HTTP 502 once immediately after
resuming a supervisor. The exact upstream error was unavailable. A
regression test separately reproduced a stale agent observation being
reported ready after the supervisor renewed its report on disk. The
new status checks bind both reports to the same process, owner lock,
generation and listener. A fresh wait requires a later heartbeat and
edge acknowledgment. The development build and the combined archive
passed an immediate HTTPS request to the original PID after resuming.
Neither test retries that request.

## A · Linux reference on 19 December 2026

Tower ran Arch Linux x86-64, kernel 7.2.11-arch1-1, AMD Ryzen 7 5800X with 16 logical CPUs and 31 GiB RAM. The test used Rust 1.95.0, Node 26.8.2, Chromium 155.0.8059.84, Caddy 2.11.9 and a checksum-verified published v0.14.0 Linux x86-64 archive. The reference executable is from the release archive. The Rust counts use a debug build of local main at `9d7203aa`.

| Command | Executed and observed |
| --- | --- |
| `scripts/check` | Formatting and Clippy passed. Rust passed 465 tests, with four opt-in GitHub or offline guest tests ignored. Python passed 31 tests, with two zsh examples skipped. |
| `scripts/check-reference PATH_TO_PUBLISHED_PARCELA` | The quiet and status windows kept sending frames. All three preview starts and all three stops closed the primary WebSocket. Each of the eight HTTPS probes returned 200. Both checkouts used real supervisors. |
| `scripts/check-live --no-build --binary ABSOLUTE_PATH_TO_PUBLISHED_PARCELA --jobs 2 core dashboard service-sets ports docs-example recovery` | Core 24 checks, service sets 13, named ports 4, docs example 10, recovery 42. The dashboard passed 12 groups, including a group with 40 Chromium checks. Set `PARCELA_PLAYWRIGHT_MODULE` and `PARCELA_CHROMIUM_EXECUTABLE` for browser coverage. The first dashboard attempt lacked the bundled browser. The rerun used the system Chromium in a disposable profile. |
| `scripts/check-native` | The isolated listener passed 13 Rust tests and 100 route cycles with 302 acknowledged WebSocket pings and SSE events. The original HTTP/2 connection survived withdrawal. Streaming uploads and pending headers returned 503 and released their upstream sockets. |

The live comparison excluded Compose, upgrade downloads and external sharing. The pinned CI job that reproduced the failure on the published archive has since been retired. These commands document that revision. The native job runs without a Caddy dependency. The fixed-name backend fixture measures protocol behavior. It cannot prove machine identity, setup ordering, service recovery, cold boot or physical devices.

## B · Vite hot updates on Linux

Run `npm ci --ignore-scripts` in `tests/fixtures/hmr`. On Linux with NSS certutil and a Playwright Chromium build or `PARCELA_CHROMIUM_EXECUTABLE`, run `node tests/fixtures/hmr/check.mjs target/debug/examples/native-ingress` from the repository root. The fixture imports its temporary CA into an empty browser home. It never changes host trust.

Chromium 155.0.8059.84 and Brave (Chromium 156.0.8078.48) each kept the original document and WebSocket across 100 publications and withdrawals of the second route. Each applied 12 Vite 8.4.4 edits. The first run missed the last of two rapid writes, so the fixture spaces edits by at least 100 ms and counts watcher events when a timeout occurs. This is a real browser and HMR server with fixture publication. It covers part of N2. It does not exercise two supervised checkouts.

## B · HTTP, revocation and quotas on Linux

`scripts/check-native` exercises the debug listener with a Caddy invocation trap. The test passed the 100-cycle check, 27 HTTP cases and targeted browser-grant revocation. It retained the second grant and the original HTTP/2 session while the first lost its WebSocket, stalled HTTP/1.1 download, pending response, zero-window HTTP/2 stream and upload. The test checks cancellation at the backend as well as at the client. HTTP/1.1 grants remain charged until the transport flushes or closes. The h2 driver resets revoked streams even when the peer has stopped reading.

The test covers unchanged HTML, headers and cookies, ambiguous framing, header-only status codes, redirects, unbounded-length request bodies, informational responses, selected trailers and slow uploads. Early Hints forwards bounded Link fields. No HTML injection or application-origin management is enabled. These are partial N2 and N5 results. The backend and grant issuers in this test are fixtures.

Run `PARCELA_TEST_BUDGETS=1 node scripts/check-native.mjs target/debug/examples/native-ingress` for the Linux N6 and N7 probes. The first N6 experiment compared back-to-back control requests with paced traffic during a build. It missed the limit with p99 of 0.80 and 22.28 ms respectively. The corrected test uses 600 requests at 10/s for **both** samples. It holds a stream for B while A holds 32 streams and receives 61 quota denials. This isolates the two proxy accounts. It still needs repetition with actual agents, concurrent publication and slow probes.

On revision `039bd297`, p99 for B was 6.60 ms unloaded and 13.92 ms under load, within the 23.21 ms bound. Neither the stream nor a request failed. Over 1,000 warmed requests the direct and edge p95 were 0.248 ms and 0.683 ms, for an increase of 0.436 ms. Upload and download each transferred 256 MiB. Peak incremental RSS was 580 KiB and the edge held eight file descriptors before and after. This is a debug build on a shared development machine with concurrent compiles. Run the protocol matrix and budgets again on the deployed path before drawing conclusions about its latency.

## C · TLS identity

[Issuer design and reproducible checks](native-ingress-issuer.md) cover offline maintenance, a restricted signing process and leaf keys generated by the edge. After integration with the explicit AWS-LC provider, 15 focused tests, the Linux multi-UID test and the headless Chromium and Brave checks passed. Each browser rejected the untrusted cert, accepted two trusted visits through rotation, rejected unknown and retired names, and preserved an unrelated root through test removal. System trust installation and Mac trust remain separate requirements.

## D · Linux socket ownership

`scripts/check-native-listener` uses an isolated network and PID namespace. Real concurrent UIDs, wildcard rejection, listener replacement and Node cluster handoff passed. The handoff fixture verified 1,000 accepted connections with a p95 of 3,556 µs on this host. The process test runs without lsof or ps. This does not exercise initial provisioning or the installed account agent.

## D · Installed Linux accounts and local management

The [guest and CLI guide](native-installation.md) describes the candidate. On 19 December the offline Arch x86-64 systemd guest passed 23 groups at `82cc1d67` with the real system services, one listener pair on 32443, two active developer UIDs and a third identity for enrollment tests. The guest had no Caddy. An issuer restart, an edge restart and replacement of a lost agent or supervisor kept the appropriate application processes alive. Freezing a supervisor or agent withdrew its routes within six seconds. Running and frozen owners blocked removal, artifact replacement and account disable. A changed artifact retired the earlier agent and session. The fixture also exercised explicit approval, stale run and configuration checks, local stop while offline, incomplete ownership evidence, failed cleanup retry, data retention, certificate replacement and stopped navigation. The artifact change was an executable with an appended test marker. A release-archive upgrade remains a separate check.

The integrated Linux sweep at `114241d7` passed formatting, Clippy, 571 Rust tests and 31 Python tests in `scripts/check` with 15 Rust opt-ins and two Python cases skipped. The native library run passed 316 tests with 11 opt-ins ignored. The Linux listener and supervisor namespace checks passed, as did all three separate machine tests for offline systemd files, kernel socket activation and Arch trust extraction. On macOS arm64 the corresponding repository sweep passed 508 Rust and 28 Python tests, with one Rust and five Python cases skipped. The native library run passed 263 with one opt-in ignored. These counts overlap.

Testing exposed two false assumptions. A fixed test port can be in use by a concurrent suite. The test now reserves a free loopback pair from a bounded range. A concurrent fork can briefly retain a duplicate directory descriptor past the owner's close. Maintenance now explicitly unlocks on release, with a regression test holding a duplicate handle open. Neither macOS service installation nor macOS system trust was exercised by this sweep.


## Installed browser and isolation checks on 19 December 2026

At `67e4d5b1` the [offline browser guest](native-installation.md#reproduce-the-linux-check) passed 12 groups. Chromium 155.0.8059.84 and Brave with Chromium 156.0.8078.48 first rejected the untrusted CA. Both then used isolated NSS profiles with the exported CA. With the systemd edge and two accounts, 100 supervised start/stop cycles took 89.2 seconds. Each browser applied 12 Vite updates. There were zero reloads, WebSocket, SSE or HTTP/2 reconnects or edge restarts. The original SSE source was a fixture. The [installed Rails and Vite test](native-rails-evidence.md) later passed with live Puma streams, real form submissions, redirects and application cookies on both browsers.

The dashboard denied cross-account reads, writes, framing, opener access, stale confirmations and replay. A stopped bookmark kept the navigation target in the app tab. Session loss was scoped to the affected account. A persistent profile retained old browser state through checkout retirement, re-enrollment and reinstall. Fresh origins saw separate cookies, storage, IndexedDB, Cache Storage and service worker state. Retiring a hostname does not erase data already stored by a browser.

At `e4436800` the installed systemd guest passed 28 groups, including a valid stop sent over the old IPC protocol, a one-port race across setup and edge restart, 48 concurrent readiness waits, cleanup of abandoned waits and both loopback addresses on port 443. The old writer was rejected. Only the winning run executed setup. Both platforms passed the wire fixture again, including all 27 HTTP cases.

| Platform | scripts/check Rust passed / ignored | Python passed / skipped | Native library passed / ignored |
| --- | --- | --- | --- |
| Linux x86-64 | 576 / 15 | 31 / 2 | 320 / 11 |
| macOS 26.7.3 arm64 | 551 / 6 | 28 / 5 | 293 / 5 |

These suites overlap. `scripts/check` includes a live Caddy reference test. `scripts/check-native` runs the replacement modules and wire tests under a Caddy invocation trap. For installed N6 and N7 results, including the first latency miss, see [the systemd budget fixture](native-budget-evidence.md). The [socket ownership tests](native-listener-evidence.md) and [trust checks](native-ingress-issuer.md) cover additional opt-ins. Real macOS service installation, two installed Mac logins and system trust remain unverified. That build had no remote dashboard, sharing or VM execution. See the later optional builds below.

## Installation recovery and updates

The installed Linux guest at `a9c79ab5` passed 31 groups. The additional checks cover a still-running login holding a removed enrollment GID, an expired intermediate and interruption before the first policy commit. Only the disposable guest clock advanced. Explicit rotation preserved the root and resumed the interrupted installation.

The [four-boot Linux fixture](native-lifecycle-evidence.md) at `017fa231` passed 22 groups, including resuming interrupted disablement and uninstall, assignment of new runtime identities, persistent directory checks, retained groups and the cold-boot session boundary. The [clean core guest](native-core-evidence.md) tested an actual upgrade from an earlier native build and checked for unsolicited network activity. These measurements use separate fixtures and their counts overlap. No released installation was reset.

With the private input and worktree changes integrated, the [installation guest](native-installation.md) passed 35 groups. Alice and Bob each launched a workspace through an authenticated dashboard request. They used different private values, literal dollar signs, an explicit unset and a checkout-specific executable search path. An invalid mode and changed inputs blocked approval. Moving the checkout and removing the inputs still allowed run-checked stop by ID. A second checkout received no private inputs or inherited shell marker. The same guest verified [plain, Git and jj moves](native-worktrees.md) and tool-free discovery.

## Account health, moves and quota changes

Local main at `75b62f99` passed 38 installed Linux groups. The additional
health checks used an enrolled account before its first login, then an
authenticated dashboard with two runs and a live stream. The cold probe
neither started an agent nor allocated an origin. Lowering limits rejected
new traffic without terminating existing work. A stopped issuer made
readiness fail while cached TLS continued to work. Resuming the issuer
restored readiness without restarting the agent.

The first limit-change run exposed a race between the next owner operation
and the agent's periodic policy refresh. Mutations now read the current
policy before sending. A concurrent change still returns an explicit error.
A separate test pauses the first registration across a policy change.
Protocol 3 uses immutable binding IDs so renewal for 1,024 runs and
2,048 endpoints fits one bounded control frame. An older writer could not
submit a valid-looking stop.

A checkout now keeps its original physical identity through setup, service,
probe and stop commands, data claims, recovery and publication checks.
A missing checkout lost routing before its owner stopped the run by ID.
The [worktree guide](native-worktrees.md) describes verified moves.
The isolated PostgreSQL 18.6 and Docker/Compose retention checks also passed.
No container launch support is implied.

On Linux the release suite reported 350 library tests passed and 11
ignored. The native subset passed 139 with seven ignored. We ran the
separate listener, machine, certificate, Vite and dashboard checks as
well. The unprivileged macOS release, native, listener and trust fixtures
passed. Their temporary keychains and loopback probes do not verify the
system installation, system trust, or concurrent installed logins.

The personal settings fixture brought the installed Linux check to 40 groups. At `b10cdf0e` two concurrent starts competed for a single personal slot below an administrator limit of two. Only one ran. An invalid limit blocked a new start, while the live app kept its original run and HTTPS URL. Changing the storage default preserved the registered data and setup marker on restart. A fresh checkout used the new default. The separate PostgreSQL 18.6 retention check passed.

## E · Private access integration on 19 December 2026

These earlier checks exercise independent parts of the design. At the
revisions in this table, installed access was local only. The next
section records the optional installed builds.

| Check | Result | Boundary |
| --- | --- | --- |
| [N6 and N7](native-budget-evidence.md#integrated-rerun-at-31998a8d) | Passed on the installed Linux guest with two UIDs | Loopback |
| N2 at `a0980215` | 100 installed cycles in 88.9 seconds. Chromium and Brave each received 888 Rails Live events and 12 Vite edits. Neither reloaded or reconnected. | Isolated Linux KVM |
| [Visitor pairing](native-browser-approval.md) | Two profiles in each browser, per-visitor denial, approval, stream revocation and full withdrawal | Synthetic private peer |
| [B9](native-late-evidence.md) at `760ab57d` | Both browsers kept the same verified Rails and Vite processes. An unconfigured Host returned the application's 403. | Synthetic device listener in KVM |
| [Embedded network](embedded-tsnet.md) | Two test nodes, exact private peer and destination, returning peer lost the old grant | Isolated control plane. Real tailnet administration is unverified. |
| [N12 ceremony](native-browser-approval.md) | Both Linux browsers used virtual authenticators and a temporary trust store. | No installed remote account agent. Channel restart, durable commit and disconnect evidence still need independent checks. |
| [B10 and B11](native-review-channel.md) | Both browsers opened the guest at its root. Early Stop, ticket replay denial, sibling traffic, withdrawal and exit passed. | Fixed offline images and synthetic approval. No GitHub or live private device. |

At `f013a8b2`, Linux passed the released and native checks, including 161
native library tests with seven ignored, 27 HTTP cases, the separate
listener and 17 additional machine tests. The integrated macOS checks
passed under an unprivileged account with temporary state. Machine
installation, service management, trust and concurrent logins on macOS
still require a disposable system. No optional capability is released.

At `e8f5afcc` the Linux and unprivileged macOS suites passed again.
The filtered Linux native run executed 170 tests with seven opt-in cases
ignored. [B12](native-review-budget.md#real-guest-cancellation-and-recovery)
now covers controller loss and subsequent admission on the same boot.
Chromium and Brave both rejected the original peer immediately after
disconnect, a new edge using the same peer number, and deletion with a
retired credential digest. These were virtual authenticator checks. At
`afbe18a8` the synthetic network also passed 18 Go race tests, two Rust
adapter tests and three private ingress tests. See the [network proof](embedded-tsnet.md)
for the limits of the identity loss feed.

## Installed Linux private access on 19 December 2026

Use the [disposable check commands](native-private-access.md#run-the-disposable-checks).
The installation, service manager, OS users, process supervision, TLS and
browsers ran in Linux guests. These results do not count as live
tailnet, public issuance or Mac-to-Tower evidence.

| Path | Observed result | Limit |
| --- | --- | --- |
| [N2 and B9](native-late-evidence.md) at `7ecd0456` | 100 cycles in 92.1 seconds, 12 edits in each browser and 921 and 920 SSE events across the two browsers. No reconnect. | Rails and Vite in the local guest. Late sharing used a test peer. |
| [N6 and N7](native-budget-evidence.md) at `8c21cea6` | Three 600-request phases stayed below 15.12 ms at p99. No descriptor growth. Added p95 was 0.737 ms and peak incremental RSS was 1,336 KiB during 256 MiB transfers. | Two real guest accounts on Linux loopback. |
| [N12](native-browser-approval.md) at `89b902a4` | Twelve checks in two boots. Brave and Chromium signed in with separate accounts. Interrupted comparison released the verifier. HTTP and fresh login were denied after removal. CLI suspension survived loss of the edge. Targeted dashboard revocation preserved the other sessions. | Virtual authenticators, guest PTYs, isolated NSS trust and synthetic SDK. |
| [LAN](native-lan.md) at `7621ef18` | Eleven installed checks plus owner and visitor browser runs in Chromium and Brave. A frozen Avahi reset prevented premature reuse. | A guest-only Ethernet pair. A first run ended without a usable traceback. The diagnostic rerun passed. |
| N9 at `ae76ded0` | Thirty-eight Linux installation checks with the actual SDK archive linked. A previous IPC version could not submit a valid stop. A slow stop hook waited for the online edge to release the run. | No enrollment, no network interface outside loopback. |
| N9 at `b9fe156a` | Eleven installed app checks passed. Two Services, authority and destination rejection, separate browser consent, app-only cookie forwarding, SSE withdrawal, wrong and missing wildcard PEMs, operator domains with zero Service listeners and exact retirement guidance for each account. | A separate synthetic build, with operator and Service test PEMs. |
| Withdrawal at `01ea7083` | Eight checks passed. Failure retained the exact name through local restart. A fresh verified device reopen cleared the failed advertisement without restoring a share. The sibling SSE stream, local dashboard and second Service survived a slow withdrawal during HTTP restart. | The guest injected delay and failure in the synthetic adapter. |
| SDK at `da100b8b` | 25 Go tests under the race detector and eight Rust tests passed. The SDK rejected unknown withdrawal results and read back cleared state on reopen. | Isolated SDK instances with a synthetic authority. |

The extended synthetic logout fixture in `d51e8124` passed 15 groups over two boots with a previous guest build from `814ba075`. The staged replacement could not remove the earlier device before upgrade. Interrupting removal at the first durable marker withdrew the private listener. Killing the installer during enrollment or logout terminated the helper and freed the installation lock. A failed logout prevented device restart. A lost reply stayed unconfirmed until the operator explicitly attested to the matching device. A separate real SDK run against the isolated test authority passed 26 Go race tests and eight Rust tests. The SDK removed the saved profile, rejected a retired handle and left another client signed in. This does not establish live control-plane propagation or deletion of an administrative device record.

A missing live approval or denied origin must keep the local service
running. Only one external audience can hold the endpoint, including
during verification and withdrawal. IPC version 5 reports pending stream
drains per run. The SDK owns each registration through confirmation, even
when an agent disconnects. `parcela doctor` reports unconfirmed private
withdrawals to the affected owner.

The [headless boot proof](native-headless-boot.md) and [guest review
tests](native-review-channel.md) cover distinct components. There is no
production PR launcher. Keep the replacement closed until mandatory local
and installation checks pass. Gate optional features separately. The
released executable still uses Caddy.

## Installation and review integration on 19 December 2026 UTC

- The [local archives](native-core-evidence.md#archive-checks-at-44688a595079) at `44688a595079` passed verification on Linux x86-64 and macOS arm64. The Linux core archive passed seven guest groups. The Linux SDK build passed 38 installed groups and the separate [lifecycle](native-lifecycle-evidence.md) and [headless](native-headless-boot.md) runs passed 22 and 15 groups across eight boots. An isolated PostgreSQL 18.6 server verified the retained-data check. No live device was created.
- The [GitHub installation check](native-review-github.md#private-repository-check) at `49c3033e` used an actual private synthetic repository and read-only App. It denied the unapproved PR and verified five inert Git objects. The 56 separate authorization, installation and source tests included a hold before review delivery, cancellation during token issuance, Stop and logout during an unfinished download, visibility change between blobs and refusal to reuse a failed decision. The live check was excluded from that offline count and run explicitly.
- The site passed 24 Rails tests with 1,513 assertions, nine JavaScript tests, production export, card generation and the static site browser check. The [browser and KVM proofs](native-review-channel.md) still use synthetic identities. Gate E requires an independently approved private launch and separate network evidence. No release or live cutover occurred.

## Private review controller on 19 December 2026 UTC

The [control and role checks](native-review-control.md#reproduce) at `8928281c` passed 17 cases in Chromium and the same 17 in Brave. In an offline Linux VM, three separate accounts ran the private edge, the review service and the sandboxed browsers. The browser account could access neither the review socket nor the private service directory. Only the review service had KVM access. A nested VM ran the application.

The cases covered a listing without execution, an approved source download, fresh root-path handoff, POST, reload, cookies, WebSockets and SSE. A second review tab could not replace a running preview. Stop interrupted the GitHub check before boot. Losing approval between boot and publication prevented delivery. Loss of a peer, login, head, permission, positive renewal or approval closed the grant. Unconfirmed token revocation discarded both inbox and source results. Authentication, provider responses, DNS, certificates and peer metadata were fixtures.

The independent [read-only private PR check](native-review-github.md#private-repository-check) at `29b1e77f` verified the exact revisions again, rejected the unapproved author and revoked the inbox, metadata and source tokens. The [Mac client preflight](native-private-access.md#optional-mac-client-and-disposable-device) used headless Brave and a test adapter without a live enrollment key. These checks establish neither an independently approved private launch nor live Mac-to-Tower connectivity. Gate E stays closed.

## Installed inbox and two dashboard sessions on 19 December 2026 UTC

- At `5bc85426` the Linux and macOS arm64 source snapshots matched.
  Both passed `scripts/check` and `scripts/check-native`. Linux separately
  passed the listener, isolated trust, issuer, dashboard and HMR tests.
  The combined Linux network and review run passed 391 tests and left 13
  opt-in tests ignored. The nested [three-user review check](native-review-control.md#reproduce)
  passed 17 cases per browser. These suites overlap.
- In the signed Linux VM `scripts/check-native-device-vm --reviews` passed
  14 groups. The review account had no KVM device. Only the edge could
  reach its control socket. An assigned peer initiated the pinned login
  redirect. The test stopped before GitHub sign-in. Two boots tested
  interrupted installation, restored policy, restart and withdrawal.
- The Mac proof kept one local native session alive beside a remote session
  through Start, Stop, reboot without a desktop login, a new sign-in and
  targeted revocation. Opening the local page last left WebAuthn without
  an active remote document. Opening the remote page last fixed the test.
  The local process used an empty account and temporary loopback listeners.
  The Linux VM had no network adapter. Its synthetic TLS stream travelled
  over SSH. No machine trust, device registration or real passkey changed.
- The installed Linux checks at `03687a17` passed all 38 groups including
  status actions from a sibling Git or jj checkout and rejection of a stale
  stop command. The [installed retention decisions](native-cutover.md)
  passed in Chromium and Brave. The site passed 24 Rails tests with 1,513
  assertions, nine JavaScript tests, export, cards and the Chromium check.

## Installed previews and recovery on 19 December 2026 UTC

- At `e319ff2e` the Linux and Apple arm64 trees matched all 861 files.
  Both passed `scripts/check` and `scripts/check-native`. The Linux
  tailnet, inbox and staged VM selections passed 402, 413 and 111 tests
  respectively. These counts overlap. On macOS the listener suite, three
  opt-in machine tests and the read-only trust check also passed.
- A paired dashboard in headless Brave on that Mac marked Linux loopback
  endpoints as host-only. The Mac's local session survived Start, Stop,
  the Linux guest reboot and remote revocation. The synthetic connection
  still ran over SSH. The separate installed `--apps` check exercised both
  domain policies and the independent app approval after opening a link.
- The [sleep checks](native-lifecycle-evidence.md) verified expiry on wake
  before a buffered HTTP request could reach the backend. A write guard
  cannot recall bytes already handed to the transport.
- The `--reviews` check at `5f014885` passed 14 groups in a signed Arch
  guest. Even the additional VM feature could not activate execution
  without the isolated build step. The site passed 24 Rails tests with
  1,513 assertions, nine JavaScript tests, export, cards and the browser test.
- The [installed VM check](native-review-control.md#installed-vm-check)
  passed two boots at `cacea57b`. Chromium and Brave exercised a real
  nested KVM guest. The synthetic provider and network ran inside the
  outer guest. A second profile found the slot busy. Dismissal, peer loss,
  Stop and policy removal ended live streams. On policy removal the audit
  recorded a normal stop, and pidfds confirmed both child processes exited.
  End-to-end provisioning time includes the full administrative operation.
  This check does not establish a two-second revocation bound.
- A killed controller kept its reservation through a no-login guest reboot.
  The test rebuilt the runtime and restarted the service. It rejected a
  wrong acknowledgment and reconciled only the prior run. The inbox kept
  working with an inaccessible emulator and separately with a hidden CPU
  ceiling. Withdrawing policy during a held source read cancelled the run
  before boot. Uninstall retained the credentials and audit. Peak cgroup
  readings were for the small fixture only. Production capacity, private
  GitHub consent and physical power tests remain open.

## Concurrency, interruptions and private routing at d1ca4eb8

- The Linux installation passed 38 groups with Git and jj. The account
  agent checks the saved launch against a catalog digest before it can
  authorize work. The [load checks](native-budget-evidence.md) included
  a changed binding alongside a healthy sibling. The [S3 rerun](native-lifecycle-evidence.md)
  records a previous broken pipe and 48 subsequent passing cycles.
- Two different Linux users in Chromium and Brave raced to open the
  same PR. The installed review service took one reservation, read
  source once and launched one guest. The other reviewer saw a busy
  slot. Opening it after teardown required a fresh confirmation.
- In a separate installed run, virtual S3 lasted 23.547 seconds with the
  controller running and 78.026 seconds with it paused. WSS and SSE
  closed within 12 ms of resume. Both stale fetches failed. The watchdog
  stopped the launcher and emulator while the controller was paused and
  the reservation remained held. The controller verified teardown
  before it released the slot.
- These tests used a synthetic GitHub service, fixture peers and
  networkless Linux VMs. The installed preview feature remains confined
  to tests. The [transport build](embedded-tsnet.md) passed offline
  linkage on Apple arm64 and Linux x86-64. Neither a real device nor an
  independently approved private PR was exercised by these checks.
