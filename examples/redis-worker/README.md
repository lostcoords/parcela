# Run two workers against isolated Redis queues

Run this from the Parcela repository root with Git, Python 3.10+ and Redis 7 (`redis-server` and `redis-cli`) on your path. The example also ran with Valkey 9.1.2 using its Redis command aliases.

```sh
cargo build --locked --release
PATH="$PWD/target/release:$PATH" python3 examples/redis-worker/verify.py
```

The script creates a disposable Git repository, a preview worktree, a private state directory and an empty asset cache under a short temporary path. Each Redis process listens only on its own Unix socket. There are no HTTP services, TCP listeners, credentials or existing Redis databases involved. The script stops both environments and removes the temporary directory on success. On failure it prints the directory to inspect.

## What the test proves

1. A worker consumes a job from the `prints` queue, writes a synthetic 1 MiB image under `PARCELA_DATA_DIR/uploads` and records the job in SQLite. After stopping the environment, `parcela snapshot starter` saves both.
2. The script restarts the original checkout and creates a Git worktree with `--from starter --up --no-share`. Both workers use the same queue name and write to the same relative filename. The test checks distinct sockets, different SQLite rows and the exact expected bytes in each environment.
3. The preview reuses a rendered asset from the original worker. Only reproducible demo assets go in the shared cache. A versioned digest identifies each design, a rename publishes the complete asset and the worker copies the bytes into its own upload directory. Keep private uploads and mutable build state out of shared caches.
4. To reset the preview, the script stops it, forgets its registration with `rm`, registers the checkout again, restores `starter` and starts it. It verifies the old preview's data is still on disk and the primary is unchanged. After stopping the primary, the new worker processes another job using the existing cache.

This reset is specific to the demo. It has no teardown hooks or external resources. In a real project, review `rm --dry-run` and record the old environment ID and data paths first. A fresh registration gets a new ID. Restore refuses to overwrite an existing data directory.

Redis persistence is disabled here. Stop only after the jobs finish. The example uses a simple blocking pop without retries or delivery guarantees. Snapshotting includes only the paths in [parcela.yaml](parcela.yaml). Use the application's queue library and durability policy for real jobs.

## Provisioning measurements

Five consecutive runs on Linux x86-64 with Parcela release build `174bceb`, Python 3.14.8 and Redis 7.2.17 gave the following elapsed times. Each run started with fresh demo state. Timings cover individual CLI commands, including readiness for commands that start processes.

| Command | Median | Range |
| --- | ---: | ---: |
| First start | 1.131 s | 1.130–1.133 s |
| Save SQLite and one upload | 0.005 s | 0.005–0.009 s |
| Start again, setup already complete | 0.817 s | 0.816–0.932 s |
| Create Git worktree, restore and start | 1.174 s | 1.172–1.328 s |
| Restore into a fresh registration | 0.004 s | 0.004–0.006 s |
| Start restored preview | 1.120 s | 1.120–1.121 s |

Each run verifies two cache hits from the worker records. Asset rendering and job processing happen outside these timings. Measure your own dependency installation, migrations and readiness probes separately before estimating startup time for a larger app.
