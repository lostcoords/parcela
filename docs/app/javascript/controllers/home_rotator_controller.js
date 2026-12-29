import { Controller } from "@hotwired/stimulus"
import { prefersReducedMotion } from "lostcoords/ui/helpers/viewport"

export default class extends Controller {
  static targets = ["item", "control"]

  connect() {
    this.index = this.itemTargets.findIndex(item => item.dataset.state === "current")
    this.controlTarget.hidden = false
    this.start()
  }

  disconnect() {
    clearInterval(this.timer)
  }

  toggle() {
    const paused = this.controlTarget.getAttribute("aria-pressed") !== "true"
    this.controlTarget.setAttribute("aria-pressed", String(paused))
    clearInterval(this.timer)
    if (!paused) this.start()
  }

  start() {
    this.timer = setInterval(() => this.advance(), 2800)
  }

  advance() {
    if (prefersReducedMotion() || document.hidden) return

    const items = this.itemTargets
    const previous = items[this.index]
    const nextIndex = (this.index + 1) % items.length
    items.forEach(item => {
      if (item === previous) item.dataset.state = "past"
      else if (item === items[nextIndex]) item.dataset.state = "current"
      else delete item.dataset.state
    })
    this.index = nextIndex
  }
}
