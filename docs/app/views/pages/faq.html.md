# FAQ

## Which instructions should I follow?

Run `parcela --version`. A version containing `-native` uses the [machine installation](/docs/installation). Homebrew and the public download script install the [published CLI](/docs/released), which uses Caddy.

## Do I need a server for a laptop?

No. You can install the native build on a single Linux computer. The administrator enrolls your existing login. From then on, you start projects as yourself. The full native macOS installation is still under test.

## Will it find the Ruby I use in my terminal?

Start with `parcela up` in the checkout where Ruby works. A new run saves the [tool directories](/docs/configuration#how-parcela-finds-tools) from your terminal for future dashboard starts. If your version manager needs your shell profile, [check the path to the actual executable](/docs/troubleshooting#my-terminal-finds-a-different-tool).

## Why do my addresses have a suffix?

Two checkouts can have the same name. The suffix gives each HTTP service its own reservation. Keep the address printed by `parcela status`. You can bookmark it and use it again after a stop.

## Can the second copy use my first database?

Yes. Two processes that read the same connection string can write to the same database. Check the destination before running setup or starting a worker. [Separate your data](/docs/frameworks#separate-data) if you want independent copies.

## Can another person on this machine open my app?

Yes. Other logins can reach loopback. Your dashboard requires a separate sign-in, and each account manages its own checkouts. Put access checks in the app before you load sensitive data.

## Can I open the app on my phone?

A `.localhost` link on the phone points back to the phone. On an installation that supports [private sharing](/docs/sharing), choose a network and one service. Give the visitor the shared URL and check the approval code together.

## Do I need another Brave profile?

Use your usual one. [Pair it once over SSH](/docs/shared-machines#pair-a-browser-over-ssh) and bookmark the address. The approval covers that profile on that Mac. A private window or another user on the Mac won’t inherit it. Anyone using your unlocked profile can manage your projects.

## Can one CLI manage several machines?

The CLI controls the machine where it runs. Use SSH to run `parcela` on another host. A [paired browser](/docs/shared-machines#pair-a-browser-over-ssh) on an eligible installation can control the account that approved it.

## Can I try a pull request from a stranger?

Avoid running it under your login. A pull request can change setup scripts and commands. [Disposable VM previews](/docs/reviews) are still under test and disabled in the native pilot.

## Upgrade Parcela

For the native build, ask the administrator to [preview the upgrade](/docs/installation#upgrade-or-remove-parcela). For the published CLI, follow [the instructions for your installation method](/docs/released#upgrade-parcela).

## Remove Parcela

`parcela down` stops the app and preserves its data. To release the name of a checkout you no longer use, [retire it in the dashboard](/docs/worktrees#retire-a-checkout). Only an administrator can [remove the native installation](/docs/installation#upgrade-or-remove-parcela). For the published CLI, use [the 0.14 removal steps](/docs/released#remove-parcela).
