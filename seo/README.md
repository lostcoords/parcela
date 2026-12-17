# Parcela search and discovery

Start with developers running two branches on one Mac or Linux machine. The first English-language experiment is to show two checkouts serving different HTTPS URLs and writing to separate SQLite files. The [example app](../examples/docs-demo) makes both claims testable. A URL alone does not separate data, credentials or users.

## What to test

The [inventory](search/pages.csv) lists the English HTML pages this revision should publish. The [keyword map](search/keywords.csv) protects wording in the generated HTML. Its phrases are hypotheses, with no search-volume estimates. Keep the same route when a page already answers the question.

| Reader's task | Destination | What to demonstrate |
| --- | --- | --- |
| Run two branches without port conflicts | [Home](https://parcela.run/) → [worktrees](https://parcela.run/docs/worktrees) | Start both checkouts, stop one, reload the other. |
| Install Parcela and serve a project | [Get started](https://parcela.run/docs/getting-started) | Check Caddy, run the app, open the URL returned by Parcela. |
| Avoid sharing a database | [Tutorial](https://parcela.run/docs/tutorial) → [frameworks](https://parcela.run/docs/frameworks) | Read different rows in each checkout. Show what changes for PostgreSQL and Redis. |
| Diagnose a busy proxy port | [Troubleshooting](https://parcela.run/docs/troubleshooting) | Identify the listener first. Explain which resources local accounts share. |

[DATS documents its own worktree ports and databases](https://dats.science/development/worktrees/). That is one concrete example of the problem. We still need to learn how often developers search for a solution.

## Production baseline on 2026-12-17

The [live sitemap](https://parcela.run/sitemap.xml) listed 16 pages before this revision. A workshop 0.9.0 capture of those pages passed the site check. Requests with `Accept: text/markdown` received HTML on all 16, an advisory for agent clients. The homepage H1 missed the proposed local HTTPS and worktree wording. The worktrees guide missed the secondary phrase about parallel coding agents.

The six entry pages in [sources.json](sources.json) rendered the expected Umami performance tag. No field or search data was available for this review. Run the authenticated reports below before drawing conclusions about acquisition or speed.

## Run the checks

Use the [site build instructions](../docs/README.md) and the lostcoords-seo checkout alongside Parcela. From the Parcela root, run these commands with Ruby 4 and Python 3. Set `LOSTCOORDS_SEO` for a different workshop path.

```sh
workshop=${LOSTCOORDS_SEO:-../lostcoords-seo}
(cd "$workshop" && bundle install)
(cd docs && RAILS_ENV=production bin/rails kiln:build)
seo/check
```

The offline check lints the records, compares the full generated sitemap to the independent inventory, and checks each required phrase. Primary misses fail. Read secondary warnings before accepting edits. Change the inventory when a public route changes. A draft page should wait until the build includes it.

After release, check HTTP behavior separately. Keep raw captures and account reports outside this public repository.

```sh
seo="$workshop/bin/seo"
reports=$(mktemp -d)
"$seo" capture https://parcela.run --pages seo/search/pages.csv > "$reports/site.json"
"$seo" audit . --site "$reports/site.json"
"$seo" keywords "$reports/site.json" --csv seo/search/keywords.csv
"$seo" search . --days 28 > "$reports/search.json"
(cd "$workshop" && npm ci && npx playwright install chromium)
"$seo" perf . --no-save > "$reports/perf.json"
```

[Sources and speed budgets](sources.json) cover the main entry pages. Use read-only credentials as described in the workshop’s `docs/content/tools.md` and `docs/content/performance.md`. Missing credentials leave measurements unknown. Compare like devices and date ranges. Keep lab results separate from field measurements.

## Where to test the demo

1. Start with the GitHub README and release notes. Link to the two-checkout tutorial from the first working example. Measure how many referred visits reach the tutorial and copy a command.
2. For a developer article on DEV Community, trace a single failed experiment where two worktrees share a database. Include a reproducible example and the config change. Compare visits reaching the separate-data instructions with those reaching installation.
3. Once a fresh install and cleanup work reliably, consider [Show HN](https://news.ycombinator.com/showhn.html). Point to runnable code, include the trust prompt and data boundaries, and be available to discuss the implementation. Collect the first step readers report getting stuck on.

Use a distinct campaign name for each approved placement and clean canonical URLs for internal links. Record which page, date and release each experiment used. For organic search, compare 28 complete days before the change with 28 after recrawl. Split branded and generic queries by destination, country and device. Review queries that land on a different page before adding new content.

Track `get-started` and `copy-code` in Umami as signs of interest. A copy cannot confirm an install. Check aggregate CLI outcomes separately and never join browser visitors to telemetry IDs. If readers copy the instructions but cannot reproduce the demo, fix the failing step before expanding distribution.
