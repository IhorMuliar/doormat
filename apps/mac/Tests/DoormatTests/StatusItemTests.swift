import AppKit
import Foundation
import Testing
@testable import Doormat
@testable import DoormatKit

/// What the menu-bar item says and draws. The item itself is not made here:
/// it would appear in the owner's menu bar.
///
/// `DOORMAT_LAYOUT_PNG_DIR=path swift test --filter StatusItemTests` also
/// draws it on a light and a dark bar into a PNG there, to look at.
@MainActor
struct StatusItemTests {
    @Test func junkIsNamedNextToTheCount() {
        #expect(StatusItemController.title(for: Counts(inbox: 3, junkUnseen: 2)) == "3 + 2 junk")
        #expect(StatusItemController.title(for: Counts(inbox: 0, junkUnseen: 1)) == "0 + 1 junk")
        #expect(StatusItemController.title(for: Counts(inbox: 3, junkUnseen: 0)) == "3")
        #expect(StatusItemController.title(for: nil) == "")
    }

    @Test func theLetterIsOutOnlyWhileThereIsMail() {
        #expect(StatusItemController.hasMail(Counts(inbox: 1, junkUnseen: 0)))
        #expect(!StatusItemController.hasMail(Counts(inbox: 0, junkUnseen: 5)), "junk is not mail on the mat")
        #expect(!StatusItemController.hasMail(nil))
    }

    @Test func voiceOverHearsWhatTheGlyphShows() {
        #expect(StatusItemController.spoken(title: "3 + 2 junk", problem: nil) == "Mail 3 + 2 junk")
        #expect(StatusItemController.spoken(title: "", problem: "No connection") == "Mail, No connection")
    }

    @Test func theGlyphIsATemplateWithItsGapsCutOut() throws {
        let mail = MenuBarGlyph.image(letter: true, warning: false)
        for image in [mail, MenuBarGlyph.image(letter: false, warning: false), MenuBarGlyph.image(letter: true, warning: true)] {
            #expect(image.isTemplate)
            #expect(image.size.height <= 22, "a menu-bar item is at most 22 points tall")
        }
        #expect(MenuBarGlyph.image(letter: true, warning: true).size.width > mail.size.width)

        let scale = 10, size = mail.size
        let rep = try #require(NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: Int(size.width) * scale, pixelsHigh: Int(size.height) * scale, bitsPerSample: 8, samplesPerPixel: 4,
            hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0))
        rep.size = size
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        mail.draw(in: NSRect(origin: .zero, size: size))
        NSGraphicsContext.restoreGraphicsState()
        func inked(_ x: Double, _ y: Double) -> Bool {
            (rep.colorAt(x: Int(x * Double(scale)), y: Int(y * Double(scale)))?.alphaComponent ?? 0) > 0.5
        }
        #expect(inked(9, 13), "the letter")
        #expect(inked(9, 6.9), "the plate")
        #expect(inked(5.3, 1.4), "a screw")
        #expect(!inked(5.3, 3), "a screw's groove")
        #expect(!inked(3, 8.6), "the slot")
        #expect(!inked(4.7, 10.3), "the gap round the letter")
    }

    @Test func draws() throws {
        guard let dir = ProcessInfo.processInfo.environment["DOORMAT_LAYOUT_PNG_DIR"] else { return }
        let scale: CGFloat = 2, bar = NSSize(width: 360, height: 24)
        let rep = try #require(NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: Int(bar.width * scale), pixelsHigh: Int(bar.height * 2 * scale), bitsPerSample: 8,
            samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0))
        rep.size = NSSize(width: bar.width, height: bar.height * 2)
        NSGraphicsContext.saveGraphicsState()
        defer { NSGraphicsContext.restoreGraphicsState() }
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        for (row, colors) in [(NSColor(white: 0.93, alpha: 1), NSColor.black), (NSColor(white: 0.14, alpha: 1), NSColor.white)].enumerated() {
            let y = CGFloat(row) * bar.height
            colors.0.setFill()
            NSRect(x: 0, y: y, width: bar.width, height: bar.height).fill()
            var x: CGFloat = 10
            for (image, title) in [
                (MenuBarGlyph.image(letter: true, warning: false), "3 + 2 junk"), (MenuBarGlyph.image(letter: false, warning: false), "0 + 2 junk"),
                (MenuBarGlyph.image(letter: true, warning: true), "3"),
            ] {
                let tinted = NSImage(size: image.size, flipped: false) { rect in
                    image.draw(in: rect)
                    colors.1.setFill()
                    rect.fill(using: .sourceAtop)
                    return true
                }
                tinted.draw(in: NSRect(x: x, y: y + 3, width: image.size.width, height: image.size.height))
                x += image.size.width + 2
                let text = NSAttributedString(string: title, attributes: [.font: NSFont.menuBarFont(ofSize: 0), .foregroundColor: colors.1])
                text.draw(at: NSPoint(x: x, y: y + 4))
                x += text.size().width + 24
            }
        }
        let png = try #require(rep.representation(using: .png, properties: [:]))
        try png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("status-item.png"))
    }
}
