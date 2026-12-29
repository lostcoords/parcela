import { Controller } from "@hotwired/stimulus"
import { prefersReducedMotion } from "lostcoords/ui/helpers/viewport"

export default class extends Controller {
  static targets = ["blocks"]

  async connect() {
    if (prefersReducedMotion()) return

    const { default: Lenis } = await import("lenis")
    if (!this.element.isConnected || this.scroller || prefersReducedMotion()) return

    this.footer = document.querySelector("[data-parallax-footer]")
    this.scroller = new Lenis({
      autoRaf: true,
      lerp: 0.16,
      prevent: (element) => element.localName === "dialog",
      virtualScroll: () => !prefersReducedMotion(),
    })
    // Let keyboard navigation and fragment links interrupt a wheel gesture.
    window.addEventListener("keydown", this.interrupt)
    window.addEventListener("click", this.interrupt)
    this.scroller.on("scroll", this.parallax)
    this.parallax(this.scroller)
  }

  interrupt = () => {
    if (this.scroller.isScrolling === "smooth") this.scroller.reset()
  }

  parallax = ({ scroll, limit }) => {
    if (prefersReducedMotion()) return this.interrupt()

    const drift = Math.min(scroll * 0.13, 110)
    const rise = Math.min((limit - scroll) * 0.12, 60)
    this.blocksTarget.style.setProperty("--drift", `${drift}px`)
    this.footer?.style.setProperty("--parcela-offset", `${rise}px`)
  }

  disconnect() {
    window.removeEventListener("keydown", this.interrupt)
    window.removeEventListener("click", this.interrupt)
    this.scroller?.destroy()
    this.scroller = null
    this.blocksTarget.style.removeProperty("--drift")
    this.footer?.style.removeProperty("--parcela-offset")
  }
}
