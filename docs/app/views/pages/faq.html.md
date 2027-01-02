# FAQ

## Which instructions should I follow?

These instructions cover the [machine installation](/docs/installation). Check `parcela --version` before making changes to a machine with an older release.

## Can I use it on a laptop?

Yes. You can install the native build on a single Linux computer. The administrator enrolls your existing login. From then on, you start projects as yourself. The full native macOS installation is still under test.

## Will it find the Ruby I use in my terminal?

Start with `parcela up` in the checkout where Ruby works. A new run saves the [tool directories](/docs/configuration#how-parcela-finds-tools) from your terminal for future dashboard starts. If your version manager needs your shell profile, [check the path to the actual executable](/docs/troubleshooting#my-terminal-finds-a-different-tool).

## Do I need Docker?

No. Parcela runs the development commands you already use, directly on your machine. If your app depends on a container, a service can [start it with Compose](/docs/configuration#compose) on Linux.

## Does Parcela send usage data?

The CLI doesn't send telemetry about your commands. The [privacy page](/privacy) covers this website.

## Why do my addresses have a suffix?

Two checkouts can have the same name. The suffix gives each HTTP service its own reservation. Keep the address printed by `parcela status`. You can bookmark it and use it again after a stop.

## Can the second copy use my first database?

Yes. Two processes that read the same connection string can write to the same database. Check the destination before running setup or starting a worker. [Separate your data](/docs/frameworks#separate-data) if you want independent copies.

## Can another person on this machine open my app?

Yes. Other logins can reach loopback. Your dashboard requires a separate sign-in, and each account manages its own checkouts. Put access checks in the app before you load sensitive data.

## Can I open the app on my phone?

A `.localhost` link on the phone points back to the phone. On an installation that supports [private sharing](/docs/sharing), choose a network and one service. Give the visitor the shared URL and check the approval code together.

## Do I need a separate browser profile for the dashboard?

No. To reach a remote machine, [pair your usual profile once over SSH](/docs/shared-machines#pair-a-browser-over-ssh) and bookmark the address. The approval covers that profile on that computer. A private window or another user on the computer won't inherit it. Anyone using your unlocked profile can manage your projects.

## Can one CLI manage several machines?

The CLI controls the machine where it runs. Use SSH to run `parcela` on another host. A [paired browser](/docs/shared-machines#pair-a-browser-over-ssh) on an eligible installation can control the account that approved it.

## Can I try a pull request from a stranger?

Avoid running it under your login. A pull request can change setup scripts and commands. [Disposable VM previews](/docs/reviews) are still under test and disabled in the native pilot.

## How do I upgrade Parcela?

Ask the administrator to [preview the upgrade](/docs/installation#upgrade-or-remove-parcela).

## How do I remove Parcela?

`parcela down` stops the app and preserves its data. To release a name, [retire the checkout in the dashboard](/docs/worktrees#retire-a-checkout). Only an administrator can [remove Parcela](/docs/installation#upgrade-or-remove-parcela).
