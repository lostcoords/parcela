import { Controller } from "@hotwired/stimulus"
import { prefersReducedMotion } from "lostcoords/ui/helpers/viewport"

const BLOCKS = ".section-head > *, .bento > .tile"

export default class extends Controller {
  connect() {
    if (prefersReducedMotion()) return
    this.element.addEventListener("lc-in-view:enter", this.reveal)
    for (const element of this.element.querySelectorAll(BLOCKS)) {
      if (element.hasAttribute("data-lc-in-view")) continue
      // Stagger siblings that enter together.
      const index = [...element.parentElement.children].filter((child) => child.matches(BLOCKS)).indexOf(element)
      element.style.setProperty("--reveal-delay", `${Math.min(index, 3) * 60}ms`)
      element.classList.add("reveal")
      Object.assign(element.dataset, {
        lcInViewMargin: "0px 0px -8% 0px",
        lcInViewOnce: "",
        lcInViewWatch: "",
      })
    }
  }

  reveal({ target }) {
    if (target.matches(BLOCKS)) target.classList.add("revealed")
  }

  disconnect() {
    this.element.removeEventListener("lc-in-view:enter", this.reveal)
    for (const element of this.element.querySelectorAll(BLOCKS)) delete element.dataset.lcInViewWatch
  }
}
