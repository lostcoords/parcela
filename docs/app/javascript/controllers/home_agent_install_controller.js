import { Controller } from "@hotwired/stimulus"

// If clipboard access fails, open the guide so the user can select the same prompt.
export default class extends Controller {
  static values = { guide: String }

  open() {
    window.location.assign(this.guideValue)
  }
}
