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

  test "the read-only catalog and Markdown files agree for every public page" do
    catalog = JSON.parse(output.join("api/docs.json").read).fetch("pages")
    assert_equal Docs::PAGES.map(&:slug), catalog.map { it.fetch("slug") }
    guide = output.join("llms.txt").read
    assert_includes guide, "When to use Parcela"
    assert_includes guide, "--no-share"
    catalog.each do |summary|
      slug = summary.fetch("slug")
      doc = JSON.parse(output.join("api/docs", "#{slug}.json").read)
      text = doc.delete("markdown")
      assert_equal summary, doc
      assert_equal text, output.join(URI(summary.fetch("markdown_url")).path.delete_prefix("/")).read
      assert_includes guide, summary.fetch("markdown_url") unless slug == "index"
      assert_not_includes text, Dir.home
      assert_no_match %r{^!.*\(\.\./diagrams/}, text
    end
    assert_includes output.join("docs/how-it-works.md").read, "```mermaid"
  end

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

  test "documentation headings link to their own Kiln anchors" do
    Docs.docs.each do |page|
      article = Nokogiri::HTML5(html(page)).at_css(".docs-article")
      headings = article.css("h1, h2, h3, h4, h5, h6")
      assert_not_empty headings, page.slug
      headings.each do |heading|
        assert heading.key?("data-lc-anchor-target"), "#{page.slug} / #{heading.text} clears the sticky header"
        link = heading.at_css("a.heading-link")
        assert_equal "##{heading['id']}", link&.[]("href"), "#{page.slug} / #{heading.text}"
        assert_equal heading.text, link.text
      end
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

  test "the homepage names the agents, retains the video and shows working defaults" do
    page = Nokogiri::HTML5(html(Docs::HOME))
    assert_equal HomeHelper::AGENT_NAMES, page.css(".hero .agent").map { it.text.squish }
    assert_equal 1, page.css('.hero .agent[data-state="current"]').size
    assert_includes page.at_css(".hero .video-placeholder").text, "Video demo coming soon"
    assert_equal %w[main gallery], page.css(".demo-branch code").map(&:text)
    assert_equal %w[shop.localhost:1443/prints gallery-shop.localhost:1443/prints], page.css(".demo-address code").map(&:text)
    assert_nil page.at_css("#setup")
    assert_equal %w[worktrees sharing features faq install], page.css(".section-heading").map { it["id"] }
    page.css(".section-heading").each do |heading|
      assert heading.at_css(".pen-mark svg"), heading.text
      assert_equal "##{heading["id"]}", heading.at_css("a")["href"]
    end
    assert_equal 3, page.css(".share .print-shop").size
    assert_includes page.at_css(".share .local").text, "shop.localhost:1443"
    assert_equal 4, page.css(".bento article").size
    assert_equal %w[shop.localhost:1443/prints api-shop.localhost:1443 gallery-shop.localhost:1443/prints api-gallery-shop.localhost:1443], page.css(".branch-preview code").map(&:text)
    assert_equal "parcela create review --up --no-share --ttl 1h", page.at_css("#review-example").text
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
    %w[index.html db.py server.py worker.py parcela.yaml].each do |name|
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

  test "shared and inline diagrams render as self-contained images with expandable source" do
    sources = %w[architecture how-it-works shared-machines].to_h do |slug|
      page = Nokogiri::HTML5(html(Docs.find(slug)))
      diagrams = page.css("figure.mermaid")
      assert_not_empty diagrams, slug
      assert_not page.at_css('img[src$=".mmd"], .lc-code-block figure.mermaid'), slug
      code = diagrams.map do |diagram|
        image = diagram.at_css("img")
        assert image["alt"].present?
        assert image["src"].start_with?("data:image/svg+xml;base64,")
        svg = image["src"].split(",", 2).last.unpack1("m0")
        assert Nokogiri::XML(svg, &:strict).at_css("svg")
        assert_not_includes svg, "@import"
        diagram.at_css("details pre").text.strip
      end
      [ slug, code ]
    end
    %w[ownership request sharing].each do |name|
      source = Rails.root.join("app/views/diagrams/#{name}.mmd").read.strip
      assert_includes sources["architecture"], source
      assert_includes sources["how-it-works"], source
    end
    %w[native-ownership native-private].each do |name|
      native = Rails.root.join("app/views/diagrams/#{name}.mmd").read.strip
      assert_includes sources["architecture"], native
    end
    assert_includes sources["shared-machines"].first, "flowchart"
  end

  test "diagram references must name a file directly in the diagrams folder" do
    %w[../diagrams/../other.mmd ../diagrams/subfolder/example.mmd /tmp/example.mmd].each do |path|
      error = assert_raises(RuntimeError) { ApplicationController.helpers.page_html(%(<p><img alt="Example" src="#{path}"></p>)) }
      assert_includes error.message, "../diagrams/request.mmd"
    end
  end

  test "how it works keeps its section links and lists hostnames in a table" do
    page = Nokogiri::HTML5(html(Docs.find("how-it-works")))
    %w[the-pieces names a-request sharing lifecycle].each { |id| assert page.at_css("h2##{id}"), id }
    assert_includes page.css("table td").map(&:text), "api-signup-shop.localhost"
    assert_not page.at_css("pre.diagram")
  end

  test "code blocks have copy buttons" do
    assert Nokogiri::HTML5(html(Docs.find("configuration"))).at_css(".lc-code-block [data-slot='copy'][data-lc-copy-source]")
  end
end
