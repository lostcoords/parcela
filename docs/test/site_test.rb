require "test_helper"

# The built site: every page, its metadata, links and downloads. Kiln's verifier already fails
# the build on a broken internal link, anchor or importmap module.
class SiteTest < ActiveSupport::TestCase
  REPOSITORY = Docs::REPOSITORY

  # One build for the whole class; it takes a few seconds.
  def self.output
    @output ||= begin
      dir = Dir.mktmpdir("parcela-site")
      build = Kiln::Build.new(output: dir)
      raise "build failed:\n#{build.report}" unless build.run.success?

      Minitest.after_run { FileUtils.rm_rf(dir) }
      Pathname(dir)
    end
  end

  def output = self.class.output
  def html(page) = output.join(page.path == "/" ? "index.html" : "#{page.path.delete_prefix("/")}.html").read
  def head(page) = Nokogiri::HTML5(html(page)).at_css("head")

  test "every Markdown view is a published page" do
    slugs = Docs::PAGES.map(&:slug)
    Rails.root.glob("app/views/pages/*.html.md").each do |file|
      assert_includes slugs, file.basename(".html.md").to_s
    end
  end

  test "the sidebar starts with the docs index and links the shared computer guide" do
    assert_not Docs::GROUPS.flat_map(&:pages).include?(Docs::HOME)
    assert_includes Docs::GROUPS.find { it.label == "Guides" }.pages, Docs.find("shared-machines")
  end

  test "each page has one heading, the mascot and no local paths" do
    Docs::PAGES.each do |page|
      document = Nokogiri::HTML5(html(page))
      assert_equal 1, document.css("h1").size, "#{page.slug} renders one h1"
      assert document.at_css('link[rel=icon][href*="logo"]'), "#{page.slug} uses Fence Buddy"
      assert_not html(page).include?(Dir.home), "#{page.slug} leaks no local path"
    end
  end

  test "each page has its own description, a canonical URL, a card and a sitemap entry" do
    sitemap = output.join("sitemap.xml").read
    descriptions = Docs::PAGES.map do |page|
      head = head(page)
      url = "https://parcela.run#{page.path}"
      meta = ->(name) { head.css(%(meta[name="#{name}"], meta[property="#{name}"])).map { it["content"] } }
      assert_equal 1, meta.("description").size, "#{page.slug} has one description"
      assert_equal url, head.at_css("link[rel=canonical]")["href"]
      assert_equal [ url ], meta.("og:url")
      %w[og:title og:description twitter:card twitter:image].each { assert_equal 1, meta.(it).size, "#{page.slug} has #{it}" }
      assert_equal [ "#0c1219" ], meta.("theme-color")
      assert_equal [ "https://parcela.run/og/#{page.slug}.png" ], meta.("og:image")
      assert_includes sitemap, "<loc>#{url}</loc>"
      meta.("description").first
    end
    assert_equal descriptions.uniq, descriptions, "descriptions are unique"
    cards = JSON.parse(output.join("cards.json").read).map { it["slug"] }
    assert_equal Docs::PAGES.map(&:slug), cards
    assert_includes output.join("robots.txt").read, "Sitemap: https://parcela.run/sitemap.xml"
  end

  test "downloads, the installer and the schema are served as is" do
    Downloads::FILES.each do |name, source|
      assert_equal REPOSITORY.join(source).binread, output.join("assets", name).binread, "download #{name}"
    end
    assert_equal Rails.root.join("install.sh").read, output.join("install.sh").read
    assert_equal Rails.root.join("schema/v1.json").read, output.join("schema/v1.json").read
  end

  test "the homepage shows a URL for each example checkout on the default port" do
    page = Nokogiri::HTML5(html(Docs::HOME))
    assert_equal %w[shop signup-shop cart-shop].map { |host| "https://#{host}.localhost:1443" },
      page.css(".route-address").map(&:text)
    assert_equal 1, page.css(".route-demo input[checked]").size
    assert page.at_css('a[href$="/releases/latest"]')
    example = YAML.safe_load(page.at_css(".editor pre").text)
    assert_equal 1, example.fetch("version")
    assert_equal "myapp", example.fetch("project")
  end

  test "search covers every searchable page" do
    documents = JSON.parse(output.join("search.json").read)["documents"]
    Docs.docs.each do |page|
      assert documents.any? { it["url"] == page.path && it["title"] == page.meta[:title] }, "search lists #{page.slug}"
    end
    assert documents.any? { it["url"] == "/docs/configuration#hooks" }, "sections are searchable"
  end

  test "the tutorial contains the tested example app" do
    tutorial = Rails.root.join("app/views/pages/tutorial.html.md").read
    %w[index.html db.py api.py worker.py parcela.yaml].each do |name|
      example = REPOSITORY.join("examples/docs-demo", name).read.rstrip
      assert_includes tutorial, "\n#{example}\n```", "the tutorial contains #{name}"
    end
  end

  test "the rendered Claude skill install block matches the guide" do
    guide = Rails.root.join("app/views/pages/worktrees.html.md").read
    install = guide[/### Install the skill for Claude Code\n.*?```sh\n(.*?)\n```/m, 1]
    blocks = Nokogiri::HTML5(html(Docs.find("worktrees"))).css("pre").map { it.text.rstrip }
    assert_includes blocks, install
  end

  test "architecture renders self-contained diagrams and keeps their source" do
    diagrams = Nokogiri::HTML5(html(Docs.find("architecture"))).css("figure.mermaid")
    assert_operator diagrams.size, :>=, 3
    diagrams.each do |diagram|
      image = diagram.at_css("img")
      assert image["alt"].present?
      assert image["src"].start_with?("data:image/svg+xml;base64,")
      svg = image["src"].split(",", 2).last.unpack1("m0")
      assert Nokogiri::XML(svg, &:strict).at_css("svg")
      assert_not_includes svg, "@import"
      assert_includes diagram.at_css("details pre").text, "flowchart"
    end
  end

  test "code blocks have copy buttons and diagrams keep their text" do
    page = Nokogiri::HTML5(html(Docs.find("how-it-works")))
    assert page.at_css("pre.diagram"), "diagrams render"
    assert_not page.at_css(".lc-code-block pre.diagram"), "diagrams have no copy button"
    assert Nokogiri::HTML5(html(Docs.find("configuration"))).at_css(".lc-code-block [data-slot='copy'][data-lc-copy-source]")
  end
end
