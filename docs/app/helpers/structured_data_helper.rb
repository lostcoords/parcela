module StructuredDataHelper
  PAGE_TYPES = {
    "/" => "WebPage",
    "/docs" => "CollectionPage",
    "/about" => "AboutPage",
    "/contact" => "ContactPage",
    "/privacy" => "WebPage"
  }.freeze

  def structured_data(page)
    origin = Kiln.config.url
    url = "#{origin}#{page.path}"
    publisher = { "@id" => "#{origin}/#organization" }
    site = { "@id" => "#{origin}/#website" }
    software = { "@id" => "#{origin}/#parcela" }
    document = {
      "@type" => PAGE_TYPES.fetch(page.path, "TechArticle"),
      "@id" => "#{url}#page", url:, name: page_title(page), description: page.description,
      inLanguage: "en", isPartOf: site, publisher:, about: software
    }
    document[:headline] = page.title if document["@type"] == "TechArticle"

    graph = [
      publisher.merge("@type" => "Organization", name: "LOST COORDS", url: "https://github.com/lostcoords"),
      site.merge("@type" => "WebSite", name: "Parcela", url: "#{origin}/", publisher:, inLanguage: "en"),
      document
    ]
    if page == Docs::HOME
      document[:mainEntity] = software
      graph << software.merge(
        "@type" => "SoftwareApplication", name: "Parcela", url:, description: page.description,
        applicationCategory: "DeveloperApplication", operatingSystem: %w[macOS Linux],
        keywords: [ "local HTTPS", "Git worktrees", "jj workspaces", "coding agents" ],
        publisher:, sameAs: ApplicationHelper::REPOSITORY,
        license: "#{ApplicationHelper::REPOSITORY}/blob/main/LICENSE",
        image: "#{origin}#{asset_path("logo.png")}",
        installUrl: "#{origin}/docs/getting-started", downloadUrl: "#{ApplicationHelper::REPOSITORY}/releases",
        softwareHelp: { "@id" => "#{origin}/docs/cli#page" }
      )
    end

    json = JSON.generate("@context" => "https://schema.org", "@graph" => graph)
    tag.script(ERB::Util.json_escape(json).html_safe, type: "application/ld+json")
  end
end
