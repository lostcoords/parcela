import { Controller } from "@hotwired/stimulus"

const STARTUP = 1100

// Starts and stops the example checkouts the way the dashboard does.
export default class extends Controller {
  static targets = ["checkout", "ready", "stopped", "status"]

  timers = new Map()

  disconnect() {
    this.timers.forEach(clearTimeout)
    this.timers.clear()
  }

  toggle({ currentTarget }) {
    const checkout = currentTarget.closest("[data-state]")
    clearTimeout(this.timers.get(checkout))
    if (checkout.dataset.state !== "stopped") return this.show(checkout, "stopped")

    this.show(checkout, "starting")
    this.timers.set(checkout, setTimeout(() => this.show(checkout, "ready"), STARTUP))
  }

  show(checkout, state) {
    const { name } = checkout.dataset
    checkout.dataset.state = state
    checkout.querySelector("button").setAttribute("aria-label", `${state === "stopped" ? "Start" : "Stop"} ${name}`)
    this.statusTarget.textContent = `${name} is ${state}`
    this.readyTarget.textContent = this.count("ready")
    this.stoppedTarget.textContent = this.count("stopped")
  }

  count(state) {
    return this.checkoutTargets.filter(checkout => checkout.dataset.state === state).length
  }
}
