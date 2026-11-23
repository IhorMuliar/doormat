import AppKit
import Carbon.HIToolbox
import DoormatKit

/// Turns a key press in the panel into a list command.
///
/// Letters are matched by the character they type on a Latin layout, and by
/// the physical key when the layout types something else (Ukrainian, for
/// example), so j/k/i/z work without switching the input source.
/// Shortcuts with ⌃ or ⌥, and ⌘ ones other than ⌘Z, are left to the menu and
/// the text system. When search arrives, the router will first ask whether a
/// text field is being typed into, as the prototype does.
enum KeyRouter {
    static func command(for event: NSEvent) -> CatchUpModel.Command? {
        let mods = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        if mods.contains(.command) {
            let onlyCommand = mods.subtracting([.shift, .capsLock, .numericPad, .function]) == .command
            return onlyCommand && letter(of: event) == "z" ? .takeBack : nil
        }
        if mods.contains(.control) || mods.contains(.option) { return nil }
        switch Int(event.keyCode) {
        case kVK_DownArrow: return .next
        case kVK_UpArrow: return .previous
        case kVK_Return, kVK_ANSI_KeypadEnter: return .toggleOpen
        case kVK_Delete, kVK_ForwardDelete: return mods.contains(.shift) ? .erase : .putAway
        case kVK_Escape: return .escape
        default: break
        }
        switch letter(of: event) {
        case "j": return .next
        case "k": return .previous
        case "i": return .rescue
        case "z": return .takeBack
        case "c": return .copyCode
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
        default: return nil
        }
    }
}
