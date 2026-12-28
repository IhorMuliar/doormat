import AppKit
import Testing
@testable import Doormat

/// Text on the panel keeps its contrast, in light and dark: 4.5 to 1 on
/// everything it is drawn on, 7 for the letter and what a card is told
/// apart by. (The panel was a translucent material once; over a white
/// window its text fell below this.)
@MainActor
struct ThemeTests {
    @Test(arguments: [NSAppearance.Name.aqua, .darkAqua])
    func textKeepsItsContrast(name: NSAppearance.Name) throws {
        let c = Theme.Color.self
        let appearance = try #require(NSAppearance(named: name))
        appearance.performAsCurrentDrawingAppearance {
            var pairs: [(String, NSColor, NSColor, Double)] = [
                ("text on a card", c.text, c.card, 7), ("text on the panel", c.text, c.panel, 7),
                ("the letter", c.body, c.card, 7),
                ("quiet text on a card", c.secondary, c.card, 4.5), ("quiet text on the panel", c.secondary, c.panel, 4.5),
                ("a link", c.link, c.card, 4.5),
                ("junk on the panel", c.warning, c.panel, 4.5), ("junk on a card", c.warning, c.card, 4.5),
                ("a failure", c.error, c.card, 4.5), ("a match", c.text, c.match, 4.5),
                ("the selection", c.onAccent, c.accent, 4.5), ("quiet text on the selection", c.onAccentSecondary, c.accent, 4.5),
                ("the toast", c.onToast, c.toast, 7), ("quiet text on the toast", c.onToastSecondary, c.toast, 4.5),
                ("a placeholder", c.faint, c.panel, 3),
            ]
            for (i, address) in c.addresses.enumerated() { pairs.append(("address \(i)", address.text, address.fill, 4.5)) }
            for (what, text, ground, least) in pairs {
                let ratio = Self.contrast(text, ground)
                #expect(ratio >= least, "\(name.rawValue): \(what) is \(ratio)")
            }
        }
    }

    /// The panel does not let what is behind it through.
    @Test func thePanelIsOpaque() {
        let panel = DoormatPanel(size: NSSize(width: 100, height: 100))
        #expect(panel.isOpaque && panel.backgroundColor.alphaComponent == 1)
    }

    @Test func accountsAddedOneAfterAnotherDiffer() {
        let fills = (1...6).map { Theme.Color.address($0).fill }
        #expect(Set(fills).count == 6)
        #expect(Theme.Color.address(7).fill == fills[0])
        #expect(Theme.Color.address(0).fill == fills[0], "no account id is no crash")
    }

    private static func contrast(_ a: NSColor, _ b: NSColor) -> Double {
        func luminance(_ color: NSColor) -> Double {
            let c = color.usingColorSpace(.sRGB)!
            func linear(_ v: CGFloat) -> Double { v <= 0.04045 ? Double(v) / 12.92 : pow((Double(v) + 0.055) / 1.055, 2.4) }
            return 0.2126 * linear(c.redComponent) + 0.7152 * linear(c.greenComponent) + 0.0722 * linear(c.blueComponent)
        }
        let (x, y) = (luminance(a), luminance(b))
        return (max(x, y) + 0.05) / (min(x, y) + 0.05)
    }
}
