import { Controller } from "@hotwired/stimulus"
import { prefersReducedMotion } from "lostcoords/ui/helpers/viewport"

// The hero's agent name: every 3 s the next one rolls up into place, and the box eases to
// its width. Without motion the first name stays.
export default class extends Controller {
  static targets = ["item"]

  connect() {
    this.current = Math.max(0, this.itemTargets.findIndex(item => item.dataset.state === "current"))
    this.resize = new ResizeObserver(() => this.measure())
    this.itemTargets.forEach((item) => this.resize.observe(item))
    this.measure()
    if (this.itemTargets.length > 1) this.timer = setInterval(() => this.advance(), 3000)
  }

  disconnect() {
    clearInterval(this.timer)
    this.resize.disconnect()
  }

  advance() {
    // Respect preference changes while the page is open.
    if (prefersReducedMotion()) return
    const count = this.itemTargets.length
    this.current = (this.current + 1) % count
    this.itemTargets.forEach((item, index) => {
      if (index === this.current) item.dataset.state = "current"
      else if (index === (this.current + count - 1) % count) item.dataset.state = "past"
      else delete item.dataset.state
    })
    this.measure()
  }

  measure() {
    const width = this.itemTargets[this.current]?.offsetWidth
    if (width) this.element.style.width = `${width}px`
  }
}
