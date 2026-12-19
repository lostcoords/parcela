# A supervised Rails app in the offline browser guest. No database or assets.
require "action_controller/railtie"
require "puma"

class Fixture < Rails::Application
  config.root = Dir.pwd
  config.load_defaults 8.1
  config.enable_reloading = false
  config.eager_load = false
  config.hosts = [ENV.fetch("PARCELA_HOSTNAME")] + ENV.fetch("PARCELA_CANDIDATE_HOSTS", "").split(",")
  # Distinguish a denial by Rails' HostAuthorization middleware from a
  # pairing challenge at the private edge. No browser secret is echoed.
  config.host_authorization = { response_app: ->(_env) {
    [403, { "content-type" => "text/plain", "x-fixture-denial" => "rails-host" }, ["Host not configured"]]
  } }
  config.secret_key_base = SecureRandom.hex(64)
  config.session_store :cookie_store, key: "__Host-rails-session", secure: true, httponly: true
  config.logger = Logger.new($stderr, level: :warn)
end

Fixture.initialize!

class OrdersController < ActionController::Base
  protect_from_forgery with: :exception

  def new
    render inline: <<~ERB
      <%= form_with url: orders_path, local: true do |f| %>
        <%= f.text_field :title %>
        <%= f.submit "Save" %>
      <% end %>
    ERB
  end

  def create
    session[:order] = params.require(:title)
    redirect_to receipt_url, status: :see_other
  end

  def show
    render json: { order: session[:order], id: params[:id], url: request.original_url,
                   pid: Process.pid, uid: Process.uid, rails: Rails.version, puma: Puma::Const::PUMA_VERSION }
  end
end

class EventsController < ActionController::Base
  include ActionController::Live

  def index
    response.headers["Content-Type"] = "text/event-stream"
    response.headers["Last-Modified"] = Time.now.httpdate # Keep Rack::ETag from buffering.
    events = ActionController::Live::SSE.new(response.stream)
    1.step do |id|
      events.write({ pid: Process.pid, sequence: id }, id: id)
      sleep 0.1
    end
  rescue ActionController::Live::ClientDisconnected
    # The browser closes the stream when the test ends.
  ensure
    response.stream.close
  end
end

Fixture.routes.draw do
  get "/health", to: proc { [200, {}, ["ok"]] }
  root "orders#new"
  post "/orders", to: "orders#create", as: :orders
  get "/receipt", to: "orders#show", as: :receipt
  get "/api/:id", to: "orders#show"
  get "/events", to: "events#index"
end

server = Puma::Server.new(Fixture)
server.add_tcp_listener("127.0.0.1", Integer(ENV.fetch("PORT")))
server.run.join
