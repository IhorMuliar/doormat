---
type: Decision
title: The panel's look is "Spotlight", one translucent material with the search line as its largest element, drawn from one theme file of system fonts, semantic colours, one spacing scale and concentric radii
description: Of three looks shown on 2026-12-12 (Spotlight glass, Letter in New York on opaque paper, a ruled Instrument ledger with keycaps) the owner chose Spotlight; it is built as Theme.swift, the only source of type (SF Pro 21 search, 13 body and letter, 11 meta; SF Mono only for codes and junk reasons; a 28-point code), spacing (2-4-6-8-10-12-16-20 with every line of text on a 16-point edge, rows inset 6), radii (panel 16, rows and wells 10, buttons 6, key caps 4, chips and the toast capsules), semantic colours (system label, separator, fill, selection and accent colours, a darkened orange for junk and warnings, red only for failures, yellow at 45 or 36% for matches) and the drawn parts every view shares (PanelButton, KeyCap, PanelRowView); the panel is an NSVisualEffectView popover material, selection is the system's filled accent while the list has the keys and grey while a reply below has them, accent text falls back to the label colour under the Graphite accent, and the caption stays 32 points because a list reaching into the hidden title bar's strip gets macOS 26's scroll edge blur; on the fake core the look measures within noise of the wireframe.
tags: [design, theme, typography, colour, spacing, appkit, mac, decision]
status: stable
generated: { by: claude-code/opus-5-5, at: "2026-12-12T23:30:00+02:00" }
sources:
  - id: spec
    resource: docs/spec.md
    title: Doormat spec, "Visual design": the requirement is "clean"; speed and size budgets
  - id: directions
    resource: prototypes/visual-directions.html
    title: The three looks shown to the owner, each in light and dark on the key screens
  - id: chosen
    resource: prototypes/visual-spotlight.html
    title: The chosen look drawn out in full (values, row states, every screen), approved by the owner on 2026-12-12
  - id: owner
    resource: The owner's answers in the design session of 2026-12-12 ("spotlight is nice", then "do it" on the full sheet)
    title: The owner's choice
  - id: theme
    resource: apps/mac/Sources/Doormat/Theme.swift
    title: The theme file every view reads
  - id: renders
    resource: apps/mac/Tests/DoormatTests/PanelLayoutTests.swift (DOORMAT_LAYOUT_PNG_DIR, DOORMAT_LAYOUT_APPEARANCE=light)
    title: Offscreen renders of every part in light and dark
  - id: measure
    resource: apps/mac/measure.sh on the fake core, the wireframe build and this one on 2026-12-12
    title: Before and after measurements
---

# Decision

The panel looks like a summoned system utility: Doormat is called up over
other work by a hotkey, so it borrows Spotlight's idea rather than a mail
app's. The panel is one translucent material, the search line is the largest
thing on it, rows sit straight on the material, and the selection is the
system's own filled accent.[^owner][^directions] The requirement was
"clean"[^spec]; the look spends its one bold move on the 21-point search line
and keeps everything else quiet.

Every value lives in `Theme.swift`, and every view reads it from there, so
the parts cannot drift apart.[^theme]

## Values

| | Value | Why |
|---|---|---|
| Fonts | SF Pro; SF Mono only for one-time codes and junk reasons | System fonts only. Mono marks the two things that are data, not prose. File names are SF Pro, because the owner remembers files by name |
| Type sizes | 21 search, 13 body and letter (lines of 17 and 19), 11 meta, 28 a code; 12 and 12.5 for controls | Four sizes are enough for a 520-point panel |
| Weight | Sender semibold when unseen, regular when seen, medium for junk | Almost all mail on the mat is unseen, so a dot would sit on every row; weight is enough |
| Spacing | 2, 4, 6, 8, 10, 12, 16, 20 | One scale |
| Text edge | 16 from either side, for the search glyph, the caption, row text, the first action's title and the note | One left line down the whole panel |
| Rows | 46 tall (6 + 17 + 1 + 17 + 5), a junk reason adds 16, inset 6 from the panel | The selection is a rounded rectangle on the material, not edge to edge |
| Radii | Panel 16, rows and wells 10, buttons 6, key caps 4, chips and the toast capsules | Concentric: 16 minus the 6-point inset is 10 |
| Bars | Search 54 with a hairline under it, caption 32, action bar 42 with a hairline over it | See the caption below |
| Material | `NSVisualEffectView`, `.popover`, behind-window, kept active | The panel never activates the app, so the default state would draw it inactive |

