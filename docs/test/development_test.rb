require "test_helper"

class DevelopmentTest < ActiveSupport::TestCase
  test "both builds serve approved hosts without enabling source edits" do
    preview("PARCELA_SHARE_HOSTS" => "shop.dev.example.org")
    preview("PARCELA_CANDIDATE_HOSTS" => "shop.dev.example.org")
  end

  test "even loopback previews keep the editor and detailed errors off" do
    preview("PARCELA_ENVIRONMENT_ID" => "workspace")
  end

  private

  def preview(values)
    # Boot development in a separate process so the test environment keeps its middleware.
    env = { "RAILS_ENV" => "development", "PARCELA_SHARE_HOSTS" => nil, "PARCELA_CANDIDATE_HOSTS" => nil,
            "PARCELA_ENVIRONMENT_ID" => nil }.merge(values)
    assert system(env, Rails.root.join("bin/rails").to_s, "runner", <<~'RUBY')
      abort "source editor loaded" if defined?(Tensaku)
      abort "detailed errors enabled" if Rails.application.config.consider_all_requests_local
      client = Rack::MockRequest.new(Rails.application)
      hosts = %w[shop-k4h7nv2q5z.localhost]
      hosts << "shop.dev.example.org" unless ENV["PARCELA_ENVIRONMENT_ID"]
      hosts.each do |host|
        response = client.get("/", "HTTP_HOST" => host)
        abort "#{host} returned #{response.status}" unless response.ok?
      end
      abort "unlisted host accepted" unless client.get("/", "HTTP_HOST" => "other.example.org").forbidden?
    RUBY
  end
end
