# Build the documentation site

Parcela's site is a Rails app. [Kiln](https://github.com/davafons/kiln) renders the same guides as HTML, Markdown and JSON. The site uses [lostcoords-ui](https://ui.lostcoords.com) for navigation, code blocks and search.

Use Ruby 4.0 and Node 22.19 or newer. Run the site commands from `docs` unless a step calls for the repository root.

## Preview locally

Install the dependencies and start a development server on a free loopback port.

```sh
bundle install
npm ci
bin/rails tailwindcss:build
bin/rails server -b 127.0.0.1 -p 3000
```

Open `http://127.0.0.1:3000`. In this development mode [Tensaku](https://tensaku.lostcoords.com) can edit source files. Use it only on a machine where you trust everyone who can reach the server. Alt-click text and press E to edit it. Alt-Shift-click an element to leave a note. Run `bundle exec tensaku notes` to read notes from the SQLite database in your user data directory.

### Preview a checkout with Parcela

From the repository root, review `parcela init` and run `parcela up`. Open the HTTPS address the command prints.

The project runs the Rails server and a CSS watcher. The setup hook checks gems and runs `npm ci`. The prestart hook builds the CSS. Run `parcela down` to stop both services.

Supervised previews disable Tensaku and detailed error pages, even on loopback. Rails accepts hostnames from `PARCELA_CANDIDATE_HOSTS`. This lets Rails recognize the host if you later approve a share. The list grants no access.

## Find the source

| To change | Edit |
| --- | --- |
| Home page | `app/views/home/` and `app/helpers/home_helper.rb` |
| Guides and reference pages | `app/views/pages/*.html.md` |
| Navigation, titles and descriptions | `app/models/docs.rb` |
| Architecture diagrams | `app/views/diagrams/*.mmd` and `mermaid.mjs` |
| Contributor guide, operating skill or site guide | `CONTRIBUTING.md`, `.agents/skills/parcela/SKILL.md` or `docs/README.md` at the repository root |
| Examples | `examples/native/` for the tutorial |
| Downloadable files | `lib/downloads.rb` |
| Tool icons | `config/brands.json` and `app/models/brands.rb` |

## Add or edit a page

1. Choose a task from the [writing guide](https://parcela.run/docs/contributing#write-documentation). Check whether a page already covers it.
2. Edit `app/views/pages/SLUG.html.md`. Use one H1. For a new guide, add a `Page` to `Docs::GROUPS` with a title and a short description. Update `seo/search/pages.csv` at the repository root.
3. Link by route, such as `/docs/cli#up`. Use `/assets/` for downloads. The build checks internal links and anchors.
4. Preview the page at phone and desktop widths. Run the checks below.

The home page lives at `/` and the guide index at `/docs`. Most guides use `/docs/SLUG`. A new top-level page also needs a Rails route, a page entry, a Worker path and a matching rule in `wrangler.jsonc`. Keep the sitemap limited to HTML.

### Draw a diagram

Save a short Mermaid flowchart in `app/views/diagrams/`. Place a Markdown image on its own line. Describe the relationship a reader should take away from the diagram.

```md
![The edge checks the route before the user service connects to the app.](../diagrams/request.mmd)
```

For a diagram used only once, you can also use a fenced `mermaid` block. The build embeds the SVG and keeps the source in a disclosure below it. Left-to-right flowcharts switch to a vertical layout when the article column narrows. Check both versions after you edit a label.

## Check the site

Set `PARCELA_CHROMIUM_EXECUTABLE` to the path of an installed Chromium browser. Otherwise install the matching browser with `npx playwright install chromium` in the test environment.

```sh
bin/rails tailwindcss:build
bin/rails test
npm test
RAILS_ENV=production bin/rails kiln:build
npm run cards
npm run test:browser
```

The Rails suite builds to a temporary directory. It checks the page list, metadata, links, import maps, search, diagrams, examples, skill download, sitemap and schema downloads. The JavaScript suite checks the Worker and social card size. Playwright intercepts requests for the built pages and uses a mock clipboard. It checks navigation, search and layout from 320 to 1920 pixels.

The production build writes `target/docs` at the repository root. `npm run cards` reads `cards.json` there and draws a 1200 by 630 image per page under `target/docs/og` using resvg.

Run `seo/check` from the repository root to check the search inventory. Run `scripts/check` for the CLI tests. The installation guest runs the Python example.

## Style the pages

| Location | Contents |
| --- | --- |
| `app/assets/tailwind/application.css` | Tailwind, lostcoords-ui imports and light theme tokens |
| `app/assets/stylesheets/site.css` | Fonts, site header and footer, and diagrams |
| `app/assets/stylesheets/highlight.css` | Rouge syntax colors |
| `app/views/shared/` | Header, search, sidebar, page outline, pager and footer |

Use `lc_code_block` for code with a copy button. The site loads `lostcoords/ui/helpers/core` for copy actions and lazy controllers. The full entry point includes Turbo, which the static site doesn't use. The first search loads MiniSearch and `/search.json`. The index has an entry for each guide and each H2 or H3 section. The landing page loads the local Lenis module for wheel smoothing and footer parallax when reduced motion is off.

The landing page tells three scenes as you scroll. `home_story_controller.js` sets `--progress` and `data-step` on each `.scene`, and the CSS builds the drawing from them. On a large enough screen the scene stays pinned while it plays. Without JavaScript or with reduced motion every scene is complete and nothing pins. `home_terrain_controller.js` draws the halftone land behind the hero and the pinned scenes.

After a lostcoords-ui upgrade, run `bin/rails g lostcoords_ui:agents`. Include the refreshed `AGENTS.md` with the lockfile and check search in a browser. The Rails suite checks the kit version.

To work on the kit alongside the site, use a trusted sibling checkout at the pinned revision. The Gemfile pins a commit without a branch name, so this local override skips Bundler's branch-name check for this app. Revision checks still apply.

```sh
bundle config set --local local.lostcoords-ui ../../lostcoords-ui
bundle config set --local disable_local_branch_check true
bundle info --path lostcoords-ui
```

These settings stay in the ignored `docs/.bundle` directory. To return to the pinned source, run `bundle config unset --local local.lostcoords-ui` and `bundle config unset --local disable_local_branch_check`.

The site uses a light theme with the orange Parcela mark from the dashboard. The header and favicon render `app/assets/images/logo.svg`. The social cards use the same mark, and the Apple touch icon has a white background. The landing footer uses `app/assets/images/parcela-terrain.webp`. `app/models/parcel_scene.rb` draws the other parcels as SVG in the same halftone, and `app/helpers/parcel_helper.rb` lays out each scene.

The preview in `app/views/home/_dashboard.html.erb` copies the dashboard's Projects page. Update it when that page changes.

## Check machine-readable pages

Request `/llms.txt` for the agent guide. Follow a page's alternate link or request `Accept: text/markdown`. Check for `Vary: Accept` on the canonical URL and a 404 for an unknown route. The [OpenAPI schema](https://parcela.run/openapi.json) describes the read-only docs catalog.

To check the complete Worker, build the site and run Wrangler locally on an unused loopback port without production secrets. Set `PARCELA_DOCS_TEST_PORT` to that port and run `npm test`. The integration test compares the catalog with the served HTML and Markdown.

## Publish the site

The Documentation workflow checks the site, builds it and draws social cards. A push to `main` that matches its path filters triggers deployment. `wrangler.jsonc` configures the `parcela-site` Worker and static assets. The workflow reads the repository's `CLOUDFLARE_API_TOKEN` secret.

The site serves the configuration and status schemas under `/schema/native/`. The build also includes `_headers`, `robots.txt`, `sitemap.xml` and `404.html`. The Worker handles page requests, API routes and missing paths. Cloudflare serves the remaining assets directly.
