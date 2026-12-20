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
      Page.new("docs", "Documentation", "Check your Parcela build and find the guide for the task in front of you."),
      Page.new("getting-started", "Get started", "Review the commands your project runs, start it locally and open its HTTPS address."),
      Page.new("tutorial", "Run two copies of a site", "Run two small sites with Python and see which page changes when you edit a file.")
    ]),
    Group.new("Guides", [
      Page.new("dashboard", "Use the dashboard", "Find the right checkout, see which service failed and restart it from your browser."),
      Page.new("worktrees", "Worktrees and agents", "Create a Git worktree or jj workspace, give an agent its own copy and keep local data separate."),
      Page.new("frameworks", "Configure your app", "Use your project's own server and worker commands. Set up a health check and decide where each checkout writes data."),
      Page.new("shared-machines", "Shared machines", "Run several developers' projects on one HTTPS port. Learn who can open an app and who can control it."),
      Page.new("sharing", "Share one service", "Choose a network, approve a visitor's browser and see how to withdraw a share."),
      Page.new("reviews", "Pull request previews", "Follow a reviewed commit into a disposable virtual machine and check which parts still need verification."),
      Page.new("troubleshooting", "Troubleshooting", "Find out why an app won't start, a browser rejects a certificate or a service won't stop.")
    ]),
    Group.new("Reference", [
      Page.new("cli", "CLI reference", "Select a checkout, run Parcela commands and check the current run before stopping it from a script."),
      Page.new("configuration", "Configuration", "Look up service fields, hook timing and runtime variables. Choose private settings for a checkout or an account."),
      Page.new("installation", "Installation", "Verify a native Linux archive, preview the machine policy and enroll operating system accounts."),
      Page.new("how-it-works", "How it works", "See why a checkout keeps its address after a restart and where a browser request goes."),
      Page.new("architecture", "Architecture", "Trace the native HTTPS edge, certificate issuer and per-account supervisors from startup to recovery."),
      Page.new("faq", "FAQ", "Find answers about laptop setup, language runtimes, database access and upgrades."),
      Page.new("telemetry", "Telemetry", "Check which builds send command events, what the events include and how to turn them off.")
    ]),
    Group.new("More", [
      Page.new("released", "Published CLI 0.14.x", "Install, upgrade and use the published Caddy build on Linux or macOS."),
      Page.new("contributing", "Contribute to Parcela", "Find the relevant code, choose an isolated test and record what you verified.", REPOSITORY.join("CONTRIBUTING.md"))
    ])
  ].freeze

  HOME = Page.new("index", "Local HTTPS for every Git worktree", "Run your app on multiple branches at once. Each Git worktree or jj workspace gets its own processes and local HTTPS address.")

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
    Page.new("operating-skill", "Operating skill", "Instructions for coding agents working with the native and published builds. Check the version before starting a checkout.", REPOSITORY.join(".agents/skills/parcela/SKILL.md")),
    Page.new("docs-site", "Build the documentation site", "Edit the guides, preview a page and check the static Rails build before publishing.", Rails.root.join("README.md"))
  ].freeze

  class << self
    def find(slug) = PAGES.find { it.slug == slug }
    def docs = PAGES - INFO - [ HOME ]

    def guide
      <<~MD
        # Parcela

        > #{HOME.description}

        ## When to use Parcela

        Use Parcela to run several checkouts side by side. Each one gets its own processes and local HTTPS addresses.
        Review the project commands and choose separate databases and queues before starting a second copy.

        ## Check the version

        Run `parcela --version` on the machine that holds the checkout. Match the commands to the installed build.

        - For `-native`, read [Get started](#{Kiln.config.url}/docs/getting-started.md). Review `parcela init` and `parcela doctor`.
          With permission, run `parcela up` in the checkout with the project's usual tools on PATH. Check `parcela --json status --wait` for readiness and addresses.
          A new run starts locally. Sharing needs a separate grant.
        - For the [published CLI](#{Kiln.config.url}/docs/released.md), check `parcela --skill` and `parcela sharing`.
          With permission, run `parcela up --detach --no-share` for a local start and `parcela url` for its address.

        Keep credentials and dashboard links private. Stop only the intended run. See the [operating skill](#{Kiln.config.url}/docs/operating-skill.md).

        ## Documentation

        #{PAGES.excluding(HOME).map { "- [#{it.title}](#{it.catalog_entry[:markdown_url]}) · #{it.description}" }.join("\n")}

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
