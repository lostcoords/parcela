Rails.application.routes.draw do
  root "pages#show", slug: "index"
  %w[about contact privacy].each { |slug| get slug, to: "pages#show", slug:, format: false }

  get "llms.txt", to: "pages#guide", format: false
  get ":slug.md", to: "pages#markdown", as: :top_markdown, format: false
  get "docs/:slug.md", to: "pages#markdown", as: :doc_markdown, format: false
  get "api/docs", to: "pages#catalog"
  get "api/docs/:slug", to: "pages#document", as: :api_doc

  get "docs/", to: "pages#show", slug: "docs", as: :docs_index
  get "docs/:slug/", to: "pages#show", as: :page

  get "search", to: "search#show", format: :json
  # Titles and descriptions for the social cards, which `bin/cards` draws after the build.
  get "cards", to: "search#cards", format: :json
  get "robots", to: "search#robots", format: :text
  get "404", to: "pages#not_found"
  # Files served as downloads; see lib/downloads.rb.
  get "assets/:name", to: Downloads.new, constraints: { name: Regexp.union(Downloads::FILES.keys) }, format: false, as: :download
end
