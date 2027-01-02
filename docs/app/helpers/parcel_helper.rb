# The scenes on the home page. Each one is told in thirds of its section's scroll, one per step.
module ParcelHelper
  def checkout_scene
    ParcelScene.draw(class: "parcel-scene") do |scene|
      scene.plot 0, 0, 3, 3, label: "main"
      scene.box 0.65, 0.65, 1.7, 1.7, 2.1
      scene.status "shop-k4h7nv2q5z.localhost:1443", 1.5, 1.5, 2.1

      scene.appearing(during: [0.06, 0.26]) do
        scene.face [[4.8, -1, 0], [7.8, -1, 0], [7.8, 2, 0], [4.8, 2, 0]], :none, dashed: true
        scene.name_plot "review", 4.8, 2
      end
      scene.appearing(during: [0.36, 0.52]) { scene.plot 4.8, -1, 3, 3, fill: :light }
      scene.appearing(during: [0.5, 0.62]) do
        scene.face [[5.45, -0.35, 0], [7.15, -0.35, 0], [7.15, 1.35, 0], [5.45, 1.35, 0]], :paper, dashed: true
      end
      scene.rising_box 5.45, -0.35, 1.7, 1.7, 2.1, during: [0.67, 0.86]
      scene.appearing(during: [0.86, 0.93]) { scene.status "review-shop-m3w8tq6n2d.localhost:1443", 6.3, 0.5, 2.1 }
    end
  end

  def services_scene
    ParcelScene.draw(class: "parcel-scene") do |scene|
      scene.plot 0, 0, 7, 5, fill: :light
      scene.rising_box(0.6, 0.5, 2, 1.8, 2.5, during: [0.04, 0.24]) { scene.sign "web", 0.9, 2.3, 1.5 }
      scene.appearing(during: [0.24, 0.3]) { scene.status "/up", 1.6, 1.4, 2.5 }
      scene.rising_box(4.3, 0.5, 2, 1.8, 1.7, during: [0.36, 0.54]) { scene.sign "api", 4.6, 2.3, 0.8 }
      scene.appearing(during: [0.54, 0.6]) { scene.status "/health", 5.3, 1.4, 1.7 }
      scene.appearing(during: [0.62, 0.7]) { scene.path [[5.3, 2.3, 0], [5.3, 3.7, 0], [3.7, 3.7, 0]] }
      scene.rising_box(1.5, 2.9, 2.2, 1.5, 0.95, during: [0.7, 0.88]) { scene.sign "jobs", 1.75, 4.4, 0.25 }
    end
  end

  # The phone asks, both sides show the same code, then the shop opens on the phone.
  def sharing_scene
    screen = 0.3
    ParcelScene.draw(class: "parcel-scene") do |scene|
      scene.plot 0, 0, 3, 3, label: "your computer"
      scene.box 0.65, 0.65, 1.7, 1.7, 2.1
      scene.sign "shop", 0.85, 2.35, 1.15

      scene.path [[3.1, 1.5, 0], [5.2, 1.5, 0]]
      scene.sliding(-1.5, 0, during: [0.1, 0.28]) do
        scene.sliding(1.5, 0, during: [0.67, 0.76]) { scene.box 4.65, 1.3, 0.4, 0.4, 0.4 }
      end

      scene.phone 5.2, -2.7, 3.5, 6.4, screen
      scene.name_plot "your phone", 5.7, 3.7
      scene.disappearing(during: [0.3, 0.34]) do
        scene.tile 5.65, 0.1, 2.6, 0.8, 0.25, screen, :ink
        scene.print "Request access", 6.95, 0.5, screen, size: 12, fill: "var(--background)"
      end
      scene.disappearing(during: [0.7, 0.75]) do
        scene.appearing(during: [0.35, 0.42]) do
          scene.tile 5.65, -0.2, 2.6, 1.3, 0.25, screen, :light
          scene.print "237-761", 6.95, 0.45, screen, size: 23
        end
        scene.appearing(during: [0.42, 0.49]) { scene.status "237-761", 1.5, 1.5, 2.1 }
      end
      scene.appearing(during: [0.72, 0.78]) { scene.tile 5.65, -1.7, 2.6, 3.9, 0.3, screen, :light }
      scene.rising_box(6.1, -0.6, 1.7, 1.7, 2.1, z: screen, during: [0.76, 0.9]) { scene.sign "shop", 6.3, 1.1, 1.45 }
      scene.appearing(during: [0.9, 0.95]) { scene.status "shop-k4h7nv2q5z.local:1443", 6.95, 0.25, 2.4 }
    end
  end
end
