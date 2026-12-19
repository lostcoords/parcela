# Native configuration and status

Use these files from a candidate checkout for local editor validation. The [published v1 project schema](../../docs/schema/v1.json) still describes the released CLI. Both read a version 1 project, with different supported features. Check `parcela --version` before choosing a schema.

| Author | File or command | Local schema | Example and full validation |
| --- | --- | --- | --- |
| Administrator | YAML supplied to `install --policy` | [policy-v1.json](policy-v1.json) | [Installation](../native-installation.md#inside-a-clean-systemd-guest) and [optional networking](../native-installation.md#optional-headless-and-private-access). Run `install --plan` with the proposed policy. |
| Enrolled developer | Optional `~/.config/parcela/config.yaml` | [account-v1.json](account-v1.json) | [Personal limits and data location](../native-installation.md#set-personal-limits-and-storage). Check `parcela --json doctor`. |
| Project | `parcela.yaml` | [project-v1.json](project-v1.json) | [Small web server](../../examples/native/parcela.yaml). Run `parcela init` in the checkout for the offline plan. |
| Workspace owner | Optional private `environment.json` | [inputs-v1.json](inputs-v1.json) | [Private inputs](../native-installation.md#optional-private-inputs). `parcela init --inputs` prints the location after registration. Keep the file out of the project. |
| Automation | `parcela --json status` | [status-v1.json](status-v1.json) | [Working with a checkout](../native-worktrees.md). The separate `--worktrees` discovery response has a different shape. |

The installer creates its internal machine file. Supply administrator policy only when needed. The policy schema covers Linux x86-64 with LAN, an embedded device, headless accounts and the read-only review inbox. Each optional feature requires its own build and explicit permission. The test-only VM execution policy is excluded. A successful plan never proves live connectivity.

The four input schemas use JSON Schema 2020-12. They describe structure and common constraints. The parser checks additional rules such as duplicate keys, byte limits, dependency cycles, conflicting names, file ownership, available features and existing enrollments. Validate private files locally. Never send a real input file to an online validator or commit it to a fixture.

## Reading status

A selected checkout returns one object. Outside a project, status lists the current account’s workspaces. Check `schema`, `account` and `workspace` before using the result. An inactive row can keep the ID of its previous run. Compare the run and generation on each share before using it. Use `--if-run` on stop and withdrawal to protect a replacement run.

The first HTTP endpoint owns the environment URL chosen at launch. Select individual services by `service`. When an administrator changes the HTTPS port, each stopped endpoint lists its reserved name on the new port. Check `route` for publication before opening a link.

Use `ready` to check the app and all of its local routes. A service can pass its health check before a route is published. If the agent needs to confirm a listener again, `application_ready` can be true while `ready` is false and the endpoint reports `verifying`. For one active checkout, `status --wait` waits for a new supervisor heartbeat and an edge acknowledgment for every HTTP endpoint. It fails if another run takes over. An unavailable workspace can still have running siblings. Inspect `reason`, `waiting` and `services`. A clean one-shot worker can complete successfully. An HTTP service that exits with code 0 still loses its listener. `exit_issue` distinguishes this case from an incomplete readiness check or a missing exit status.

`observed_ms` is a monotonic host reading that only compares within the same boot. `expires_at` uses Unix seconds. Status may add diagnostics. Keep service logs, browser grants, credentials and command inputs out of it.

## Keeping the schemas current

On Linux x86-64 with the SDK build tools, regenerate the typed inputs and run the combined checks from the repository root.

```sh
PARCELA_UPDATE_SCHEMA=1 cargo test --locked --lib --features native-review,native-lan native_schema
scripts/check-native --private
```

The updater writes only the candidate input schemas for the enabled build. The ordinary native tests compare the project, account and private inputs with their Rust definitions. The combined tests also check the operator schema, plan the guide examples offline and validate the manually maintained Draft 7 status contract against account-agent responses using Python `fastjsonschema`. These checks use synthetic records. Installed guests and browser tests cover actual launches and sharing separately.
