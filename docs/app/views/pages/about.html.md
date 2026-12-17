# About Parcela

LOST COORDS builds Parcela for developers who run more than one copy of an app on the same computer. A second checkout often tries to use the first one's port or database. Parcela gives each checkout its own processes, ports and HTTPS addresses. You choose how to separate your app's data.

## What runs on your machine

The Rust CLI starts a supervisor for each environment. Caddy routes requests to the right service. You can work on macOS or Linux with Git worktrees, jj workspaces or an ordinary checkout. You don't need a Parcela account.

Follow the [example app](/docs/tutorial) to see two checkouts use different SQLite files. The [architecture diagrams](/docs/architecture) show how a request reaches each process.

## Source and license

The [source code](https://github.com/lostcoords/parcela) is available under the GNU Affero General Public License, version 3 only. You can [contribute a change](/docs/contributing) or [contact the maintainers](/contact).
