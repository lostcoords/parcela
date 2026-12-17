# Documentation pages are Kiln content entries. A page can point at an existing Markdown file
# such as CONTRIBUTING.md instead of keeping a second copy in app/views/pages.
module Docs
  REPOSITORY = Pathname(__dir__).join("../../..").expand_path

  Page = Data.define(:slug, :title, :description, :file) do
    def initialize(slug:, title:, description:, file: nil) = super
    def entry = Kiln::Content.file(file || Rails.root.join("app/views/pages/#{slug}.html.md"))
    def path = Docs.route(slug)
    def markdown_path = self == HOME ? "/index.md" : "#{path}.md"

    def catalog_entry
      { slug:, **meta, url: "#{Kiln.config.url}#{path}", markdown_url: "#{Kiln.config.url}#{markdown_path}" }
    end

    def markdown
      return Docs.guide if self == HOME

      entry.body.gsub(%r{^!\[([^\]]+)\]\(\.\./diagrams/([a-z0-9-]+\.mmd)\)$}) do
        caption, diagram = $1, $2
        source = Rails.root.join("app/views/diagrams", diagram).read
        "#{caption}\n\n```mermaid\n#{source.chomp}\n```"
      end.gsub(%r{\]\(/(?!/)}, "](#{Kiln.config.url}/")
    end

    def card = "/og/#{slug}.png"
    def meta = { title:, description: }
  end

  Group = Data.define(:label, :pages)

  GROUPS = [
    Group.new("Start here", [
      Page.new("docs", "Documentation", "Run each checkout at its own HTTPS URL. Start with the task you need."),
      Page.new("getting-started", "Get started", "Start your existing app at a named HTTPS URL, with a coding agent or by hand.")
    ]),
    Group.new("Guides", [
      Page.new("frameworks", "Configure your app", "Put the commands your app already uses in parcela.yaml. Configure data once so every checkout can start with parcela up."),
      Page.new("worktrees", "Worktrees and agents", "Start with a configured project. Give each agent its own checkout, then run the same parcela.yaml in each one."),
      Page.new("shared-machines", "Shared machines", "Run two local proxies under separate user accounts. Choose HTTPS ports and check who can read logs and start your apps."),
      Page.new("troubleshooting", "Troubleshooting", "What to check when an environment does not start, a URL does not load or the browser does not trust the certificate, starting with parcela doctor and parcela status --current.")
    ]),
    Group.new("Reference", [
      Page.new("cli", "CLI reference", "parcela [GLOBAL OPTIONS] COMMAND acts on the current checkout unless another target is selected. With no command, it shows checkout status or the next setup step."),
      Page.new("configuration", "Configuration", "Parcela reads parcela.yaml from the root of your checkout. Commands look for it in the current directory, or --path, and then in each parent directory."),
      Page.new("how-it-works", "How it works", "Parcela is a CLI, one supervisor process per running environment, and one shared proxy. Caddy does TLS and routing; Parcela tells it what to route."),
      Page.new("faq", "FAQ", "Parcela stores its registry, logs, certificates, and environment data in a private state directory. The default is ~/.local/state/parcela."),
      Page.new("telemetry", "Telemetry", "What Parcela's anonymous usage data contains, where it goes, and how to see or turn it off.")
    ]),
    Group.new("More", [
      Page.new("tutorial", "Example app", "Run the example app in two worktrees, check each HTTPS URL and SQLite database, then remove both environments."),
      Page.new("contributing", "Contribute to Parcela", "Parcela's Rust CLI supervises local development processes. Caddy handles HTTPS and routing. Read Architecture before changing lifecycle, routing, state, or process ownership.", REPOSITORY.join("CONTRIBUTING.md"))
    ])
  ].freeze

  HOME = Page.new("index", "Local HTTPS for every Git worktree", "Run your app on multiple branches at once. Parcela gives each Git worktree or jj workspace its own ports and local HTTPS URL on macOS and Linux.")

  INFO = [
    Page.new("about", "About Parcela", "Who builds Parcela, what runs on your computer and how to check the source and license."),
    Page.new("contact", "Contact the maintainers", "Report a Parcela bug, suggest a change or ask for help without posting private project details."),
    Page.new("privacy", "Privacy", "What stays on your machine, what the CLI reports and how to turn off telemetry.")
  ].freeze

  # Every page: the landing page, the sidebar, and pages linked from the docs but not listed.
  PAGES = [
    HOME,
    *INFO,
    *GROUPS.flat_map(&:pages),
    Page.new("operating-skill", "Operating skill", "The instructions parcela --skill prints for a coding agent: how to pick a checkout, start and stop it, read URLs and logs and share it.", REPOSITORY.join(".agents/skills/parcela/SKILL.md")),
    Page.new("architecture", "Architecture", "Parcela turns one checkout's configuration into a supervised environment. It owns identity, process lifecycle, and reservations."),
    Page.new("docs-site", "Build the documentation site", "https://parcela.run is a small Rails app that Kiln renders to static files, styled with lostcoords-ui. The pages come from Kiln Markdown views.", Rails.root.join("README.md"))
  ].freeze

  class << self
    def find(slug) = PAGES.find { it.slug == slug }
    def docs = PAGES - INFO - [ HOME ]

    def guide
      <<~MD
        # Parcela

        > #{HOME.description}

        ## When to use Parcela

        Use Parcela to run several Git worktrees or jj workspaces side by side without port conflicts.
        Each checkout has its own processes and URLs. Configure separate databases and queues in the app.
        Parcela runs locally. There is no hosted API for controlling a checkout.

        ## CLI

        Install with `brew install lostcoords/tap/parcela`. Check the [setup guide](#{Kiln.config.url}/docs/getting-started.md) for prerequisites.
        For a new project integration, print `parcela init --prompt`. Read `parcela --skill` for the installed version. Inspect `parcela --json status`, `parcela doctor` and `parcela sharing` first.
        Review parcela.yaml and the project's data policy. With permission to run its commands, use `parcela up --detach --no-share` for local access only.
        Get the URL from `parcela url`. Run `parcela down` to stop the checkout.

        ## Documentation

        #{PAGES.excluding(HOME).map { "- [#{it.title}](#{it.catalog_entry[:markdown_url]}): #{it.description}" }.join("\n")}

        ## Read-only API

        - [Page catalog](#{Kiln.config.url}/api/docs)
        - [OpenAPI description](#{Kiln.config.url}/openapi.json)
      MD
    end

    # Match the slashless canonical URLs served by the static host.
    def route(slug)
      routes = Rails.application.routes.url_helpers
      case slug
      when "index" then routes.root_path
      when "docs" then routes.docs_index_path
      when *INFO.map(&:slug) then "/#{slug}"
      else routes.page_path(slug)
      end
    end
  end
end
