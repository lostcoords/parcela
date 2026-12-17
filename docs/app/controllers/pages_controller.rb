class PagesController < ApplicationController
  def show
    @page = Docs.find(params[:slug])
    response.headers["Vary"] = "Accept"
    return not_found unless @page && request.path.chomp("/") == @page.path.chomp("/")
    return send_markdown if wants_markdown?

    self.formats = [ :html ]
    return render "home/show" if @page == Docs::HOME
    @entry = @page.entry
  end

  def markdown
    @page = Docs.find(params[:slug])
    return not_found unless @page && request.path == @page.markdown_path
    send_markdown
  end

  def guide
    render plain: Docs.guide
  end

  def catalog
    render json: { pages: Docs::PAGES.map(&:catalog_entry) }
  end

  def document
    page = Docs.find(params[:slug])
    if page
      render json: page.catalog_entry.merge(markdown: page.markdown)
    else
      error = { code: "not_found", message: "Documentation page not found. List pages at /api/docs." }
      render json: { error: }, status: :not_found
    end
  end

  def not_found
    @page = nil
    response.headers["Vary"] = "Accept"
    if request.path.end_with?(".md") || wants_markdown?
      return render plain: "# Page not found\n\nSee the [documentation index](#{Kiln.config.url}/llms.txt).\n",
        content_type: "text/markdown", status: :not_found
    end
    render "pages/not_found", formats: [ :html ], status: :not_found
  end

  private

  def send_markdown
    response.headers["X-Robots-Tag"] = "noindex" if request.path.end_with?(".md")
    render plain: @page.markdown, content_type: "text/markdown"
  end

  def wants_markdown?
    types = Rack::Utils.q_values(request.get_header("HTTP_ACCEPT").to_s.downcase).to_h
    markdown = types.fetch("text/markdown", 0)
    return false unless markdown.positive? && markdown <= 1
    return markdown > types["text/html"] if types.key?("text/html")

    markdown >= types.fetch("text/*", types.fetch("*/*", 0))
  end
end
