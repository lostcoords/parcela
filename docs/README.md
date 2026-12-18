# Build the documentation site

`https://parcela.run` is a small Rails app that [Kiln](https://github.com/davafons/kiln) renders to static files, styled with [lostcoords-ui](https://ui.lostcoords.com). The pages are Kiln Markdown views. Use Ruby 4.0 and Node 22.19 or newer. Run the commands below from `docs`.

## Find the source

| Source | Purpose |
| --- | --- |
| `app/views/pages/*.html.md` | The pages: the documentation index, tasks, reference, the example app and the architecture. |
| `CONTRIBUTING.md`, `.agents/skills/parcela/SKILL.md`, this README | Pages rendered from files outside `app/views`, as Kiln content entries. The skill is also embedded by `parcela --skill` and offered as a download. |
| `examples/docs-demo/` | Complete app from the tutorial. |
| `app/models/docs.rb` | Page registry: routes, navigation groups, titles and descriptions. |
| `app/models/brands.rb` | Tool-name marks from `config/brands.json`. |
| `app/views/home/` | The landing page. |
| `lib/downloads.rb` | Files served under `/assets/` as downloads. |

## Preview locally

Install dependencies:

```sh
bundle install
npm ci
```

Run `parcela up --detach` from the repository root and open the URL it prints. Its prestart hook builds the CSS and a second service rebuilds it on change. Pages re-render when their Markdown changes.

For a domain preview, use [domain sharing](https://parcela.run/docs/worktrees#share-under-your-own-domain) or your account defaults. Rails accepts the names in `PARCELA_SHARE_HOSTS`. The local and shared URLs use the same Rails process and CSS watcher. When that list has entries, Rails omits the editor and detailed error pages for the whole run. Use `parcela restart --detach --no-share` to edit locally.

On a local-only run, [Tensaku](https://tensaku.lostcoords.com) runs on the pages. Alt-click text and press E to edit its source. Alt+Shift-click an element to leave a note. Tensaku stores notes in a SQLite database in your user data folder. Read them with `bundle exec tensaku notes`.

Without Parcela, run `bin/rails tailwindcss:build` and then `bin/rails server -p 3000`.

## Add or edit a page

1. Choose a reader need using the [writing guidance](https://parcela.run/docs/contributing#write-documentation).
2. Edit its view in `app/views/pages/`. For a new page, add `SLUG.html.md` there and a `Page` with its title and description to `GROUPS` in `app/models/docs.rb`.
3. Link pages by route, such as `/docs/cli#config`, and downloads by their `/assets/` path. The build fails on a broken link or anchor.
4. Use one H1.
5. Run the checks.

A ```` ```mermaid ```` fence renders as an SVG with expandable source in development and in the static build. Use a short flowchart under a descriptive heading. Check the labels at phone width.

To share a diagram across pages, save the Mermaid source in `app/views/diagrams/` as a `.mmd` file. Use a standalone Markdown image such as `![Caddy forwards requests to the app](../diagrams/request.mmd)`. Write alt text that explains the diagram for that page.

Tool names in prose, such as Rails or Claude Code, gain their mark from `config/brands.json`; code, headings and link text stay as written.

The root route `/` is the landing page. `/docs` is the documentation index. Other pages use `/docs/<slug>`.

## Check the site

After upgrading lostcoords-ui, run `bin/rails g lostcoords_ui:agents` and include the updated `AGENTS.md` with the lockfile. The Rails suite checks its version. The browser test opens built files in Chromium with the clipboard mocked. Set `PARCELA_CHROMIUM_EXECUTABLE` to use an installed Chromium instead of downloading one.

```sh
bin/rails tailwindcss:build
bin/rails test
npm test
RAILS_ENV=production bin/rails kiln:build
npm run cards
npx playwright install chromium
npm run test:browser
```

`bin/rails test` builds the site into a temporary directory and checks source coverage, headings, metadata, the sitemap, downloads, search, tutorial snippets, code blocks and the rendered Claude skill install block. The build fails on any broken internal link, anchor or importmap module. `npm test` checks the telemetry endpoint's validation and the card size.

`kiln:build` writes the site to `target/docs` at the repository root. `npm run cards` then draws a 1200 by 630 social card per page into `target/docs/og` with resvg (`og.mjs`), from the titles and descriptions the build wrote to `cards.json`.

For executable behavior, run:

```sh
scripts/check
scripts/check-live docs-example
```

The Python tests execute the Claude install block in a sandbox. The live suite runs the tutorial app through real Caddy in disposable environments with isolated state and test ports. Neither trusts a CA system-wide.

## Style the pages

| Location | Responsibility |
| --- | --- |
| `app/assets/tailwind/application.css` | Tailwind and lostcoords-ui imports, fonts, and the dark palette as lostcoords-ui tokens. |
| `app/assets/stylesheets/site.css` | Font faces, tool names, diagrams and documentation prose. |
| `app/assets/stylesheets/highlight.css` | Rouge's GitHub dark theme for code. |
| `app/views/shared/` | Header, search, sidebar, page outline, pager and footer. |

The site loads `lostcoords/ui/helpers/core` for copy buttons and lazy controllers. The full Rails entry point also imports Turbo, which this static site does not use. Check the search dialog in a browser after a UI upgrade.

The site is dark only: `<html data-theme="dark">`, with no theme switch, and a `darkreader-lock` meta tag so Dark Reader leaves it alone. Code blocks use `lc_code_block` for the copy button. Opening `lc_search` loads MiniSearch and `/search.json`. The browser indexes one entry per guide and one per h2 or h3 section. The header, favicon, social cards and Apple touch icon (`public/apple-touch-icon.png`, the mascot on `#171717` at 180 px) use Fence Buddy from `assets/brand/logo.png`.

## Publishing pipeline

The `Documentation` workflow runs the checks, builds `target/docs` and draws the cards, then deploys when a push to `main` matches its path filters. `wrangler.jsonc` configures the Cloudflare Worker `parcela-site` and its static assets. Deployment uses the `CLOUDFLARE_API_TOKEN` repository secret.

The build copies the installer and the schema to the site root and the downloads to `/assets/`. It also writes `public/_headers` for the installer, `robots.txt`, `sitemap.xml` and `404.html`. The Worker (`worker.mjs`) handles page requests, API routes and missing paths. Cloudflare serves the remaining assets directly.

## Machine-readable pages

Kiln renders HTML, Markdown and JSON from the same page list. Add a guide to `Docs::GROUPS` or `Docs::PAGES` and update `seo/search/pages.csv`. For a new top-level page, also update the Rails routes, Worker path list and `wrangler.jsonc`. Keep the sitemap limited to HTML.

Request `/llms.txt` for the agent guide. Use the alternate link in the HTML head or send `Accept: text/markdown`. Check for `Vary: Accept` on the canonical URL and a real 404 for a missing page. The [OpenAPI schema](/openapi.json) describes the read-only docs catalog. CLI telemetry has a separate endpoint and accepts only the documented event fields.

To exercise the complete Worker locally, build the site and start Wrangler in local mode on an unused loopback port with no production secrets. Pass that port to `PARCELA_DOCS_TEST_PORT` when running `npm test`. The integration test checks each catalog entry against the served page and Markdown.
