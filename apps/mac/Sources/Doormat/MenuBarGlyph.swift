import AppKit

/// The menu-bar glyph: the app icon's letter plate with its face, on an
/// 18-point square. The letter comes out while there is mail on the mat and
/// goes in when the mat is clean. A template image, so the menu bar gives it
/// its colour.
@MainActor
enum MenuBarGlyph {
    static let size = NSSize(width: 18, height: 18)
    /// Kept clear after the image: the button sets its title right against it.
    private static let trailing: CGFloat = 2

    private static let mail = make(letter: true, warning: false)
    private static let clean = make(letter: false, warning: false)
    private static let mailWarning = make(letter: true, warning: true)
    private static let cleanWarning = make(letter: false, warning: true)

    /// The same object for the same state, so the button is set only on a
    /// change. `warning` puts the warning symbol after the glyph, for a sync
    /// problem (the button holds one image).
    static func image(letter: Bool, warning: Bool) -> NSImage {
        warning ? (letter ? mailWarning : cleanWarning) : (letter ? mail : clean)
    }

    private static func make(letter: Bool, warning: Bool) -> NSImage {
        guard warning, let warning = NSImage(systemSymbolName: "exclamationmark.triangle", accessibilityDescription: nil) else {
            return template(width: size.width) { draw(letter: letter) }
        }
        let gap: CGFloat = 4, mark = warning.size
        return template(width: size.width + gap + mark.width) {
            draw(letter: letter)
            warning.draw(
                in: NSRect(x: size.width + gap, y: (size.height - mark.height) / 2, width: mark.width, height: mark.height),
                from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
        }
    }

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
    private static func draw(letter hasLetter: Bool) {
        guard let context = NSGraphicsContext.current?.cgContext else { return }
        context.beginTransparencyLayer(auxiliaryInfo: nil)
        defer { context.endTransparencyLayer() }
        // Without the letter the face is only the top 10 points: centre it.
        if !hasLetter { context.translateBy(x: 0, y: 3.1) }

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
        guard hasLetter else { return }
        context.setLineWidth(1.6)
        context.addPath(letter)
        context.strokePath()

        context.setBlendMode(.normal)
        context.addPath(letter)
        context.fillPath()
    }
}
