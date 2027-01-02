import { Controller } from "@hotwired/stimulus"
import { prefersReducedMotion } from "lostcoords/ui/helpers/viewport"

const STEPS = 3
const clamp = value => Math.min(Math.max(value, 0), 1)

// Scrolling tells each scene: CSS reads --progress to build the drawing and data-step to mark the
// step it shows. Without a progress value every scene is complete.
export default class extends Controller {
  static targets = ["scene"]

  connect() {
    this.shown = []
    window.addEventListener("scroll", this.schedule, { passive: true })
    window.addEventListener("resize", this.schedule)
    this.update()
  }

  disconnect() {
    window.removeEventListener("scroll", this.schedule)
    window.removeEventListener("resize", this.schedule)
    cancelAnimationFrame(this.frame)
    clearTimeout(this.rest)
    this.frame = null
  }

  schedule = () => {
    this.hold()
    this.frame ||= requestAnimationFrame(this.update)
  }

  // The drawings' dots repaint the whole scene, so they wait until the page stops.
  hold() {
    this.element.dataset.scrolling = ""
    clearTimeout(this.rest)
    this.rest = setTimeout(() => delete this.element.dataset.scrolling, 140)
  }

  update = () => {
    this.frame = null
    const still = prefersReducedMotion()
    const progress = this.sceneTargets.map(scene => still ? null : this.progress(scene).toFixed(3))
    this.sceneTargets.forEach((scene, index) => {
      if (this.shown[index] === progress[index]) return
      this.shown[index] = progress[index]
      const drawing = this.drawing(scene)
      if (still) {
        drawing.style.removeProperty("--progress")
        delete scene.dataset.step
        return
      }
      drawing.style.setProperty("--progress", progress[index])
      const step = String(Math.min(Math.floor(progress[index] * STEPS) + 1, STEPS))
      if (scene.dataset.step !== step) scene.dataset.step = step
    })
  }

  drawing(scene) {
    return scene.querySelector(".parcel-scene")
  }

  progress(scene) {
    const { top, height } = scene.getBoundingClientRect()
    const pinned = height - innerHeight
    if (pinned > innerHeight * 0.5) return clamp(-top / (pinned * 0.94))

    // Too small to pin: play while the drawing crosses the screen.
    const drawing = this.drawing(scene).getBoundingClientRect()
    return clamp((innerHeight * 0.9 - drawing.top) / (drawing.height * 0.5 + innerHeight * 0.4))
  }
}
