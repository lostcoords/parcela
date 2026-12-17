# Parcela search and discovery

See the [worktree keyword research and follow-up experiments](research/2026-12-17-worktrees.md) for the Bing history, evidence behind the homepage wording and unmeasured search terms.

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

The six entry pages in [sources.json](sources.json) rendered the expected Umami performance tag. Google accepted the canonical URL for each of the six entry pages. The visible queries leaned toward the product name and included unrelated searches for Parcel. Bing returned crawl dates for all six pages but no site traffic rows. Its US English keyword history covered “git worktree” and suggested “git worktree add” as a related query. It returned no exact history for “git worktree port conflicts”, “parallel coding agents”, “local https” or “localhost https”. Keep the existing worktrees guide and show how to use an existing checkout. Narrower demand remains unproven. Keep private search reports outside the repository.

The [public agent scan](https://is-agentic.com/scan/parcela.run) scored the deployed version 52/100. The read-only [journey](journey.json) followed the Reference link from the homepage to the CLI guide, then found the detached start command and the switch to disable sharing. Codex with GPT-6 ran it in Chromium on December 17. Both analytics hosts were blocked by the runner. This proves discoverability of the instructions only. Test actual startup separately with the disposable CLI suites.

After publication, repeat the journey and check the production response headers and Markdown 404. Compare the [agent index](https://parcela.run/llms.txt) and the [catalog](https://parcela.run/api/docs) to the new inventory. Check the score again only on the public origin. Leave out any unverified address, reviews or contact details. Compare search data 28 complete days after recrawl.

## Local performance on 2026-12-17

Three cold Chromium loads per page with the same 390 × 844 viewport, reduced motion, no throttling, local asset interception and no third-party scripts. The baseline was the build at `e96d080e`. Timings below are medians. These runs measure rendering on one machine. Network and field performance remain unknown.

| Page | LCP before → after (ms) | CLS before → after | Fonts | Raw CSS bytes before → after |
| --- | --- | --- | --- | --- |
| Home | 116 → 96 | 0.0013 → 0 | 3 | 377810 → 376031 |
| Get started | 96 → 64 | 0.0221 → 0 | 2 | 353759 → 354223 |
| Worktrees | 112 → 104 | 0.0665 → 0 | 3 | 353759 → 354223 |

The initial module preload count went from 12 to 3 on each page. The search index and MiniSearch now load on first use. The hero kept its placeholder. The largest paint was a paragraph on each page. Local response starts were 3–5 ms and no blocking time was recorded. A single keyboard interaction did not yield a reportable INP. The private Umami API timed out from this host. Verify real user performance when field data is available.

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
"$seo" journey --json seo/journey.json > "$reports/journey.json"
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
