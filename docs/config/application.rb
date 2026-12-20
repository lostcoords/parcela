require_relative "boot"

require "rails"
require "active_model/railtie"
require "action_controller/railtie"
require "action_view/railtie"

Bundler.require(*Rails.groups)
# Another login can open a loopback URL. A candidate host can also become
# reachable after startup. Keep the source editor off supervised previews.
module Preview
  HOSTS = %w[PARCELA_SHARE_HOSTS PARCELA_CANDIDATE_HOSTS].flat_map { |key| ENV.fetch(key, "").split(",") }.uniq.freeze
  SUPERVISED = HOSTS.any? || !ENV["PARCELA_ENVIRONMENT_ID"].to_s.empty?
end

require "tensaku" if Rails.env.development? && !Preview::SUPERVISED

require "kiln/content"
require_relative "../lib/downloads"

module Site
  class Application < Rails::Application
    config.load_defaults Rails::VERSION::STRING.to_f
    config.autoload_lib(ignore: %w[assets tasks])
    config.middleware.insert_before 0, Downloads
  end
end
