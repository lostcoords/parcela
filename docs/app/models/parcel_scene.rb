# Draws isometric land parcels in the two-ink halftone of the footer landscape. Coordinates are in
# plot units: x runs down to the right, y down to the left and z up. Draw from back to front.
#
# Parts given `during: [from, to]` appear while the section's --progress moves between those values.
# Without a progress value they are all there.
class ParcelScene
  UNIT = 40
  PADDING = 6
  INK = "var(--parcela-brand)"
  PAPER = "var(--background)"
  # Pattern definitions live in home/_halftones, once per page.
  FILLS = { paper: PAPER, ink: INK, none: "none",
            light: "url(#halftone-light)", medium: "url(#halftone-medium)", dark: "url(#halftone-dark)" }.freeze

  def self.draw(...) = new.tap { yield it }.to_svg(...)

  def initialize
    @id = SecureRandom.hex(3)
    @clips = 0
    @shapes = []
    @points = []
  end

  # A flat parcel of land with a shallow edge. Its name runs along the front.
  def plot(x, y, width, depth, fill: :paper, label: nil)
    box(x, y, width, depth, 0.14, top: fill, left: :medium, right: :dark, z: -0.14)
    name_plot(label, x, y + depth) if label
  end

  def name_plot(text, x, front) = write(text, at: [x + 0.06, front, -0.62], size: 14)

  def box(x, y, width, depth, height, z: 0, top: :paper, left: :medium, right: :dark)
    far_x, far_y, roof = x + width, y + depth, z + height
    face [[x, far_y, z], [far_x, far_y, z], [far_x, far_y, roof], [x, far_y, roof]], left
    face [[far_x, y, z], [far_x, far_y, z], [far_x, far_y, roof], [far_x, y, roof]], right
    face [[x, y, roof], [far_x, y, roof], [far_x, far_y, roof], [x, far_y, roof]], top
  end

  # A box that comes up out of the ground, hidden below its own footprint until it does.
  def rising_box(x, y, width, depth, height, during:, z: 0)
    clip = "ground-#{@id}-#{@clips += 1}"
    ground = [[x, y + depth, z], [x + width, y + depth, z], [x + width, y, z], [x + width, y, height + 9], [x, y + depth, height + 9]]
    outline = ground.map { project(it).join(",") }.join(" ")
    @shapes << %(<clipPath id="#{clip}"><polygon points="#{outline}"/></clipPath><g clip-path="url(##{clip})">).html_safe
    tween(during, "tween-rise", "--travel": "#{((height + (width + depth) * 0.5) * UNIT).round}px") do
      box(x, y, width, depth, height, z:)
      yield if block_given?
    end
    @shapes << "</g>".html_safe
  end

  def appearing(during:, &) = tween(during, "tween-pop", &)

  def disappearing(during:, &) = tween(during, "tween-out", &)

  # Slides what it holds over the ground by x and y plots.
  def sliding(x, y, during:, &)
    across, down = project([x, y, 0])
    tween(during, "tween-slide", "--across": "#{across}px", "--down": "#{down}px", &)
  end

  # A phone lying on its back: a slab with round corners, its bezel in solid ink.
  def phone(x, y, width, depth, height)
    top = rounded(x, y, width, depth, 0.6, height)
    edge = top.map { |px, py, _| [px, py, 0] }
    add :polygon, front(top) + front(edge).reverse, fill: FILLS[:dark]
    add :polygon, top, fill: INK
    tile x + 0.16, y + 0.16, width - 0.32, depth - 0.32, 0.46, height, :paper
    tile x + width / 2 - 0.45, y + 0.36, 0.9, 0.24, 0.12, height, :ink
    tile x + width / 2 - 0.55, y + depth - 0.42, 1.1, 0.09, 0.045, height, :ink
  end

  # A flat shape with round corners, lying at height z.
  def tile(x, y, width, depth, radius, z, fill) = add(:polygon, rounded(x, y, width, depth, radius, z), fill: FILLS.fetch(fill))

  # Words printed flat on the ground, centered on a point.
  def print(text, x, y, z, size:, fill: "var(--foreground)")
    left, top = project([x, y, z])
    @shapes << ActionController::Base.helpers.tag.text(text, transform: "matrix(.866 .5 -.866 .5 #{left} #{top})",
      "font-size": size, "font-weight": 700, "text-anchor": "middle", "dominant-baseline": "central", fill:, stroke: "none")
  end

  # A live address or check floating over a point, facing the reader.
  def status(text, x, y, z)
    center, base = project([x, y, z])
    width = text.length * 6.8 + 36
    left, top = center - width / 2, base - 40
    @points << [left, top] << [left + width, top + 26]
    @shapes << %(<path d="M#{center} #{base}V#{top + 26}" stroke-dasharray="3 3"/>
      <rect x="#{left}" y="#{top}" width="#{width}" height="26" rx="8" fill="#{PAPER}"/>
      <circle class="status-light" cx="#{left + 14}" cy="#{top + 13}" r="4" stroke="none"/>
      <text class="status-text" x="#{left + 25}" y="#{top + 17}" stroke="none">#{ERB::Util.html_escape(text)}</text>).html_safe
  end

  # The printed name on the left side of a box.
  def sign(text, x, y, z)
    width = text.length * 0.235 + 0.24
    face [[x, y, z], [x + width, y, z], [x + width, y, z + 0.5], [x, y, z + 0.5]], :paper
    write(text, at: [x + 0.12, y, z + 0.15], size: 15)
  end

  def face(corners, fill, dashed: false)
    add :polygon, corners, fill: FILLS.fetch(fill), "stroke-dasharray": ("5 5" if dashed)
  end

  def path(corners) = add(:polyline, corners, fill: "none", "stroke-width": 2.5, "stroke-dasharray": "5 6")

  def to_svg(**attributes)
    xs, ys = @points.transpose
    left, top = xs.min - PADDING, ys.min - PADDING
    size = [xs.max + PADDING - left, ys.max + PADDING - top]
    content = %(<g stroke="#{INK}" stroke-width="1.5" stroke-linejoin="round">#{@shapes.join}</g>).html_safe
    ActionController::Base.helpers.tag.svg(content, viewBox: [left, top, *size].map { it.round(1) }.join(" "),
      width: size[0].round, height: size[1].round, aria: { hidden: true }, focusable: "false", **attributes)
  end

  private

  def tween((from, to), name, **properties)
    style = { "--from": from, "--to": to, **properties }.map { it.join(":") }.join(";")
    @shapes << %(<g class="tween #{name}" style="#{style}">).html_safe
    yield
    @shapes << "</g>".html_safe
  end

  def project((x, y, z)) = [(x - y) * 0.866 * UNIT, ((x + y) * 0.5 - z) * UNIT].map { it.round(1) }

  def rounded(x, y, width, depth, radius, z)
    [[x + width - radius, y + radius, -90], [x + width - radius, y + depth - radius, 0],
     [x + radius, y + depth - radius, 90], [x + radius, y + radius, 180]].flat_map do |cx, cy, from|
      (0..90).step(15).map do |turn|
        angle = (from + turn) * Math::PI / 180
        [cx + radius * Math.cos(angle), cy + radius * Math.sin(angle), z]
      end
    end
  end

  # The side of an outline that faces the reader, from left to right.
  def front(outline)
    left, right = outline.minmax_by { |x, y, _| x - y }
    span = (right[0] - right[1]) - (left[0] - left[1])
    outline.select do |x, y, _|
      along = ((x - y) - (left[0] - left[1])) / span
      x + y >= (left[0] + left[1]) + along * ((right[0] + right[1]) - (left[0] + left[1])) - 1e-6
    end.sort_by { |x, y, _| x - y }
  end

  def add(name, corners, **attributes)
    points = corners.map { project(it) }
    @points.concat(points)
    @shapes << ActionController::Base.helpers.tag.public_send(name, points: points.map { it.join(",") }.join(" "), **attributes)
  end

  def write(text, at:, size:)
    x, y = project(at)
    @points << [x, y] << [x + text.length * size * 0.55, y + text.length * size * 0.32]
    @shapes << ActionController::Base.helpers.tag.text(text, transform: "matrix(.866 .5 0 1 #{x} #{y})",
      "font-size": size, "font-weight": 600, fill: "var(--foreground)", stroke: "none")
  end
end
