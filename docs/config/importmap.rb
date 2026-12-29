pin "application"
pin "@hotwired/stimulus", to: "stimulus.min.js"
pin "@hotwired/stimulus-loading", to: "stimulus-loading.js"
pin "minisearch", preload: false
pin "lenis", preload: false
pin_all_from "app/javascript/controllers", under: "controllers", preload: false
