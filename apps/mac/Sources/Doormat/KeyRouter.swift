import AppKit
import Carbon.HIToolbox
import DoormatKit

/// Turns a key press in the panel into a panel command.
///
/// Letters are matched by the character they type on a Latin layout, and by
/// the physical key when the layout types something else (Ukrainian, for
/// example), so j/k/i/z work without switching the input source.
/// Shortcuts with ⌃ or ⌥, and ⌘ ones other than ⌘Z, ⌘Enter, ⌘S and ⌘O,
/// are left to the menu and the text system.
///
/// While a text field has focus, as in the prototype, only a few keys are
/// commands and everything else is typing: in the search field Esc, ↑, ↓,
/// Enter and Tab; in a field of the composer Esc and ⌘Enter. ⌘Z is then
/// the field's own undo.
enum KeyRouter {
    /// Which kind of text field has focus.
    enum FieldFocus: Equatable { case none, search, compose }

    /// The search field's identifier: `focus(in:)` tells it from the
    /// composer's fields by it.
    static let searchFieldID = NSUserInterfaceItemIdentifier("doormat.search")

    /// The field being typed into in `window`, if any. A letter's read-only
    /// text (selected for copying) is not one.
    @MainActor static func focus(in window: NSWindow) -> FieldFocus {
        guard let text = window.firstResponder as? NSTextView, text.isEditable else { return .none }
        if text.isFieldEditor, let field = text.delegate as? NSTextField, field.identifier == searchFieldID {
            return .search
        }
        return .compose
    }

    static func command(for event: NSEvent, focus: FieldFocus = .none) -> PanelCommand? {
        let mods = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        let key = Int(event.keyCode)
        let isReturn = key == kVK_Return || key == kVK_ANSI_KeypadEnter
        if mods.contains(.command) {
            let onlyCommand = mods.subtracting([.shift, .capsLock, .numericPad, .function]) == .command
            guard onlyCommand else { return nil }
            if isReturn { return .send }
            if focus != .compose, letter(of: event) == "s" { return .save }
            if focus != .compose, letter(of: event) == "o" { return .openMessage }
            return focus == .none && letter(of: event) == "z" ? .takeBack : nil
        }
        if mods.contains(.control) || mods.contains(.option) { return nil }
        switch focus {
        case .compose:
            return key == kVK_Escape ? .escape : nil
        case .search:
            switch key {
            case kVK_Escape: return .escape
            case kVK_DownArrow: return .next
            case kVK_UpArrow: return .previous
            case kVK_Return, kVK_ANSI_KeypadEnter: return .open
            case kVK_Tab: return mods.contains(.shift) ? nil : .tab
            default: return nil
            }
        case .none:
            break
        }
        switch key {
        case kVK_DownArrow: return .next
        case kVK_UpArrow: return .previous
        case kVK_Return, kVK_ANSI_KeypadEnter: return .open
        case kVK_Delete, kVK_ForwardDelete: return mods.contains(.shift) ? .erase : .putAway
        case kVK_Escape: return .escape
        case kVK_Tab: return mods.contains(.shift) ? nil : .tab
        case kVK_ANSI_Slash: return .search
        default: break
        }
        switch letter(of: event) {
        case "j": return .next
        case "k": return .previous
        case "i": return .rescue
        case "z": return .takeBack
        case "c": return .copyCode
        case "w": return .write
        case "r": return .reply
        case "p": return .pin
        case "u": return .unsubscribe
        case "m": return .backOnMat
        default: return nil
        }
    }

    /// The lowercase Latin letter a key stands for.
    private static func letter(of event: NSEvent) -> Character? {
        if let typed = event.charactersIgnoringModifiers?.lowercased(), typed.count == 1,
           let c = typed.first, c.isASCII, c.isLetter {
            return c
        }
        switch Int(event.keyCode) {
        case kVK_ANSI_J: return "j"
        case kVK_ANSI_K: return "k"
        case kVK_ANSI_I: return "i"
        case kVK_ANSI_Z: return "z"
        case kVK_ANSI_C: return "c"
        case kVK_ANSI_W: return "w"
        case kVK_ANSI_R: return "r"
        case kVK_ANSI_P: return "p"
        case kVK_ANSI_U: return "u"
        case kVK_ANSI_M: return "m"
        case kVK_ANSI_S: return "s"
        case kVK_ANSI_O: return "o"
        default: return nil
        }
    }
}
