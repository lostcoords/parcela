require "test_helper"

class ReadingTest < ActionDispatch::IntegrationTest
  test "Markdown is an explicit preference, never the browser default" do
    [ "/", "/docs", "/about", "/docs/cli" ].each do |path|
      get path, headers: { "Accept" => "text/markdown, text/html;q=0.8" }
      assert_response :success
      assert_equal "text/markdown", response.media_type
      assert_includes response.headers["Vary"], "Accept"
      assert_nil response.headers["X-Robots-Tag"]
      body = response.body
      get path == "/" ? "/index.md" : "#{path}.md"
      assert_response :success
      assert_equal "noindex", response.headers["X-Robots-Tag"]
      assert_equal body, response.body
      assert_equal "text/markdown", response.media_type
    end
    [ "*/*", "text/markdown;q=0.1,*/*", "text/markdown;q=0", "text/html,text/markdown", "text/html,text/markdown;q=0.4" ].each do |accept|
      get "/", headers: { "Accept" => accept }
      assert_response :success
      assert_equal "text/html", response.media_type
      assert_includes response.headers["Vary"], "Accept"
    end
  end

  test "unknown documents preserve HTTP errors and provide recovery links" do
    %w[/docs/nothing /docs/about /docs/index /docs/docs.md /cli.md].each do |path|
      get path, headers: { "Accept" => "text/markdown" }
      assert_response :not_found
      assert_equal "text/markdown", response.media_type
      assert_includes response.body, "/llms.txt"
    end
    get "/api/docs/unknown"
    assert_response :not_found
    assert_equal "not_found", response.parsed_body.dig("error", "code")
  end
end
