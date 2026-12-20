Kiln.configure do |config|
  config.output = Rails.root.join("../target/docs").to_s
  config.url = "https://parcela.run"
  config.not_found = "/404"
  # Development and the static build use the same committed schemas.
  config.files = Downloads::ROOT.to_h { |url, source| [ url.delete_prefix("/"), "../#{source}" ] }
end

Kiln.pages do
  skip :lostcoords_ui_emoji_catalog, reason: "The static site has no emoji picker."
  params :download, -> { Downloads::FILES.keys.map { { name: it } } }
  guides = -> { Docs.docs.excluding(Docs.find("docs")).map { { slug: it.slug } } }
  params :page, guides
  params :doc_markdown, guides
  params :top_markdown, -> { [ Docs::HOME, Docs.find("docs"), *Docs::INFO ].map { { slug: it.slug } } }
  params :api_doc, -> { Docs::PAGES.map { { slug: it.slug } } }
end
