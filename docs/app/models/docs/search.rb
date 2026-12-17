# The documents behind the search dialog, served as /search.json. MiniSearch indexes them in
# the browser, so search works the same on the dev server and the static site. Each page is one
# document, and so is each of its h2 and h3 sections, with the text up to the next heading.
module Docs
  module Search
    GROUPS = { "Pages" => "document-text", "Sections" => "hashtag" }.freeze
    SKIPPED = "pre, svg, script, template".freeze

    Document = Data.define(:group, :title, :detail, :url, :text, :featured)

    def self.json
      JSON.generate(icons: GROUPS, documents: documents.map(&:to_h)) + "\n"
    end

    def self.documents
      pages = Docs.docs.to_h { [ it, article(it) ] }
      pages.map { page_document(*it) } + pages.flat_map { section_documents(*it) }
    end

    # Index the Markdown before the page helpers add code controls and render diagrams.
    # Inline code stays searchable so command names and flags are easy to find.
    def self.article(page)
      Nokogiri::HTML5.fragment(page.entry.html).tap { it.css(SKIPPED).remove }
    end

    def self.page_document(page, body)
      featured = Docs::GROUPS.first(2).flat_map(&:pages).include?(page)
      Document.new(group: "Pages", title: page.title, detail: page.description, url: page.path, text: body.css("p, li").map(&:text).join(" ").squish, featured:)
    end

    def self.section_documents(page, body)
      sections = []
      body.element_children.each do |node|
        if %w[h2 h3].include?(node.name) && node["id"]
          sections << { title: node.text.squish, url: "#{page.path}##{node["id"]}", text: +"" }
        elsif sections.any?
          sections.last[:text] << " " << node.text
        end
      end
      sections.map { Document.new(group: "Sections", title: it[:title], detail: page.title, url: it[:url], text: it[:text].squish, featured: false) }
    end
  end
end
