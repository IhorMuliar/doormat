---
type: Decision
title: The panel makes Doormat the active app only when the owner starts typing in a field, holding the first keys until the activation lands
description: A non-activating panel that is key while its app is not frontmost has no text input context, so input methods, dead keys and the accent menu fail in its fields; Doormat therefore activates itself (NSApp.activate) only when the owner starts typing into a field, clicks into one, or opens a file panel, never because a field took the focus; the key that starts it and every key after it wait (up to 0.3 s) until the activation lands and are then replayed in order, every key goes to the field while an input method composes, the active state goes back when the panel hides rather than when a field loses focus, and the panel stays up when the key window becomes its own sheet, file panel or Quick Look.
tags: [mac, nspanel, text-input, input-methods, activation, focus, keys, decision]
status: stable
generated: { by: claude-code/opus-5.5, at: "2026-11-25T14:15:00+02:00" }
sources:
  - id: ghostty
    resource: https://github.com/ghostty-org/ghostty/discussions/14213
    title: "Ghostty #14213: no text input context in a non-activating panel while the app is not frontmost"
  - id: window
    resource: /decisions/mac-window.md
    title: The Mac window is a non-activating panel shown without activating the app
  - id: gate
    resource: apps/mac/Sources/DoormatKit/Panel/TypingGate.swift (TypingGate, KeyLoss)
    title: The activation rule and the key-loss rule, without AppKit
  - id: keymap
    resource: apps/mac/Sources/DoormatKit/Panel/KeyMap.swift
    title: The panel's key map, which gives every key to the field while an input method composes
  - id: activation
    resource: apps/mac/Sources/Doormat/TypingActivation.swift and apps/mac/Sources/Doormat/PanelController.swift
    title: The one place the app activates itself, and the panel's focus-loss handling
  - id: tests
    resource: apps/mac/Tests/DoormatKitTests/IntegrationTests.swift (whileAnInputMethodComposesEveryKeyGoesToTheField, focusAloneNeverActivatesTypingDoesAndTheFirstKeysWait, replayedKeysAreDeliveredAndATimedOutActivationIsNotRetried, onlyAWindowThatIsNotThePanelsOwnHidesIt)
    title: The window tests for composing, the typing gate and key loss
  - id: commit
    resource: "commit 5244af8"
    title: "Mac: the four parts joined up"
  - id: flow
    resource: apps/mac/test-flow.sh
    title: The end-to-end check, which counts the app's activations, 2026-11-24
---

# The panel makes Doormat the active app only when the owner starts typing in a field

The panel is shown without activating the app: it borrows key focus while
the app it was called over stays frontmost and keeps the menu bar.[^window]
In that state AppKit gives the panel no text input context. Plain layouts
still type, because the key event arrives already translated, but input
methods, dead keys and the accent menu have no client and fail.[^ghostty]
The search field and the composer need every input method the owner writes
with.

## The decision

| Question | Choice |
|---|---|
| When Doormat activates | Only when the owner starts using a text field: the first key press that would be typed into one (no command took it, no ⌘ or ⌃ held), a click into an editable field, or a file panel about to open from the panel. A field merely taking the focus (showing the board focuses the search field, a reply focuses its text) activates nothing[^gate][^activation] |
| The first keys | The key press that starts the activation, and every key event after it until the activation has landed, is held and then handed back to the panel in order, so it reaches the input method, which exists only once the app is active. Command keys (Esc, the arrows) never activate, but wait in line while a hold is on, so nothing overtakes what was typed[^gate] |
| A slow system | A hold waits at most 0.3 s; then the held keys go through anyway, and the activation is not asked for again until the panel hides, so keys are never held twice for an activation the system does not give[^gate] |
| Knowing it landed | `NSWorkspace.didActivateApplicationNotification` for Doormat's own process. `NSApp.isActive` is not used: it already reads true while the panel borrows key focus[^activation] |
| While composing | While an input method is composing in a field, every key goes to the field: none is read as a panel command[^keymap] |
| Giving it back | When the panel hides (`PanelController.hide` hides the app when it is frontmost), not when a field loses focus: giving it away then would make another app's window key, and the panel hides whenever it stops being key[^activation] |
| The panel's own windows | `windowDidResignKey` keeps the panel up when the new key window is its own: a sheet on the panel (attaching a file), an open or save panel it opened, or the Quick Look panel. When that window goes, the panel is key again, or hides if the owner went elsewhere meanwhile (`KeyLoss`)[^gate][^activation] |
| Where | One rule (`TypingGate`, in the model library, no AppKit) for the search field and the composer alike, and one place that calls `NSApp.activate` (`TypingActivation`)[^gate][^activation][^commit] |

## Why

- **Activating on focus would take the active state for nothing.** The board
  focuses the search field as it shows, so activating on focus would make
  every Tab steal the menu bar from the app the owner was in.
- **Activation is asynchronous.** The key that starts typing must reach an
  input method that does not exist yet; holding and replaying it is the only
  way it is not lost or typed raw.
- **A bounded hold.** If the system never reports the activation, typing
  still works the way it does without one, after 0.3 s at most.

## Tested

The window tests check that while an input method composes, no key in any
field is a command, and that the same keys are commands again when it stops;
that focus alone never activates, typing does once, and the first keys wait
and are replayed in order; that replayed keys are delivered and not held
again, and a timed-out activation is not retried; and that only a window
that is not the panel's own hides it.[^tests] The end-to-end flow acts
through the panel's router and never types into a field, and checks that
the app was never made active: 0 activations.[^flow] The panel's focus
tests type into the real search field and composer through the window's
`sendEvent` with the app said to be active already, so they never hold a
key or ask for an activation.[^window]

## What this gives up

- The first typed key can wait up to 0.3 s on a slow activation.
- While the owner types, Doormat is the active app and owns the menu bar;
  it gives that back only when the panel hides.

[^ghostty]: Ghostty #14213: no text input context in a non-activating panel while the app is not frontmost
[^window]: The Mac window is a non-activating panel shown without activating the app
[^gate]: The activation rule and the key-loss rule, without AppKit
[^keymap]: The panel's key map, which gives every key to the field while an input method composes
[^activation]: The one place the app activates itself, and the panel's focus-loss handling
[^tests]: The window tests for composing, the typing gate and key loss
[^commit]: Mac: the four parts joined up
[^flow]: The end-to-end check, which counts the app's activations, 2026-11-24
