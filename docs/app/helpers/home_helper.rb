# Data and small pieces for the landing page.
module HomeHelper
  VERSION_COMMAND = "parcela --version".freeze

  AGENT_COLORS = { "Claude Code" => "#d97757", "Codex" => "#39c99e", "Copilot" => "#b58cff", "Gemini CLI" => "#4796e3" }.freeze
  AGENT_NAMES = [ "Codex", "Claude Code", "Cursor", "Copilot", "Gemini CLI", "OpenCode" ].freeze
  FRAMEWORK_NAMES = %w[Rails Django Next.js Vite Phoenix Laravel].freeze

  GITHUB = "M12 .297c-6.63 0-12 5.373-12 12c0 5.303 3.438 9.8 8.205 11.385c.6.113.82-.258.82-.577c0-.285-.01-1.04-.015-2.04c-3.338.724-4.042-1.61-4.042-1.61C4.422 18.07 3.633 17.7 3.633 17.7c-1.087-.744.084-.729.084-.729c1.205.084 1.838 1.236 1.838 1.236c1.07 1.835 2.809 1.305 3.495.998c.108-.776.417-1.305.76-1.605c-2.665-.3-5.466-1.332-5.466-5.93c0-1.31.465-2.38 1.235-3.22c-.135-.303-.54-1.523.105-3.176c0 0 1.005-.322 3.3 1.23c.96-.267 1.98-.399 3-.405c1.02.006 2.04.138 3 .405c2.28-1.552 3.285-1.23 3.285-1.23c.645 1.653.24 2.873.12 3.176c.765.84 1.23 1.91 1.23 3.22c0 4.61-2.805 5.625-5.475 5.92c.42.36.81 1.096.81 2.22c0 1.606-.015 2.896-.015 3.286c0 .315.21.69.825.57C20.565 22.092 24 17.592 24 12.297c0-6.627-5.373-12-12-12".freeze

  # Lucide icons (ISC), as the inner markup of a 24px stroked SVG.
  LUCIDE = {
    "arrow-right" => '<path d="M5 12h14"/><path d="m12 5 7 7-7 7"/>',
    "check" => '<path d="M20 6 9 17l-5-5"/>',
    "x" => '<path d="M18 6 6 18"/><path d="m6 6 12 12"/>',
    "git-branch" => '<path d="M6 3v12m12-6a9 9 0 0 1-9 9"/><circle cx="18" cy="6" r="3"/><circle cx="6" cy="18" r="3"/>',
    "lock" => '<rect width="18" height="11" x="3" y="11" rx="2" ry="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/>',
  }.freeze

  QUESTIONS = [
    [ "Can I use my existing server?", "If you can run it in the foreground, put that command in `parcela.yaml`. Tell it to listen on `127.0.0.1` and the port Parcela assigns." ],
    [ "Does every branch get a new database?", "Two branches can still use the same database. Give each checkout its own connection string or keep local files under `PARCELA_DATA_DIR`." ],
    [ "Who can open a local link?", "Anyone on the same computer can reach a loopback app. On another device, a .localhost URL points back to that device." ],
    [ "What happens when I stop the app?", "Run `parcela down` to stop the processes and close the shared links. Your checkout keeps its files, data and reserved local addresses." ]
  ].freeze

  SHOP_PREVIEWS = {
    "main" => [ "shop-k4h7nv2q5z", "api-shop-j3wn64v5qz" ],
    "gallery" => [ "gallery-shop-p3v6wc4m7h", "api-gallery-shop-b5w3mg36n4" ]
  }.freeze
  WORKTREES = [
    [ "gallery", "Claude Code", SHOP_PREVIEWS.fetch("gallery").first ],
    [ "checkout", "Codex", "checkout-shop-pm6k3hqszi" ],
    [ "search", "Cursor", "search-shop-g4jwrbktcu" ]
  ].freeze

  # Keep the copy button in sync with the version-aware setup guide.
  def agent_prompt
    guide = Rails.root.join("app/views/pages/getting-started.html.md").read
    guide[/## Install it with your agent\n.*?```text\n(.*?)\n```/m, 1] or raise "getting-started.md has no agent prompt"
  end

  def brand(name) = Brands.find(name)

  def lucide(name, **attributes)
    tag.svg(LUCIDE.fetch(name).html_safe, viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", "stroke-width": attributes.delete(:stroke_width) || 2,
      "stroke-linecap": "round", "stroke-linejoin": "round", aria: { hidden: true }, focusable: "false", **attributes)
  end

  def brand_mark(path, **attributes)
    # The hero, stack and terminal use the same marks. Keep a single path per page.
    @brand_paths ||= {}
    drawing = if (id = @brand_paths[path])
      tag.use(href: "##{id}")
    else
      id = @brand_paths[path] = "brand-#{@brand_paths.size}"
      tag.path(id:, d: path, fill: "currentColor")
    end
    tag.svg(drawing, viewBox: "0 0 24 24", aria: { hidden: true }, focusable: "false", **attributes)
  end

  # Copy whose backticked parts are inline code.
  def code_text(text)
    safe_join(text.split("`").each_with_index.map { |part, index| index.odd? ? tag.code(part, class: "inline-code") : part })
  end

  # A section title that links to itself, so any section can be shared as /#id.
  def section_heading(id, &block)
    tag.h2(id:, class: "section-heading") { link_to(capture(&block), "##{id}", class: "heading-link") }
  end

  # A hand-drawn underline that draws itself once the text scrolls into view.
  def pen_mark(text)
    tag.span(class: "pen-mark", data: { controller: "home-entrance", home_entrance_threshold_value: 0.5, home_entrance_margin_value: "0px 0px -15% 0px" }) do
      safe_join([ text, tag.svg(tag.path(pathLength: 1, d: "M3 13 C80 9 200 5 330 7 C410 8 465 10 497 15"), viewBox: "0 0 500 20", preserveAspectRatio: "none", aria: { hidden: true }, focusable: "false") ])
    end
  end

  def version_command(id)
    tag.div(class: "version-command") do
      safe_join([
        tag.code(VERSION_COMMAND, id:, class: "version-text"),
        lc_copy_button("Copy version command", source: id, icon_only: true, size: :sm)
      ])
    end
  end

  # A laptop or phone around a responsive shop example, in their real shapes: a MacBook's 16:10 and an
  # iPhone's 19.5:9. The address bar shows the secure local name the page is served at.
  def device_frame(url:, kind:)
    host = url.delete_prefix("https://")
    tag.div(class: [ "device-frame", kind ]) do
      safe_join([
        tag.div(class: "device-body") do
          tag.div(class: "device-glass") do
            safe_join([
              tag.div(class: "device-bar", aria: { label: url }) { tag.span(class: "device-field") { safe_join([ lucide("lock"), tag.span(host, class: "device-host") ]) } },
              tag.div(class: "device-page") { render "home/shop", gallery: true }
            ])
          end
        end,
        (tag.div(class: "device-base") if kind == :laptop)
      ].compact)
    end
  end
end
