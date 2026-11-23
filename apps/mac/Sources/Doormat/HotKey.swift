import AppKit
import Carbon.HIToolbox
import DoormatKit

/// The global shortcut that shows and hides the panel, through the Carbon
/// Event Manager's `RegisterEventHotKey`.
///
/// Why Carbon: it is the only system API that delivers one key combination to
/// a background app without the Accessibility or Input Monitoring permission
/// (an `NSEvent` global monitor or a CGEvent tap needs one, and sees every key
/// typed). The combination is swallowed system-wide while registered, so the
/// front app never also receives it. The API is old but not deprecated for
/// this use, and every launcher on the Mac relies on it.
///
/// The combination is read from user defaults at launch (`HotKeyCode`, a
/// virtual key code, and `HotKeyModifiers`, a Carbon modifier mask), default
/// ⌃⌥M: `defaults write local.doormat HotKeyCode -int 46`.
@MainActor
final class HotKey {
    struct Combo: Equatable {
        var keyCode: UInt32
        var carbonModifiers: UInt32

        static let standard = Combo(keyCode: UInt32(kVK_ANSI_M), carbonModifiers: UInt32(controlKey | optionKey))

        /// From user defaults, checked by `HotKeyPreference`: a bad value
        /// gives ⌃⌥M instead of stopping the launch.
        static func from(_ defaults: UserDefaults) -> Combo {
            let p = HotKeyPreference.from(keyCode: defaults.object(forKey: "HotKeyCode"),
                                          modifiers: defaults.object(forKey: "HotKeyModifiers"))
            return Combo(keyCode: p.keyCode, carbonModifiers: p.modifiers)
        }
    }

    /// 'DMRT', tells our hot key apart from any other in the process.
    nonisolated static let signature: OSType = 0x444D_5254

    private let action: @MainActor (_ eventTime: CFTimeInterval) -> Void
    private var hotKeyRef: EventHotKeyRef?
    private var handlerRef: EventHandlerRef?

    /// - Parameter action: called on the main thread with the event's time
    ///   (seconds since boot, the same clock as `CACurrentMediaTime`), so a
    ///   measurement includes the delivery from the window server.
    init(action: @escaping @MainActor (_ eventTime: CFTimeInterval) -> Void) {
        self.action = action
    }

    /// Registers the combination; returns false when another app holds it.
    @discardableResult
    func register(_ combo: Combo) -> Bool {
        unregister()
        if handlerRef == nil {
            var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
            let me = Unmanaged.passUnretained(self).toOpaque()
            InstallEventHandler(GetApplicationEventTarget(), { _, event, userData in
                guard let event, let userData else { return OSStatus(eventNotHandledErr) }
                var id = EventHotKeyID()
                let status = GetEventParameter(
                    event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID),
                    nil, MemoryLayout<EventHotKeyID>.size, nil, &id)
                guard status == noErr, id.signature == HotKey.signature else { return OSStatus(eventNotHandledErr) }
                let time = GetEventTime(event)
                let hotKey = Unmanaged<HotKey>.fromOpaque(userData).takeUnretainedValue()
                MainActor.assumeIsolated { hotKey.action(time) }
                return noErr
            }, 1, &spec, me, &handlerRef)
        }
        let id = EventHotKeyID(signature: Self.signature, id: 1)
        let status = RegisterEventHotKey(combo.keyCode, combo.carbonModifiers, id, GetApplicationEventTarget(), 0, &hotKeyRef)
        return status == noErr
    }

    func unregister() {
        if let hotKeyRef { UnregisterEventHotKey(hotKeyRef) }
        hotKeyRef = nil
    }

    /// Posts a hot-key event to our own Carbon event queue, as the window
    /// server does on a real press; used by the bench. It exercises the whole
    /// path from the event loop on, but not the window server's delivery.
    func postSyntheticPress() {
        var event: EventRef?
        guard CreateEvent(nil, OSType(kEventClassKeyboard), UInt32(kEventHotKeyPressed),
                          GetCurrentEventTime(), EventAttributes(kEventAttributeNone), &event) == noErr,
              let event else { return }
        var id = EventHotKeyID(signature: Self.signature, id: 1)
        SetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID),
                          MemoryLayout<EventHotKeyID>.size, &id)
        var target: EventTargetRef? = GetApplicationEventTarget()
        SetEventParameter(event, EventParamName(kEventParamPostTarget), EventParamType(typeEventTargetRef),
                          MemoryLayout<EventTargetRef?>.size, &target)
        PostEventToQueue(GetMainEventQueue(), event, EventPriority(kEventPriorityStandard))
        ReleaseEvent(event)
    }
}
