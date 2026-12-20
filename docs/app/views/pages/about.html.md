# About Parcela

If your app already uses port 3000, a second checkout needs a different port. Parcela picks one for each copy. You can leave the original running while you try a change at a separate HTTPS address.

LOST COORDS builds Parcela for local development. You can use an ordinary checkout, a Git worktree or a jj workspace. You choose where each copy stores its data. You don't need a Parcela account.

## Which build do I have?

Run `parcela --version`.

- The [published CLI](/docs/released) uses Caddy on macOS and Linux. Each user runs a separate HTTPS server.
- A version containing `-native` identifies the [native build](/docs), available for testing on Linux. One administrator installs the HTTPS server for the machine. Your project commands still run as you.

## Source and license

Parcela's [source code](https://github.com/lostcoords/parcela) is available under the [GNU Affero General Public License, version 3 only](https://github.com/lostcoords/parcela/blob/main/LICENSE). See the [project and third-party notices](https://github.com/lostcoords/parcela/blob/main/COPYRIGHT) or the [contribution guide](https://github.com/lostcoords/parcela/blob/main/CONTRIBUTING.md).
