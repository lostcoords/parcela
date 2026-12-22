# Run from a disposable checkout. The generated sources and the Rails cache
# share a private temporary root. The parent supplies a distinct site marker.
require "action_controller/railtie"
require "propshaft"
require "importmap-rails"
require "turbo-rails"
require "puma"
require "tmpdir"

SITE = ENV.fetch("PARCELA_TEST_SITE", ENV.fetch("PARCELA_HOSTNAME", "rails-a.localhost"))
SIZES = [16, 64].freeze
ROOT = Pathname.new(Dir.mktmpdir("rails-latency-", Dir.pwd))
at_exit { FileUtils.remove_entry(ROOT) if ROOT.exist? }

scripts = ROOT.join("app/javascript")
styles = ROOT.join("app/assets/stylesheets")
scripts.mkpath
styles.mkpath
styles.join("application.css").write("body { font-family: system-ui; }")
1.upto(SIZES.max) do |n|
  scripts.join("module-#{n}.js").write("export default #{[SITE, n].to_json};\n")
end

class LatencyApp < Rails::Application
  config.root = ROOT
  config.load_defaults 8.1
  config.eager_load = false
  config.hosts = ["127.0.0.1", ENV.fetch("PARCELA_HOSTNAME", ".localhost")]
  config.secret_key_base = SecureRandom.hex(64)
  config.log_level = :warn
  config.logger = Logger.new($stderr, level: :warn)
end

MAPS = SIZES.to_h do |count|
  map = Importmap::Map.new
  map.pin("@hotwired/turbo-rails", to: "turbo.min.js")
  map.pin("application", to: "application-#{count}.js")
  imports = (1..count).map do |n|
    map.pin("module-#{n}")
    %(import asset#{n} from "module-#{n}";)
  end
  scripts.join("application-#{count}.js").write(<<~JS)
    import "@hotwired/turbo-rails";
    #{imports.join("\n")}
    const modules = [#{(1..count).map { |n| "asset#{n}" }.join(", ")}];
    if (!modules.every(([site, n], i) => site === document.body.dataset.site && n === i + 1)) {
      throw new Error("Unexpected Rails asset");
    }
    window.importedAssets = modules.length;
    document.documentElement.dataset.ready = "true";
  JS
  [count, map]
end

LatencyApp.initialize!

class PagesController < ActionController::Base
  def show
    @count = params[:assets] == "16" ? 16 : 64
    @home = request.path == "/"
    render inline: <<~ERB
      <!doctype html>
      <html>
        <head>
          <title>Rails asset fixture</title>
          <link rel="icon" href="data:,">
          <meta name="turbo-prefetch" content="false">
          <meta name="turbo-cache-control" content="no-cache">
          <%= stylesheet_link_tag "application", "data-turbo-track": "reload" %>
          <script>
            window.turboLoads = 0;
            document.addEventListener("turbo:load", () => {
              window.turboLoads++;
              if (window.importedAssets) document.documentElement.dataset.ready = "true";
            });
          </script>
          <%= javascript_importmap_tags(importmap: MAPS.fetch(@count)) %>
        </head>
        <body data-site="<%= SITE %>" data-page="<%= @home ? "home" : "next" %>">
          <main id="content">
            <a id="navigate" href="<%= @home ? "/next" : "/" %>?assets=<%= @count %>">Navigate</a>
          </main>
        </body>
      </html>
    ERB
  end
end

LatencyApp.routes.draw do
  root "pages#show"
  get "/next", to: "pages#show"
  get "/up", to: proc { [200, { "content-type" => "text/plain" }, [SITE]] }
end

# The paired check sends 50 warmups and 1,000 probes per connection.
# Puma 8 otherwise closes the direct connection after 999 requests.
server = Puma::Server.new(LatencyApp, nil, max_keep_alive: 2048)
server.add_tcp_listener("127.0.0.1", Integer(ENV.fetch("PORT", "0")))
$stdout.sync = true
puts server.connected_ports.fetch(0)
server.run.join

