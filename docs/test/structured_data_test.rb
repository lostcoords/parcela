require "test_helper"

class StructuredDataTest < ActionDispatch::IntegrationTest
  def graph(path)
    get path
    assert_response :success
    document = Nokogiri::HTML5(response.body)
    scripts = document.css('head script[type="application/ld+json"]')
    assert_equal 1, scripts.size
    data = JSON.parse(scripts.first.content)
    assert_equal "https://schema.org", data.fetch("@context")
    [ document, data.fetch("@graph").index_by { it.fetch("@type") } ]
  end

  test "the raw homepage identifies the project, publisher, and official CLI links" do
    document, nodes = graph("/")
    app = nodes.fetch("SoftwareApplication")
    website = nodes.fetch("WebSite")
    publisher = nodes.fetch("Organization")
    page = nodes.fetch("WebPage")
    assert_equal "Parcela", app.fetch("name")
    assert_equal page.fetch("mainEntity").fetch("@id"), app.fetch("@id")
    assert_equal website.fetch("@id"), page.fetch("isPartOf").fetch("@id")
    assert_equal publisher.fetch("@id"), website.fetch("publisher").fetch("@id")
    assert_equal publisher.fetch("@id"), app.fetch("publisher").fetch("@id")
    assert_includes document.at_css("footer").text, publisher.fetch("name")
    assert_includes document.at_css("main").text, "Parcela is an open-source CLI"
    assert_equal document.at_css('link[rel="canonical"]')["href"], app.fetch("url")
    assert_equal "Homebrew or the install script", document.at_css('.cta a[href="/docs/released#install-parcela"]').text
    assert_equal "Linux pilot guide", document.at_css('.cta a[href="/docs/installation"]').text
    links = document.css("a[href]").map { URI.join(app.fetch("url"), it["href"]).to_s }
    %w[installUrl downloadUrl license sameAs].each { assert_includes links, app.fetch(it) }
    %w[/about /contact /privacy].each { assert document.at_css("footer a[href='#{it}']") }
    assert_equal "/index.md", document.at_css('head link[rel="alternate"][type="text/markdown"]')["href"]
    uses = document.css('main use[href^="#brand-"]')
    assert_not_empty uses
    uses.map { it["href"] }.uniq.each { assert_equal 1, document.css(it).size }
  end

  test "each guide uses its canonical URL and the same software identity" do
    _, home = graph("/")
    document, guide = graph("/docs/cli")
    article = guide.fetch("TechArticle")
    assert_equal home.dig("SoftwareApplication", "softwareHelp", "@id"), article.fetch("@id")
    assert_equal home.dig("SoftwareApplication", "@id"), article.fetch("about").fetch("@id")
    assert_equal document.at_css('link[rel="canonical"]')["href"], article.fetch("url")
    assert_equal document.at_css('meta[name="description"]')["content"], article.fetch("description")
    assert_equal "/docs/cli.md", document.at_css('head link[rel="alternate"][type="text/markdown"]')["href"]
  end

  test "page descriptions cannot close the script element" do
    page = Docs.find("cli").with(description: "</script><script>more</script>")
    fragment = Nokogiri::HTML5.fragment(ApplicationController.helpers.structured_data(page))
    assert_equal 1, fragment.css("script").size
    graph = JSON.parse(fragment.at_css("script").content).fetch("@graph")
    assert_equal page.description, graph.find { it["@type"] == "TechArticle" }.fetch("description")
  end
end
