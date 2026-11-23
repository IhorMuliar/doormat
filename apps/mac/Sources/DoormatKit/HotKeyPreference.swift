import Foundation

/// The global shortcut as stored in user defaults (`HotKeyCode`, a virtual
/// key code, and `HotKeyModifiers`, a Carbon modifier mask), checked before
/// use. Lives here, without Carbon, so the checks are tested.
///
/// Any value that is missing, negative, out of range, not a number, or a
/// mask with no modifier or with bits other than ⌘ ⇧ ⌥ ⌃ gives the default,
/// ⌃⌥M: a bad preference must never stop the app from launching, and a
/// shortcut without a modifier would swallow a plain key everywhere.
public struct HotKeyPreference: Equatable, Sendable {
    public var keyCode: UInt32
    public var modifiers: UInt32

    /// Carbon's cmdKey, shiftKey, optionKey and controlKey.
    public static let command: UInt32 = 0x100, shift: UInt32 = 0x200, option: UInt32 = 0x800, control: UInt32 = 0x1000
    /// ⌃⌥M (kVK_ANSI_M is 46).
    public static let standard = HotKeyPreference(keyCode: 46, modifiers: control | option)

    public init(keyCode: UInt32, modifiers: UInt32) {
        self.keyCode = keyCode
        self.modifiers = modifiers
    }

    /// The preference from the two stored values (any type defaults hold).
    public static func from(keyCode: Any?, modifiers: Any?) -> HotKeyPreference {
        guard keyCode != nil || modifiers != nil else { return standard }
        let code = keyCode.map(integer) ?? Int(standard.keyCode)
        let mask = modifiers.map(integer) ?? Int(standard.modifiers)
        let allowed = Int(command | shift | option | control)
        guard let code, (0...127).contains(code),
              let mask, mask > 0, mask & ~allowed == 0 else { return standard }
        return HotKeyPreference(keyCode: UInt32(code), modifiers: UInt32(mask))
    }

    private static func integer(_ value: Any) -> Int? {
        switch value {
        case let n as Int: n
        case let n as NSNumber: n.intValue
        case let s as String: Int(s)
        default: nil
        }
    }
}
