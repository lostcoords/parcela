module HomeHelper
  AGENT_NAMES = ["Codex", "Claude Code", "Cursor", "Copilot", "Gemini CLI", "OpenCode"].freeze
  DASHBOARD_PAGES = { "Projects" => "folder", "Services" => "server-stack", "Sharing" => "window",
                      "Settings" => "adjustments-horizontal" }.freeze
  # Example checkouts for the dashboard preview. Each web service keeps its own name.
  DASHBOARD_PROJECTS = {
    "shop" => [
      { name: "shop", role: "Primary", running: true,
        services: { "web" => "shop-k4h7nv2q5z", "api" => "api-shop-j3wn64v5qz", "jobs" => nil } },
      { name: "gallery", role: "Preview", running: true, services: { "web" => "gallery-shop-p3v6wc4m7h" } },
      { name: "search-fix", role: "Preview", services: { "web" => "search-fix-shop-b5w3mg36n4" } }
    ],
    "blog" => [
      { name: "blog", role: "Primary", services: { "web" => "blog-n7q4xk2m5t" } }
    ]
  }.freeze

  QUESTIONS = [
    [ "Can I use my existing server?", "Put its foreground command in parcela.yaml. Set the server to listen on 127.0.0.1 and the port Parcela assigns." ],
    [ "Do I need a coding agent?", "No. Run Parcela from your terminal or manage checkouts in the dashboard." ],
    [ "Does each checkout get its own database?", "Two checkouts can still use the same database. Give each one its own connection string or keep local files under PARCELA_DATA_DIR." ],
    [ "Who can open a local URL?", "Anyone on the computer running the app can open its local URL. On another device, a .localhost address points back to that device." ],
    [ "What happens when I stop the app?", "Run parcela down to stop the app and close its shared links. It keeps its files, data and local addresses for the next run." ]
  ].freeze

  # Copy the same setup instructions that readers can review or select by hand.
  def agent_prompt
    guide = Rails.root.join("app/views/pages/getting-started.html.md").read
    guide[/## Install it with your agent\n.*?```text\n(.*?)\n```/m, 1] or raise "getting-started.md has no agent prompt"
  end

  def agent_mark(name)
    tag.svg(tag.path(d: Brands.find(name).fetch(:path), fill: "currentColor"),
      viewBox: "0 0 24 24", width: 24, height: 24, aria: { hidden: true }, focusable: "false")
  end

  def home_icon(name, class: nil, **) = lc_icon(name, class: ["home-icon", binding.local_variable_get(:class)], **)

  def project_mark(project)
    tag.span(home_icon(project == "shop" ? "cube" : "bolt"), class: "dash-mark dash-mark--#{project}")
  end

  # The dashboard draws a checkout as a plot with one building per service.
  # Same projection as plot() in src/machine/account/dashboard/app.js.
  def dashboard_plot(services)
    side = Math.sqrt(services).ceil
    size = 0.84 / side
    buildings = Array.new(services) do |index|
      x, y = [ index % side, index / side ].map { 0.08 + it * size + size * 0.14 }
      [ x, y, x + size * 0.72, y + size * 0.72 ]
    end
    tag.svg(class: "dash-plot", viewBox: "4 10 88 74", "aria-hidden": true) do
      safe_join([ plot_box(0, 0, 1, 1, -6, 0, "ground"),
                  buildings.map { |corners| plot_box(*corners, 0, 0, "lot") },
                  buildings.map { |corners| plot_box(*corners, 0, 22, "building") } ])
    end
  end

  def plot_box(x0, y0, x1, y1, base, top, name)
    faces = { left: [ [ x0, y1, top ], [ x1, y1, top ], [ x1, y1, base ], [ x0, y1, base ] ],
              right: [ [ x1, y0, top ], [ x1, y1, top ], [ x1, y1, base ], [ x1, y0, base ] ],
              top: [ [ x0, y0, top ], [ x1, y0, top ], [ x1, y1, top ], [ x0, y1, top ] ] }
    tag.g(class: name) do
      safe_join(faces.map do |face, corners|
        points = corners.map { |x, y, z| "#{(48 + (x - y) * 42).round(1)},#{(34 + (x + y) * 21 - z).round(1)}" }
        tag.polygon(class: face, points: points.join(" "))
      end)
    end
  end

  # The phrase that carries the title is printed in the brand color, with a pen stroke under it.
  def section_heading(id, lead, phrase)
    tag.h2(id:, class: "section-heading") do
      link_to(safe_join([lead, " ", tag.span(phrase, class: "underlined", data: { lc_in_view_watch: "", lc_in_view_once: "", lc_in_view_margin: "0px 0px -18%" })]), "##{id}", class: "heading-link")
    end
  end
end
