require "test_helper"

class DevelopmentTest < ActiveSupport::TestCase
  test "the shared development server accepts the routed hosts without loading the editor" do
    # Boot development in a separate process so the test environment keeps its middleware.
    env = { "RAILS_ENV" => "development", "PARCELA_SHARE_HOSTS" => "shop.dev.example.org" }
    assert system(env, Rails.root.join("bin/rails").to_s, "runner", <<~'RUBY')
      abort "source editor loaded" if defined?(Tensaku)
      abort "detailed errors enabled" if Rails.application.config.consider_all_requests_local
      client = Rack::MockRequest.new(Rails.application)
      %w[shop.localhost shop.dev.example.org].each do |host|
        response = client.get("/", "HTTP_HOST" => host)
        abort "#{host} returned #{response.status}" unless response.ok?
      end
      abort "unlisted host accepted" unless client.get("/", "HTTP_HOST" => "other.example.org").forbidden?
    RUBY
  end
end
