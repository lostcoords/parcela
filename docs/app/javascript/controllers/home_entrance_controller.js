import { Controller } from "@hotwired/stimulus"
import { prefersReducedMotion } from "lostcoords/ui/helpers/viewport"

// Arm only when motion is allowed. Without JavaScript everything stays visible.
export default class extends Controller {
  static values = { threshold: { type: Number, default: 0 }, margin: { type: String, default: "0px 0px -20% 0px" } }

  connect() {
    if (prefersReducedMotion() || this.element.hasAttribute("data-lc-in-view")) return
    this.element.classList.add("armed")
    this.element.addEventListener("lc-in-view:enter", this.play)
    Object.assign(this.element.dataset, {
      lcInViewThreshold: this.thresholdValue,
      lcInViewMargin: this.marginValue,
      lcInViewOnce: "",
      lcInViewWatch: "",
    })
  }

  play = ({ target }) => {
    // The pen mark inside a comparison has its own entrance, whose event bubbles.
    if (target !== this.element) return
    if (prefersReducedMotion()) target.classList.remove("armed")
    else target.classList.add("playing")
  }

  disconnect() {
    this.element.removeEventListener("lc-in-view:enter", this.play)
    delete this.element.dataset.lcInViewWatch
  }
}
