Rails.application.configure do
  shared_hosts = ENV.fetch("PARCELA_SHARE_HOSTS", "").split(",")
  config.enable_reloading = true
  config.eager_load = false
  config.consider_all_requests_local = shared_hosts.empty?
  config.action_controller.perform_caching = false
  config.cache_store = :null_store
  config.active_support.deprecation = :log

  # Rails allows .localhost by default. Kiln renders the search index at the canonical host.
  config.hosts << "parcela.run"
  config.hosts.concat(shared_hosts)
end
