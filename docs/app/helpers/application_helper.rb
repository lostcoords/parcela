require "open3"

module ApplicationHelper
  REPOSITORY = "https://github.com/lostcoords/parcela".freeze

  # The page's <head> metadata: description, canonical URL and the social card.
  def page_meta(page)
    meta = page.meta
    url = "#{Kiln.config.url}#{page.path}"
    image = "#{Kiln.config.url}#{page.card}"
    title = page_title(page)
    alt = "Parcela: #{meta[:title]}"
    safe_join([
      tag.meta(name: "description", content: meta[:description]),
      tag.link(rel: "canonical", href: url),
      tag.meta(property: "og:type", content: page == Docs::HOME ? "website" : "article"),
      tag.meta(property: "og:site_name", content: "Parcela"),
      tag.meta(property: "og:url", content: url),
      tag.meta(property: "og:title", content: title),
      tag.meta(property: "og:description", content: meta[:description]),
      tag.meta(property: "og:image", content: image),
      tag.meta(property: "og:image:type", content: "image/png"),
      tag.meta(property: "og:image:width", content: "1200"),
      tag.meta(property: "og:image:height", content: "630"),
      tag.meta(property: "og:image:alt", content: alt),
      tag.meta(name: "twitter:card", content: "summary_large_image"),
      tag.meta(name: "twitter:title", content: title),
      tag.meta(name: "twitter:description", content: meta[:description]),
      tag.meta(name: "twitter:image", content: image),
      tag.meta(name: "twitter:image:alt", content: alt)
    ], "\n")
  end

  def page_title(page)
    return "Parcela: #{page.title}" if page == Docs::HOME

    title = page.meta[:title]
    title.match?(/\bParcela\b/) ? title : "#{title} | Parcela"
  end

  # The page's HTML with each code block in lc_code_block, for its copy button, and tool names
  # marked.
  # Links to parcela.run in files read on GitHub (CONTRIBUTING.md) stay on the site being viewed.
  def page_html(html)
    fragment = Brands.mark!(Nokogiri::HTML5.fragment(html))
    render_diagrams(fragment)
    # Use Kiln's IDs so permalinks, the page outline and search stay in sync.
    fragment.css("h1[id], h2[id], h3[id], h4[id], h5[id], h6[id]").each do |heading|
      next if heading["id"].blank?

      heading["data-lc-anchor-target"] = ""
      next if heading.at_css("a")

      link = fragment.document.create_element("a", href: "##{heading['id']}", class: "heading-link")
      link.add_child(heading.children)
      heading.add_child(link)
    end
    fragment.css(%(a[href^="#{Kiln.config.url}/"])).each { it["href"] = it["href"].delete_prefix(Kiln.config.url) }
    fragment.css("pre.highlight").each_with_index do |pre, index|
      code = pre.at_css("code")
      block = lc_code_block(code.text, id: "code-#{index + 1}", language: pre["data-language"].presence, max_lines: nil, class: "highlight") { code.inner_html.html_safe }
      pre.replace(block.to_s)
    end
    fragment.to_html.html_safe
  end

  private

  def render_diagrams(fragment)
    # A standalone Markdown image can refer to a shared diagram. Limit reads to
    # simple filenames in this directory, including when rendering external Markdown.
    blocks = fragment.css('pre[data-language="mermaid"], img[src$=".mmd"]').map do |node|
      if node.name == "img"
        file = node["src"][/\A\.\.\/diagrams\/([a-z0-9-]+\.mmd)\z/, 1]
        parent = node.parent
        unless file && parent.name == "p" && parent.children.size == 1 && node["alt"].present?
          raise "Use a standalone image with alt text and a path like ../diagrams/request.mmd"
        end
        [ parent, node["alt"], Rails.root.join("app/views/diagrams", file).read ]
      else
        [ node, node.at_xpath("preceding::h2[1]")&.text || "Diagram", node.text ]
      end
    end
    return if blocks.empty?

    output, error, status = Open3.capture3("node", Rails.root.join("mermaid.mjs").to_s,
      stdin_data: JSON.generate(blocks.map(&:last)))
    raise "Mermaid rendering failed: #{error}" unless status.success?

    images = JSON.parse(output)
    blocks.each_with_index do |(block, title, code), index|
      image = images.fetch(index)
      # The column can be narrow even on a large screen with both sidebars
      # open. The figure chooses one layout based on available inline space.
      picture = tag.div(class: "diagram-art") do
        wide = tag.img(src: image.fetch("src"), alt: title)
        if image["narrow"]
          safe_join([ wide, tag.img(src: image["narrow"], alt: title) ])
        else
          wide
        end
      end
      source = lc_collapsible(title: "Mermaid source", variant: :plain) { tag.pre(code) }
      caption = tag.figcaption(title, aria: { hidden: true })
      block.replace(tag.figure(safe_join([ picture, caption, source ]), class: "mermaid").to_s)
    end
  end
end
