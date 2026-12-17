# Rails with a private PostgreSQL server per worktree

Use this pattern when each checkout needs its own PostgreSQL version, extensions or settings. For a lighter setup, see [one server with separate databases](../shared-postgres).

Adapt [parcela.yaml](parcela.yaml) for a trusted Rails application with the `pg` adapter. Check the application’s `config/database.yml`, credentials, environment overrides, jobs command and readiness endpoint before starting. Supply development secrets separately. The setup hook installs gems and prepares the development database. Each start applies migrations.

The database service initializes a fresh cluster under `PARCELA_DATA_DIR/postgres`. It disables TCP and uses a Unix socket in the private `PARCELA_RUNTIME_DIR`. The named port identifies the socket. Keep that directory short and URL-safe because the database URL includes it. For paths with reserved characters, encode the socket path in your application’s database configuration.

A fresh cluster uses PostgreSQL peer authentication. Run as an ordinary OS user with no inherited PostgreSQL overrides. That account owns the cluster and has database administrator privileges. Other apps under the same account share that trust. An old cluster retains its existing roles and authentication rules. Review it separately before reuse.

While the environment is running, `parcela task test` prepares and uses `shop_test` separately from `shop_development`. Pass a test path with `parcela task test -- test/models/order_test.rb`. Check any additional Rails databases, including queue and cache connections, have their own environment-specific bindings.

`parcela down` stops the server and keeps its data. Use PostgreSQL tools for backups.
