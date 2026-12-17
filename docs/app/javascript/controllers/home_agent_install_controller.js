import { Controller } from "@hotwired/stimulus"

// Open the guide even if clipboard access failed. It includes the same prompt.
export default class extends Controller {
  static values = { guide: String }

  open() {
    window.location.assign(this.guideValue)
  }
}
