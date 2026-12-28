---
type: Decision
title: The app icon is the letter slot, a green door with a face made of a brass letter plate, kept as an Icon Composer document and compiled by the build script; the menu-bar glyph is the same face drawn in code
description: Out of five concepts the owner chose the letter slot on 2026-12-28 (a front door whose letter plate and two screws make a face, a letter coming out as its tongue); it is a layered .icon document with its own dark colours, compiled by actool into Assets.car and AppIcon.icns without an Xcode project (--skip-app-store-deployment keeps it at 0.3 MB instead of 2.1 MB), and the menu-bar glyph is an 18-point template image drawn with the clear blend mode, because CGPath subtraction cost 0.2 MB at launch; neither changes launch time or memory measurably. An ad-hoc-signed app may still get a blank icon on banners, reported by others and not checked here.
tags: [design, icon, menu-bar, liquid-glass, actool, notifications, ad-hoc-signing, mac, decision]
status: stable
generated: { by: claude-code/opus-5-6, at: "2026-12-28T08:00:00+02:00" }
sources:
  - id: owner
    resource: The owner's choice in the icon design session of 2026-12-28 ("first option is super dope")
    title: The owner's choice
  - id: source
    resource: apps/mac/Resources/AppIcon.icon
    title: The layered icon (Icon Composer document, SVG layers and icon.json)
  - id: glyph
    resource: apps/mac/Sources/Doormat/MenuBarGlyph.swift
    title: The menu-bar glyph
  - id: measure
    resource: The test builds before and after on the fake core, runs alternated on 2026-12-28 (12 launches, 22 memory samples each); actool from Xcode 27.2
    title: Measurements of launch, memory and size
  - id: hig
    resource: https://developer.apple.com/design/human-interface-guidelines/app-icons
    title: Apple HIG, App icons (layers, shape, appearances)
  - id: shape
    resource: https://parakeet.co/blog/the-shape-of-apps
    title: "The Shape of Apps: the rounded square as canvas, not container"
  - id: noxcode
    resource: https://hendrik-erz.de/post/supporting-liquid-glass-icons-in-apps-without-xcode
    title: Building a .icon into an app without an Xcode project
  - id: bjango
    resource: https://bjango.com/articles/designingmenubarextras
    title: Designing macOS menu bar extras
  - id: blank
    resource: https://github.com/We-Are-PLEH/ouija/pull/6
    title: "Ouija: the banner's app icon stays blank in an ad-hoc-signed app on macOS 26.5.2, with the causes ruled out"
---

# Decision

The icon is a front door seen close up. The brass letter plate is a mouth, its
two screws are eyes, and the letter coming through is a tongue.[^owner] It
says "mail arrives at your door" without the envelope, paper plane or bird
that most mail apps use, and it still reads at 16 points, which matters most:
the app has no Dock icon, so it is seen on banners, in Finder, Spotlight and
System Settings.

macOS 26 puts every icon into the same rounded square, so the square is the
door itself rather than a frame around a symbol.[^shape]

## The icon

- **Source:** `AppIcon.icon`, which Icon Composer opens. It has three groups
  from back to front: the brass, the dark slots, the letter. The layers are
  plain full-square SVG shapes; the system adds the corners, the highlights
  and the shadows, so none are drawn.[^source][^hig]
- **Appearances:** the dark one has its own door and brass colours. Tinted and
  clear are left to the system.
- **The slot's dark is a layer over the letter's top end.** Without it the
  glass highlight along the letter's top edge shows, and the letter looks
  stuck on the door instead of coming out of it.

## Building it

`build-app.sh` runs `actool` on the `.icon` and gets `Assets.car` and
`AppIcon.icns`; `Info.plist` names them in `CFBundleIconName` and
`CFBundleIconFile`. No Xcode project is needed, but Xcode is.[^noxcode]

`actool` gets full paths. It hands the work to a background process shared by
every checkout, and that process reads relative paths from the folder it was
first started in: with relative ones a build in one worktree wrote its icon
into another checkout's app and broke that app's signature.

`--skip-app-store-deployment` leaves out flat 1024-pixel copies:
`Assets.car` is 0.28 MB instead of 2.05 MB. One flat 512-pixel copy stays
(0.24 MB of it) and no option tried removes it.[^measure]

## The menu-bar glyph

An 18-point template image, so the menu bar colours it, with the counts as
the button's title.[^glyph][^bjango] Junk is named in the title and is never
only a number. The button holds one image, so for a sync problem the glyph
and the warning symbol are one wider image.

The letter is out only while the inbox count is above zero, so the clean mat
shows at a glance (the owner asked for it on 2026-12-28). Junk alone leaves it
in: junk stays unread for weeks and would keep the letter out for good, and it
has its own number.[^glyph]

It is drawn in code with its gaps cut by the clear blend mode. The same shape
built with `CGPath` union and subtraction used about 0.2 MB more memory at
launch; this one measures the same as the build with no glyph (24.2 MB idle
in both).[^measure] Launch to ready is within noise.

## Open: the icon on banners

Another project measured a blank app icon on banners for an ad-hoc-signed app
on macOS 26.5.2 with a correct `Assets.car`, and ruled out caches, location
and bundle identifier; signing was the one cause left, untested.[^blank]
Doormat is ad-hoc signed too, and its banner has not been seen with the icon
yet.

## Not chosen

One letter on a coir mat; a woven mat whose stripes fold into an envelope;
light under a door with a letter pushed through; a hedgehog boot brush with a
letter in its bristles.

[^owner]: The owner's choice in the icon design session of 2026-12-28
[^source]: apps/mac/Resources/AppIcon.icon
[^glyph]: apps/mac/Sources/Doormat/MenuBarGlyph.swift
[^measure]: Test builds before and after on the fake core, 2026-12-28
[^hig]: Apple HIG, App icons
[^shape]: The Shape of Apps (Parakeet)
[^noxcode]: Building a .icon without an Xcode project
[^bjango]: Designing macOS menu bar extras
[^blank]: Ouija pull request 6