## Colours and states

All colours are semantic system colours, so light, dark, increased contrast
and the owner's accent come from the system.

- **Text:** label, secondary label (account, time, preview, caption), tertiary
  label (placeholders, what cannot be pressed).
- **Selected while the list has the keys:** `selectedContentBackgroundColor`
  with white text. **Selected while a reply under the row has them:**
  `unemphasizedSelectedContentBackgroundColor`, and the letter's rule turns
  from the accent to the separator colour. This shows where the keys are.
- **Accent:** codes, links, pin dates, the first action. Under the Graphite
  accent (the owner's setting) the accent is a grey that reads as disabled,
  so this text falls back to the label colour there and keeps its weight or
  face (`Theme.Color.accentText`).
- **Junk and warnings:** system orange, darkened in light so it reads as
  text, with a 14 or 16% fill behind "Choose who this is from". **Failures:**
  system red, only for what failed. **Search matches:** system yellow at 45%
  (light) or 36% (dark) under the text's own colour, white at 28% on a
  selected row.
- **Toast:** an inverted capsule, dark on a light panel and light on a dark
  one, with "Take back Z" as a capsule inside it.

## Drawn parts

- **`PanelButton`** is every button: action bar (plain, or accent and
  semibold for the first), composer (filled, or accent-filled for Send),
  chips (capsule, accent when on), the search bar's Files and Write, and the
  warning From. It is drawn by hand: one view, measured once per title.
- **`KeyCap`** draws a key hint as a small cap after a title ("Put away ⌫"),
  and `KeyHintView` draws the caption's "Esc hide".
- **`PanelRowView`** draws the selection for the list, the board and the
  results. The tables use the plain style, and the cells place their own
  text on the 16-point edge.

## The caption is 32 points, not 28

With no search bar (the letter a notification opened, new mail), the
caption is the top of the panel and sits in the hidden title bar's 32-point
strip. A list whose top reaches into that strip gets macOS 26's scroll edge
effect: a blur over its first rows, which also blanked the offscreen render.
A 32-point caption keeps the body below the strip.[^renders]

## Cost

On the fake core (`measure.sh`), the wireframe build and this one are within
noise of each other. Key work per move, put-away, open, Tab and w, launch
(130-142 ms), idle memory (24-26 MB footprint) and the 9.4 MB bundle all
measure the same, and the material costs no measurable memory.[^measure]

## Not chosen

- **Letter:** opaque paper, New York for subjects and the letter, no row
  lines. Calm, but it reads as a mail app rather than a summoned tool.
- **Instrument:** dense ruled rows, a fixed time column, a colour dot per
  account, keycaps first. Shown, not chosen.
- **macOS 26 glass (`NSGlassEffectView`) instead of the popover material.**
  Possible; it is not used until its memory and speed are measured against
  the budgets.

[^owner]: The owner's answers in the design session of 2026-12-12
[^directions]: The three looks shown to the owner (prototypes/visual-directions.html)
[^spec]: Doormat spec, "Visual design"
[^theme]: apps/mac/Sources/Doormat/Theme.swift
[^renders]: Offscreen renders of every part in light and dark (PanelLayoutTests)
[^measure]: apps/mac/measure.sh on the fake core, before and after, 2026-12-12
