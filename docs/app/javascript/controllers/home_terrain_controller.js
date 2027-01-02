import { Controller } from "@hotwired/stimulus"
import { prefersReducedMotion } from "lostcoords/ui/helpers/viewport"

const FRAME = 1000 / 30
const REST = 140
const GRID = 5.5
const ROW = GRID * 0.866
const PLOT = 86
const VERTEX = `
attribute vec4 dot;
uniform vec2 size;
uniform vec2 pointer;
uniform float scale, time;
varying float radius;
void main() {
  vec2 at = dot.xy;
  float swell = time > 0.0 ? 0.2 * sin(at.x * 0.014 + at.y * 0.026 - time * 1.6) + 0.14 * sin(dot.w * 6.283 + time * 0.9) : 0.0;
  float near = max(0.0, 1.0 - distance(at, pointer) / 150.0);
  radius = (dot.z * (1.0 + swell) + 1.5 * near * near) * scale;
  gl_PointSize = ceil(radius * 2.0) + 2.0;
  gl_Position = vec4(at.x / size.x * 2.0 - 1.0, 1.0 - at.y / size.y * 2.0, 0.0, 1.0);
}`
const FRAGMENT = `
precision mediump float;
uniform vec3 ink;
varying float radius;
void main() {
  vec2 from = (gl_PointCoord - 0.5) * (ceil(radius * 2.0) + 2.0);
  float cover = clamp(radius + 0.5 - length(from), 0.0, 1.0);
  gl_FragColor = vec4(ink, 1.0) * cover;
}`

const clamp = value => Math.min(Math.max(value, 0), 1)
// The same land on every visit.
const random = (a, b) => {
  const value = Math.sin(a * 127.1 + b * 311.7 + 7.3) * 43758.5453
  return value - Math.floor(value)
}

// Prints halftone dots behind a section: land divided into raised plots ("land"), or a light screen
// behind the words ("field"). The dots are laid out once per size and the GPU moves them. They hold
// still while the page scrolls, because redrawing a canvas this large costs whole frames.
export default class extends Controller {
  static values = { kind: { type: String, default: "land" } }

  connect() {
    this.gl = this.element.getContext("webgl", { premultipliedAlpha: true, antialias: false, powerPreference: "low-power" })
    if (!this.gl) return
    this.pointer = [-1e4, -1e4]
    this.clock = 1
    this.scrolled = -REST
    this.resizer = new ResizeObserver(() => this.layOut())
    this.resizer.observe(this.element)
    this.element.addEventListener("webglcontextrestored", this.restore)
    window.addEventListener("pointermove", this.point, { passive: true })
    window.addEventListener("scroll", this.hold, { passive: true })
    this.restore()
    this.enter()
  }

  disconnect() {
    if (!this.gl) return
    this.resizer.disconnect()
    this.element.removeEventListener("webglcontextrestored", this.restore)
    window.removeEventListener("pointermove", this.point)
    window.removeEventListener("scroll", this.hold)
    cancelAnimationFrame(this.frame)
    this.frame = null
  }

  point = ({ clientX, clientY, pointerType }) => {
    if (pointerType === "mouse") this.pointer = [clientX, clientY]
  }

  hold = () => {
    this.scrolled = performance.now()
  }

