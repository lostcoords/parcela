# How developers find Git worktree tools

Research collected December 17, 2026 with the lostcoords-seo workshop. The product question is whether someone running two branches can find Parcela, set up the second checkout and tell whether it has its own data.

## What we measured

Bing Webmaster returned 25 dated observations for [git worktree](2026-12-17-bing-git-worktree.csv) in US English, from June 20 to December 12. The median was 147 impressions per reported observation, with a range of 61–183. The latest observation was 120. These are Bing keyword metrics. Do not extrapolate monthly volume, combine the broad and exact columns or count missing dates as zero.

| Query | Observed evidence | Page decision |
| --- | --- | --- |
| git worktree | Exact history available. Related queries included git worktree add, worktrees and worktree git. | Name Git worktrees in the homepage heading alongside the rotating agent names. |
| git worktree port conflicts | No exact history. The related terms matched the broader worktree query. | Show two simultaneous local URLs in the worktrees guide and link to troubleshooting. |
| parallel coding agents | No exact history. Related terms included agentic coding and code agent. | Keep this as an audience description. Test whether readers notice the setup prompt. |
| local https | No exact history. Related results included restaurants and weather. | Keep HTTPS as a concrete benefit in the title. |
| localhost https | No exact history. Related results included localhost IP addresses. | Answer certificate and port problems in troubleshooting. |

For November 17 through December 14, Google Search Console accepted the six tracked canonical URLs. The visible page-query rows leaned toward the product name and included unrelated searches for Parcel. Those rows cannot establish demand for worktree tooling. Bing had crawl dates but no traffic rows. Aggregate site evidence is in PARC-25. Keep exports, identifiers and credentials out of this folder.

## What to test next

| Hypothesis | Existing proof to lead with | Where to try it |
| --- | --- | --- |
| Developers want two branches without port conflicts. | Run the same web service and API twice, then stop one. | README, release notes and the [tutorial](https://parcela.run/docs/tutorial) |
| Developers worry that one migration will break a second checkout. | Use the [PostgreSQL example](../../examples/shared-postgres) to show independent rows on one server. | Framework guide and a DEV walkthrough |
| People using Codex or Claude Code want their agent to handle configuration. | Paste the setup prompt in a real project. Check whether it identifies existing services and asks about data before starting them. | Homepage, agent guide and setup documentation |

Candidate phrases for a later check include “git worktree postgres”, “git worktree separate database”, “git worktree docker compose”, “git worktree Claude Code” and “git worktree Codex”. They are unmeasured. Validate them with fresh search data and interviews before adding pages. Avoid multiple thin framework or harness landing pages.

After publication and recrawl, compare 28 complete days by query, destination and device. Separate brand and generic searches. Check prompt copies, tutorial visits and observed completion separately. A copy event does not establish a successful setup. Keep the demo video placeholder until the recorded workflow is repeatable.

## Reproduce the lookup

Run from this checkout with authorized workshop credentials. Save the full report outside the repository.

```sh
reports=$(mktemp -d)
workshop=${LOSTCOORDS_SEO:-../lostcoords-seo}
"$workshop/bin/seo" search . --days 28 > "$reports/search.json"
"$workshop/bin/seo" research opportunities "$reports/search.json" seo/search/keywords.csv > "$reports/opportunities.json"
"$workshop/bin/seo" research bing US en "git worktree" > "$reports/git-worktree.json"
```
