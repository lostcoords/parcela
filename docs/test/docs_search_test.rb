require "test_helper"
require "tempfile"

class DocsSearchTest < ActiveSupport::TestCase
  test "search and the outline agree on formatted headings and skip sample code" do
    Tempfile.create([ "search", ".md" ]) do |file|
      file.write(<<~MARKDOWN)
        ## Run **`up` & check**

        See [**parcela `doctor`**](/docs/cli).

        ```sh
        echo hidden-example
        ```

        ### Stop

        Run `parcela down`.
      MARKDOWN
      file.flush

      page = Docs::Page.new("example", "Example", "Test page", file.path)
      body = Docs::Search.article(page)
      sections = Docs::Search.section_documents(page, body)
      headings = page.entry.headings

      assert_equal [ "Run up & check", "Stop" ], headings.map(&:text)
      assert_equal headings.map(&:text), sections.map(&:title)
      assert_equal headings.map { "#{page.path}##{it.id}" }, sections.map(&:url)
      assert_equal [ "See parcela doctor.", "Run parcela down." ], sections.map(&:text)
    end
  end
end