  restore = () => {
    const { gl } = this
    const program = gl.createProgram()
    for (const [type, source] of [[gl.VERTEX_SHADER, VERTEX], [gl.FRAGMENT_SHADER, FRAGMENT]]) {
      const shader = gl.createShader(type)
      gl.shaderSource(shader, source)
      gl.compileShader(shader)
      gl.attachShader(program, shader)
    }
    gl.linkProgram(program)
    gl.useProgram(program)
    this.uniforms = Object.fromEntries(["size", "pointer", "scale", "time", "ink"]
      .map(name => [name, gl.getUniformLocation(program, name)]))
    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer())
    const dot = gl.getAttribLocation(program, "dot")
    gl.enableVertexAttribArray(dot)
    gl.vertexAttribPointer(dot, 4, gl.FLOAT, false, 0, 0)
    gl.enable(gl.BLEND)
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA)
    this.layOut()
  }

  layOut() {
    const { gl, element, uniforms } = this
    const width = element.clientWidth, height = element.clientHeight
    if (!width || !height || gl.isContextLost()) return
    this.height = height
    const scale = Math.min(devicePixelRatio, 1.5)
    element.width = width * scale
    element.height = height * scale
    gl.viewport(0, 0, element.width, element.height)
    gl.uniform2f(uniforms.size, width, height)
    gl.uniform1f(uniforms.scale, scale)
    gl.uniform3fv(uniforms.ink, getComputedStyle(element).color.match(/[\d.]+/g).slice(0, 3).map(part => part / 255))
    const dots = this.kindValue === "land" ? this.land(width, height) : this.field(width, height)
    this.count = dots.length / 4
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(dots), gl.STATIC_DRAW)
    this.draw(performance.now())
  }

  enter() {
    if (this.gl) this.frame ||= requestAnimationFrame(this.play)
  }

  play = now => {
    this.frame = null
    if (!this.element.hasAttribute("data-lc-in-view")) return
    if (!prefersReducedMotion()) this.frame = requestAnimationFrame(this.play)
    const moving = now - this.scrolled < REST
    if (!this.frame || (!moving && now - this.drawn >= FRAME - 4)) this.draw(now)
  }

  draw(now) {
    // Time stops with the dots, so they pick up where they paused.
    this.clock += Math.min(now - (this.drawn ?? now), FRAME * 2)
    this.drawn = now
    const { gl, uniforms, pointer } = this
    const still = prefersReducedMotion()
    const { left, top } = this.element.getBoundingClientRect()
    gl.uniform1f(uniforms.time, still ? 0 : this.clock / 1000)
    gl.uniform2f(uniforms.pointer, still ? -1e4 : pointer[0] - left, pointer[1] - top)
    gl.clear(gl.COLOR_BUFFER_BIT)
    gl.drawArrays(gl.POINTS, 0, this.count)
  }

  // Every dot on a staggered grid as x, y, radius and phase, where `shade` gives it any ink.
  screen(width, height, shade) {
    const dots = []
    for (let column = 0, x = 0; x <= width; column++, x = column * GRID / 2) {
      for (let y = column % 2 ? ROW : 0; y < height; y += ROW * 2) {
        const [radius, phase] = shade(x, y)
        if (radius >= 0.12) dots.push(x, y, radius, phase)
      }
    }
    return dots
  }

  area(selector) {
    const canvas = this.element.getBoundingClientRect()
    const { left, right, top, bottom } = this.element.parentElement.querySelector(selector).getBoundingClientRect()
    return { left: left - canvas.left, right: right - canvas.left, top: top - canvas.top, bottom: bottom - canvas.top }
  }

  land(width, height) {
    const cover = this.area(".dash")
    const caption = this.area("figcaption").top
    const map = this.survey(width, height)
    return this.screen(width, height, (x, y) => {
      if (x > cover.left + 2 && x < cover.right - 2 && y > cover.top + 16 && y < cover.bottom - 64) return [0, 0]
      const at = (Math.floor(y) * map.width + Math.min(Math.floor(x), width - 1)) * 4
      const fade = clamp((caption - 50 - y) / 130)
      return [map.data[at] / 255 * 2.75 * fade, map.data[at + 1] / 255]
    })
  }

  // Draws the plots back to front as flat tones to sample: ink in red, each plot's phase in green.
  survey(width, height) {
    const map = new OffscreenCanvas(width, height).getContext("2d", { willReadFrequently: true })
    map.fillRect(0, 0, width, height)
    const unit = width < 700 ? PLOT * 0.7 : PLOT
    const project = (x, y, z) => [width / 2 + (x - y) * 0.866 * unit, (x + y) * 0.5 * unit - z * unit]
    const face = (tone, phase, corners) => {
      map.fillStyle = `rgb(${Math.round(tone * 255)} ${Math.round(phase * 255)} 0)`
      map.beginPath()
      corners.forEach(corner => map.lineTo(...project(...corner)))
      map.closePath()
      map.fill()
    }
    const plot = (x, y, wide, deep) => {
      const [, middle] = project(x + wide / 2, y + deep / 2, 0)
      // The far edge is uneven, and the land darkens toward the reader.
      const distance = middle / height - 0.08 - random(x, y) * 0.2
      if (distance < 0) return
      const ink = 0.5 + 0.5 * clamp(distance / 0.5)
      const phase = random(y, x)
      const rise = [0, 0, 0.16, 0.34, 0.6][Math.floor(random(x + 9, y) * 5)] + 0.1
      const left = x + 0.05, right = x + wide - 0.05, back = y + 0.05, front = y + deep - 0.05
      face(0.78 * ink, phase, [[left, front, 0], [right, front, 0], [right, front, rise], [left, front, rise]])
      face(ink, phase, [[right, back, 0], [right, front, 0], [right, front, rise], [right, back, rise]])
      const tone = (Math.round(x + y) % 2 ? 0.5 : 0.24) + random(x, y + 5) * 0.08
      face(tone * ink, phase, [[left, back, rise], [right, back, rise], [right, front, rise], [left, front, rise]])
    }
    const reach = Math.ceil(width / unit + 2 * height / unit) + 4
    // Two by two blocks, split the way land gets sold: whole, in strips or in quarters.
    for (let row = -4; row < reach; row += 2) {
      for (let x = -reach - reach % 2; x <= reach; x += 2) {
        const y = row - x
        const [across] = project(x, y, 0)
        if (across < -unit * 2 || across > width + unit * 2) continue
        const split = random(x + 31, y)
        if (split < 0.2) plot(x, y, 2, 2)
        else if (split < 0.42) { plot(x, y, 2, 1); plot(x, y + 1, 2, 1) }
        else if (split < 0.64) { plot(x, y, 1, 2); plot(x + 1, y, 1, 2) }
        else { plot(x, y, 1, 1); plot(x + 1, y, 1, 1); plot(x, y + 1, 1, 1); plot(x + 1, y + 1, 1, 1) }
      }
    }
    return map.getImageData(0, 0, width, height)
  }

  // A light screen behind the words, a little denser at the title and at the page edge. The drawing stands on
  // clear paper.
  field(width, height) {
    const drawing = this.area(".parcel-scene")
    const words = this.area(".chapter")
    const center = (drawing.left + drawing.right) / 2, middle = (drawing.top + drawing.bottom) / 2
    const across = (drawing.right - drawing.left) * 0.56, down = (drawing.bottom - drawing.top) * 0.62
    const title = this.area(".chapter h2")
    const heading = (title.top + title.bottom) / 2
    const outer = words.left < drawing.left ? words.left : width - words.right
    return this.screen(width, height, (x, y) => {
      const clear = clamp((Math.hypot((x - center) / across, (y - middle) / down) - 1) * 0.9)
      const ends = clamp(Math.min(y, height - y) / (height * 0.28))
      const margin = clamp(1 - (words.left < drawing.left ? x : width - x) / Math.max(outer, 1))
      const near = clamp(1 - Math.abs(y - heading) / 150)
      return [(0.42 + near * 0.3 + margin * 1.3) * clear * ends, random(Math.floor(x / 90), Math.floor(y / 90)) * 0.2]
    })
  }
}
