import AppKit

/// The menu-bar glyph: the app icon's letter plate with its face and the
/// letter coming out, on an 18-point square. A template image, so the menu
/// bar gives it its colour.
@MainActor
enum MenuBarGlyph {
    static let size = NSSize(width: 18, height: 18)
    /// Kept clear after the image: the button sets its title right against it.
    private static let trailing: CGFloat = 2

    static let image = template(width: size.width, draw)

    /// The glyph with the warning symbol after it, for a sync problem (the
    /// button holds one image).
    static let withWarning: NSImage = {
        guard let warning = NSImage(systemSymbolName: "exclamationmark.triangle", accessibilityDescription: nil) else { return image }
        let gap: CGFloat = 4, mark = warning.size
        return template(width: size.width + gap + mark.width) {
            draw()
            warning.draw(
                in: NSRect(x: size.width + gap, y: (size.height - mark.height) / 2, width: mark.width, height: mark.height),
                from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
        }
    }()

    private static func template(width: CGFloat, _ draw: @escaping @MainActor () -> Void) -> NSImage {
        let image = NSImage(size: NSSize(width: width + trailing, height: size.height), flipped: true) { _ in
            MainActor.assumeIsolated(draw)
            return true
        }
        image.isTemplate = true
        return image
    }

    /// Top left origin. The gaps are cut out rather than painted, because a
    /// template image is only its alpha. They are cut with the clear blend
    /// mode: CGPath's own subtraction costs 0.2 MB of memory at launch.
    private static func draw() {
        guard let context = NSGraphicsContext.current?.cgContext else { return }
        context.beginTransparencyLayer(auxiliaryInfo: nil)
        defer { context.endTransparencyLayer() }

        func capsule(_ rect: CGRect) {
            context.addPath(CGPath(roundedRect: rect, cornerWidth: rect.height / 2, cornerHeight: rect.height / 2, transform: nil))
            context.fillPath()
        }
        let plate = CGRect(x: 0.3, y: 6.3, width: 17.4, height: 4.6)
        capsule(plate)
        for x in [5.3, 12.7] { context.fillEllipse(in: CGRect(x: x - 2.1, y: 0.9, width: 4.2, height: 4.2)) }

        let letter = CGMutablePath()
        letter.move(to: CGPoint(x: 5.2, y: 8.6))
        letter.addLine(to: CGPoint(x: 12.6, y: 8.6))
        letter.addArc(tangent1End: CGPoint(x: 13.36, y: 16.05), tangent2End: CGPoint(x: 5.94, y: 17.22), radius: 1.1)
        letter.addArc(tangent1End: CGPoint(x: 5.94, y: 17.22), tangent2End: CGPoint(x: 5.2, y: 8.6), radius: 1.1)
        letter.closeSubpath()

        context.setBlendMode(.clear)
        capsule(plate.insetBy(dx: 1.3, dy: 1.3))
        context.setLineWidth(1)
        for (x, slope) in [(5.3, 0.72), (12.7, -0.72)] {
            context.move(to: CGPoint(x: x - 1.6, y: 3 - slope))
            context.addLine(to: CGPoint(x: x + 1.6, y: 3 + slope))
        }
        context.strokePath()
        context.setLineWidth(1.6)
        context.addPath(letter)
        context.strokePath()

        context.setBlendMode(.normal)
        context.addPath(letter)
        context.fillPath()
    }
}
