# Privacy

## Your checkouts

Parcela keeps its registry, logs, certificates and runtime data on the machine where you run it. Services run as your operating system user. Other local users may be able to reach an app's listening port. Review [shared machines](/docs/shared-machines) before using a shared computer.

Run `parcela sharing` to check your defaults. Start with `parcela up --no-share` to keep a new run local. For a running environment, use `parcela restart --no-share`.

## CLI telemetry

After the first run, the CLI can send a command event to parcela.run. The site checks the fields and forwards valid events to PostHog in the US. A random install ID groups events from one installation. Events include the command name, flag names, duration range and exit code. They exclude paths, flag values and logs.

Use `parcela telemetry disable` to save your preference or set `DO_NOT_TRACK=1` for a command. The [telemetry reference](/docs/telemetry) lists the fields and explains how to inspect an event.

## This website

We use Umami to measure page views, performance and actions such as opening GitHub or copying code. The code copy event includes the page path and block ID. The docs search runs in your browser. The CLI telemetry setting applies only to the CLI.

[Contact the maintainers](/contact) with questions about these practices.
