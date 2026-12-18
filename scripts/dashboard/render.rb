# Writes the dashboard's pages from lostcoords-ui components. Runs through docs/, the only Rails app
# here; the Parcela binary serves the results and needs no Ruby. scripts/build-dashboard runs it.
root = File.expand_path("../..", __dir__)
output = ENV.fetch("DASHBOARD_OUT", "#{root}/src/proxy/dashboard")
{
  "page" => [ "index.html", "app.js" ],
  "logs" => [ "logs.html", "logs.js" ],
  "worktree" => [ "worktree.html", "worktree.js" ],
  "login" => [ "login.html", "_parcela/login.js" ]
}.each do |source, (file, script)|
  # The sign-in page is served at both dashboard and app origins.
  login = source == "login"
  body = ApplicationController.render(inline: File.read("#{root}/scripts/dashboard/#{source}.html.erb"), layout: false)
  File.write("#{output}/#{file}", <<~HTML)
    <!doctype html>
    <html lang="en" data-theme="system">
    <head>
    <meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <title>#{login ? "Sign in to Parcela" : "Parcela"}</title>
    <link rel="icon" href="#{login ? "/_parcela/badge.png" : "/icon.png"}">
    #{'<script src="/theme.js"></script>' unless login}
    <link rel="stylesheet" href="#{login ? "/_parcela/login.css" : "/ui.css"}">
    <script src="/#{script}" defer></script>
    </head>
    <body class="bg-background text-foreground">
    #{body.strip}
    </body>
    </html>
  HTML
end

# Keep the binary small. Build the kit's component subset separately from the docs site.
require "lostcoords/ui/stylesheets"
helpers = Dir.glob("#{__dir__}/*.html.erb").flat_map { |path| File.read(path).scan(/\blc_\w+/) }
Lostcoords::Ui::Stylesheets.write("#{root}/target/dashboard", helpers.uniq)
