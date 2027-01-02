import { Controller } from "@hotwired/stimulus"
import { prefersReducedMotion } from "lostcoords/ui/helpers/viewport"

export default class extends Controller {
  static targets = ["item"]

  connect() {
    this.index = this.itemTargets.findIndex(item => item.dataset.state === "current")
    this.timer = setInterval(() => this.advance(), 2800)
  }

  disconnect() {
    clearInterval(this.timer)
  }

  advance() {
    // Pointing at the title holds the current name.
    if (prefersReducedMotion() || document.hidden || this.element.matches(":hover")) return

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
