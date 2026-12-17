# Two Git worktrees on one PostgreSQL server

Each checkout gets one database and one login. The application and its tasks use the same login within that checkout. Restarting either app keeps its data and leaves the other checkout running.

## Run the example

From the Parcela repository root, use an ordinary account with Caddy, Git, curl, Python 3.10+ and PostgreSQL 15+ tools (`initdb`, `pg_ctl`, `postgres`, `psql`) on your PATH.

```sh
cargo build --locked
PATH="$PWD/target/debug:$PATH" python3 examples/shared-postgres/verify.py
```

[The verifier](verify.py) makes a temporary Git repository and a private PostgreSQL cluster. The server listens only on a Unix socket. The verifier registers the main checkout and creates a stopped review worktree. It provisions both databases before starting either application with `--no-share`. No credentials come from your existing PostgreSQL setup. The temporary proxy’s CA is used only by curl.

The run checks that each login can read and write its own database, cannot connect to the other database with its own valid password and cannot create more databases. It also tests using one login’s password with the other login. The HTTPS response and `parcela task show` must agree on the database, login and ordered messages.

An explicit `parcela task seed` adds a reproducible sample order to an empty table. Repeating it after a write preserves existing rows. The verifier restarts the main checkout, checks both datasets again and stops the main checkout before writing another order through the review checkout.

The script stops the processes and removes the disposable cluster and worktrees on success. A failure leaves the private test directory for diagnosis. It contains generated credentials. Do not share it.

## Adapt the pattern

1. Use `parcela register` for an existing checkout or `parcela create review` for a new one. Keep the registration ID. It stays stable across branch changes and restarts.
2. Provision the database outside the checkout using a trusted service or administrator. Start it closed, revoke PostgreSQL’s [default database privileges](https://www.postgresql.org/docs/current/ddl-priv.html) from `PUBLIC`, then grant the application login access only to its own database. Audit other databases on a shared server too. The verifier changes grants on its own disposable cluster only.
3. Bind `PGDATABASE` and `PGUSER` to the ID as in [parcela.yaml](parcela.yaml). Use [SCRAM authentication](https://www.postgresql.org/docs/current/auth-password.html) and a [private password file](https://www.postgresql.org/docs/current/libpq-pgpass.html) outside source control. Budget connections across all web, job and test workers. The example caps each login at five connections.
4. Run migrations and explicit seed tasks with scoped credentials. [app.py](app.py) creates its table in prestart. Real projects may use a separate migration role.
5. Record the database name before removing a registration. `down` leaves external databases intact. A new registration gets a new ID. Plan backups and cleanup separately.

This protects against a misdirected database connection. Processes running under the same operating system account can read each other’s password files. Use an isolated guest for untrusted code.
