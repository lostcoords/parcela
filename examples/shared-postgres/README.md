# Two Git worktrees on one PostgreSQL server

Run this from the Parcela repository root as an ordinary user. Put the current Parcela build, Caddy, Git, curl, Python 3.10+ and the PostgreSQL tools (`initdb`, `pg_ctl`, `postgres`, `psql`) on your PATH.

```sh
cargo build --locked
PATH="$PWD/target/debug:$PATH" python3 examples/shared-postgres/verify.py
```

The script creates a temporary Git repository and a private PostgreSQL cluster. PostgreSQL listens only on a Unix socket in the temporary directory. The script starts the primary checkout, then runs `parcela create review --new-branch feature/review --up --no-share` with an explicit destination. It writes a different message through `parcela task add` in each checkout and restarts the primary app. Both HTTPS responses must agree with `parcela task show` and contain only that checkout's message.

The script then stops the primary checkout and verifies another write and HTTPS read in the review checkout. You'll see two local URLs, database names and messages. The script checks TLS with the temporary proxy's CA, stops the services and removes its temporary files on success. It prints the temporary directory on failure. It does not install certificates or use your existing PostgreSQL credentials.

## Use the pattern in your project

- In [parcela.yaml](parcela.yaml), `PGDATABASE` uses the stable environment ID. Changing branches or restarting keeps the same database. Removing a registration and registering again gives the checkout a new ID.
- In [app.py](app.py), the prestart hook creates a missing database and table. The provisioner can create databases. The application role has neither superuser nor database creation privileges. A real project can use its own provisioning and migration commands.
- Keep the server outside the worktrees' service graphs. Stopping one checkout leaves the server available to the others. There is no teardown hook or automatic database drop. Before removing a registration, record the database name if you need its data later.

The demo uses socket trust in a private directory and the same app role for both databases. This keeps ordinary writes separate. Code running as your operating system user can still connect to either database. Use separate credentials and PostgreSQL access controls for untrusted workloads.
