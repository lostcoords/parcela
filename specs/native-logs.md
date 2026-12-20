# Service logs in the dashboard

When a service fails, choose **Logs** beside its name. The checkout's **Logs** button also has a service picker.
Use **Older** to find what happened before the error. **Newer** takes you
forward through the same output. **Filter this page** matches the text on
screen, ignoring case and color codes. A long line can span two pages.

**Refresh logs** jumps to the latest output. **Follow** checks for updates
every two seconds while the tab is visible. Scroll up or choose **Older**
to pause. If a burst fills several pages between checks, use **Older** to
read what you missed. The viewer can read the file the supervisor still
holds for that service. Starting a new run clears earlier logs.

## Owner access

The local and paired dashboards use the same read operation. The user
service checks the registration for each request. It opens a private,
single-link file in that workspace's process log directory. The browser
supplies a service name. A final teardown writes to `hooks_teardown`, so a
service named `teardown` keeps its own output.

The picker lists up to 512 names. A request for a specific service can
still read its log when that name falls outside the list. The viewer
keeps the requested service selected if its log hasn't appeared yet.

## Paging

`GET /api/workspaces/ID/logs/SERVICE` returns the latest page. Append the
returned `older` or `newer` cursor as a path segment to move one page.
Pages start at 1 for the oldest output. Each request reads a 32 KiB
window with up to 4 KiB of extra output to find a newline. Two adjacent
pages use the same boundary. For long lines the reader splits between
UTF-8 characters and marks the continuation. This bounds the response
even after JSON escaping and keeps it within the 256 KiB control frame.

The cursor records the original length so appends leave the page
boundaries in place. A digest ties it to the workspace revision, service
and file identity. It includes up to 256 bytes from the end of the
original output to detect truncation followed by a refill. Replaced files
and stale cursors require a refresh. Changes elsewhere inside a file can
go undetected. Parcela keeps no snapshot of the log.

The user service strips terminal controls except numeric SGR codes. The
browser renders text nodes with a fixed palette for foreground colors and
bold text. It highlights common log levels in plain output. Commands and
services can print secrets, so review log text before sharing it.

## Regression checks

The Rust tests in [dashboard actions](../src/machine/account/dashboard/actions/tests.rs)
cover file permissions, pagination across appends and replacement, UTF-8
and the response size. The [browser fixture](../tests/fixtures/hmr/check-dashboard.mjs)
checks color, filtering, delayed responses and service selection against
a scripted account API.
