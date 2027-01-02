ENV["BUNDLE_GEMFILE"] ||= File.expand_path("../Gemfile", __dir__)
require "bundler/setup"

require "rails"
require "action_controller/railtie"
require "action_view/railtie"

Bundler.require(*Rails.groups)
# Another login can open a loopback URL. A candidate host can also become
# reachable after startup. Keep the source editor off supervised previews.
module Preview
  HOSTS = ENV.fetch("PARCELA_CANDIDATE_HOSTS", "").split(",").uniq.freeze
  SUPERVISED = HOSTS.any? || !ENV["PARCELA_ENVIRONMENT_ID"].to_s.empty?
end

require "tensaku" if Rails.env.development? && !Preview::SUPERVISED

require "kiln/content"
require_relative "../lib/downloads"

module Site
  class Application < Rails::Application
    config.load_defaults 8.1
    config.enable_reloading = Rails.env.development?
    config.eager_load = Rails.env.production?
    config.consider_all_requests_local = Rails.env.test? || (Rails.env.development? && !Preview::SUPERVISED)
    config.action_controller.perform_caching = Rails.env.production?
    config.log_level = :warn if Rails.env.production?
    config.hosts.clear if Rails.env.test?

    if Rails.env.development?
      config.cache_store = :null_store
      config.active_support.deprecation = :log

      # Rails allows .localhost by default. Kiln renders search at the canonical host.
      config.hosts << "parcela.run"
      config.hosts.concat(Preview::HOSTS)
    end

    config.middleware.insert_before 0, Downloads

    config.lostcoords_ui.allow = {
      "views:app/assets/stylesheets/home.css:restyle:.underlined[data-lc-in-view]::after" =>
        "The pen stroke is the site's own element. It reads the in-view marker to draw itself."
    }
  end
end
