import Foundation

/// Which kind of text field has the keys in the panel.
public enum FieldFocus: Equatable, Sendable { case none, search, compose }

/// A key press as the key map needs it, taken from an `NSEvent` by the app.
public struct KeyPress: Equatable, Sendable {
    /// The virtual key code (Carbon's `kVK_…`).
    public var keyCode: Int
    public var command: Bool
    public var shift: Bool
    public var control: Bool
    public var option: Bool
    /// What the key types without modifiers (`charactersIgnoringModifiers`).
    public var characters: String?

    public init(keyCode: Int, command: Bool = false, shift: Bool = false, control: Bool = false,
                option: Bool = false, characters: String? = nil) {
        self.keyCode = keyCode
        self.command = command
        self.shift = shift
        self.control = control
        self.option = option
        self.characters = characters
    }

    /// The virtual key codes the map reads (Carbon's `kVK_…` values, from
    /// `HIToolbox/Events.h`; the app checks them against Carbon).
    public enum Code {
        public static let returnKey = 0x24, keypadEnter = 0x4C, escape = 0x35, tab = 0x30
        public static let delete = 0x33, forwardDelete = 0x75, downArrow = 0x7D, upArrow = 0x7E
        public static let slash = 0x2C
        public static let j = 0x26, k = 0x28, i = 0x22, z = 0x06, c = 0x08, w = 0x0D, r = 0x0F
        public static let p = 0x23, u = 0x20, m = 0x2E, s = 0x01, o = 0x1F
    }
}

/// Turns a key press in the panel into a panel command.
///
/// Letters are matched by the character they type on a Latin layout, and by
/// the physical key when the layout types something else (Ukrainian, for
/// example), so j/k/z/c work without switching the input source.
/// Shortcuts with ⌃ or ⌥, and ⌘ ones other than ⌘Z, ⌘Enter, ⌘S and ⌘O,
/// are left to the menu and the text system.
///
/// While a text field has focus, as in the prototype, only a few keys are
/// commands and everything else is typing: in the search field Esc, ↑, ↓,
/// Enter and Tab; in a field of the composer Esc and ⌘Enter. ⌘Z is then
/// the field's own undo. While an input method is composing in the field
/// (it has marked text), no key is a command: Enter, Esc, the arrows and
/// Tab choose, cancel and move within the composition.
public enum KeyMap {
    public static func command(for key: KeyPress, focus: FieldFocus = .none, composing: Bool = false) -> PanelCommand? {
        if composing, focus != .none { return nil }
        let code = key.keyCode
        let isReturn = code == KeyPress.Code.returnKey || code == KeyPress.Code.keypadEnter
        if key.command {
            guard !key.control, !key.option else { return nil }
            if isReturn { return .send }
            let letter = letter(of: key)
            if focus != .compose, letter == "s" { return .save }
            if focus != .compose, letter == "o" { return .openMessage }
            return focus == .none && letter == "z" ? .takeBack : nil
        }
        if key.control || key.option { return nil }
        switch focus {
        case .compose:
            return code == KeyPress.Code.escape ? .escape : nil
        case .search:
            switch code {
            case KeyPress.Code.escape: return .escape
            case KeyPress.Code.downArrow: return .next
            case KeyPress.Code.upArrow: return .previous
            case KeyPress.Code.returnKey, KeyPress.Code.keypadEnter: return .open
            case KeyPress.Code.tab: return key.shift ? nil : .tab
            default: return nil
            }
        case .none:
            break
        }
        switch code {
        case KeyPress.Code.downArrow: return .next
        case KeyPress.Code.upArrow: return .previous
        case KeyPress.Code.returnKey, KeyPress.Code.keypadEnter: return .open
        case KeyPress.Code.delete, KeyPress.Code.forwardDelete: return key.shift ? .erase : .putAway
        case KeyPress.Code.escape: return .escape
        case KeyPress.Code.tab: return key.shift ? nil : .tab
        case KeyPress.Code.slash: return .search
        default: break
        }
        switch letter(of: key) {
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
    static func letter(of key: KeyPress) -> Character? {
        if let typed = key.characters?.lowercased(), typed.count == 1, let c = typed.first, c.isASCII, c.isLetter {
            return c
        }
        switch key.keyCode {
        case KeyPress.Code.j: return "j"
        case KeyPress.Code.k: return "k"
        case KeyPress.Code.i: return "i"
        case KeyPress.Code.z: return "z"
        case KeyPress.Code.c: return "c"
        case KeyPress.Code.w: return "w"
        case KeyPress.Code.r: return "r"
        case KeyPress.Code.p: return "p"
        case KeyPress.Code.u: return "u"
        case KeyPress.Code.m: return "m"
        case KeyPress.Code.s: return "s"
        case KeyPress.Code.o: return "o"
        default: return nil
        }
    }
}
