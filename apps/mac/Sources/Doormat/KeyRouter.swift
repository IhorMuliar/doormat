import AppKit
import Carbon.HIToolbox
import DoormatKit

/// Turns a key press in the panel into a panel command: reads the event and
/// the panel's focus, and leaves the mapping to `KeyMap` (in DoormatKit,
/// where it is tested). While the focused field has marked text (an input
/// method composing) every key goes to the field.
enum KeyRouter {
    typealias FieldFocus = DoormatKit.FieldFocus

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

    /// An input method is composing in the focused field (marked text).
    @MainActor static func composing(in window: NSWindow) -> Bool {
        (window.firstResponder as? NSTextView)?.hasMarkedText() == true
    }

    static func command(for event: NSEvent, focus: FieldFocus = .none, composing: Bool = false) -> PanelCommand? {
        KeyMap.command(for: press(event), focus: focus, composing: composing)
    }

    /// The event as the key map reads it.
    static func press(_ event: NSEvent) -> KeyPress {
        let mods = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        return KeyPress(keyCode: Int(event.keyCode), command: mods.contains(.command), shift: mods.contains(.shift),
                        control: mods.contains(.control), option: mods.contains(.option),
                        characters: event.charactersIgnoringModifiers)
    }

    /// `KeyMap` names the virtual key codes itself (DoormatKit has no
    /// Carbon); they must be Carbon's.
    static let codesMatchCarbon: Bool = {
        typealias C = KeyPress.Code
        let pairs: [(Int, Int)] = [
            (C.returnKey, kVK_Return), (C.keypadEnter, kVK_ANSI_KeypadEnter), (C.escape, kVK_Escape), (C.tab, kVK_Tab),
            (C.delete, kVK_Delete), (C.forwardDelete, kVK_ForwardDelete), (C.downArrow, kVK_DownArrow),
            (C.upArrow, kVK_UpArrow), (C.slash, kVK_ANSI_Slash), (C.j, kVK_ANSI_J), (C.k, kVK_ANSI_K),
            (C.i, kVK_ANSI_I), (C.z, kVK_ANSI_Z), (C.c, kVK_ANSI_C), (C.w, kVK_ANSI_W), (C.r, kVK_ANSI_R),
            (C.p, kVK_ANSI_P), (C.u, kVK_ANSI_U), (C.m, kVK_ANSI_M), (C.s, kVK_ANSI_S), (C.o, kVK_ANSI_O),
        ]
        return pairs.allSatisfy { $0.0 == $0.1 }
    }()
}
