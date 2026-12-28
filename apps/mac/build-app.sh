#!/bin/sh
# Builds Doormat.app: the Rust core (./build-core.sh), then the Swift package,
# wrapped as an agent app (LSUIElement, no Dock icon), ad-hoc signed, never
# notarized. Output: apps/mac/build/Doormat.app
#
#   ./build-app.sh            optimised build
#   ./build-app.sh debug      debug build (symbols, no optimisation)
#   ./build-app.sh --test     the test build instead: build/DoormatTest.app,
#                             bundle identifier local.doormat.test, named
#                             "Doormat Test" (add `debug` for a debug one)
#
# The test build exists so tests never use the owner's identity: macOS keeps
# notification permission, login items and preferences per bundle
# identifier, and a test bundle (any identifier but local.doormat) always
# runs on the in-memory notification centre and login item, the test hotkey
# ⌃⌥⇧⌘F19, and never the default store (see LaunchOptions.swift). The test
# scripts (measure.sh, test-flow.sh) run it, with --fake-notifications too.
#
# The app icon is the layered Icon Composer document Resources/AppIcon.icon,
# compiled by Xcode's actool into Contents/Resources (Assets.car and
# AppIcon.icns). Open it in Icon Composer to change it.
#
# Run it:  open build/Doormat.app                       (the real core, default store)
#          build/Doormat.app/Contents/MacOS/Doormat       (same, logging to the terminal)
#          build/Doormat.app/Contents/MacOS/Doormat --fake-core   (invented mail)
set -eu
cd "$(dirname "$0")"
config=release; test=0
for arg in "$@"; do
    case "$arg" in
        debug|release) config=$arg ;;
        --test) test=1 ;;
        *) echo "build-app.sh: unknown argument $arg" >&2; exit 2 ;;
    esac
done
# The Rust core first, as the local package Generated/DoormatCore (cargo
# builds only what changed). DOORMAT_SKIP_CORE=1 reuses the package as is.
if [ "${DOORMAT_SKIP_CORE:-}" = 1 ]; then
    [ -f Generated/DoormatCore/Package.swift ] || { echo "build-app.sh: no core package in Generated/; run without DOORMAT_SKIP_CORE" >&2; exit 1; }
else
    ./build-core.sh || { echo "build-app.sh: building the Rust core failed (above); the app needs it" >&2; exit 1; }
fi
swift build -c "$config" --product Doormat
bin="$(swift build -c "$config" --show-bin-path)/Doormat"
if [ "$test" = 1 ]; then app=build/DoormatTest.app; else app=build/Doormat.app; fi
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp Resources/Info.plist "$app/Contents/Info.plist"
if [ "$test" = 1 ]; then
    plutil -replace CFBundleIdentifier -string local.doormat.test "$app/Contents/Info.plist"
    plutil -replace CFBundleName -string "Doormat Test" "$app/Contents/Info.plist"
fi
cp "$bin" "$app/Contents/MacOS/Doormat"
# --skip-app-store-deployment leaves out flat 1024-pixel copies only the App
# Store reads: 0.3 MB instead of 2.1 MB. actool exits 0 on some errors, so
# the result is checked.
icon_log=build/icon.log
# Full paths: actool hands the work to a shared background process, which
# reads relative ones from the folder it was first started in, another
# checkout's perhaps.
xcrun actool "$PWD/Resources/AppIcon.icon" --compile "$PWD/$app/Contents/Resources" --app-icon AppIcon \
    --platform macosx --minimum-deployment-target 26.0 --skip-app-store-deployment \
    --output-partial-info-plist "$PWD/build/icon.plist" \
    --output-format human-readable-text --errors --warnings >"$icon_log" 2>&1 || true
[ -f "$app/Contents/Resources/Assets.car" ] || { cat "$icon_log" >&2; echo "build-app.sh: the app icon did not compile (above); it needs Xcode, not only the Command Line Tools" >&2; exit 1; }
if [ "$config" = release ]; then strip -x "$app/Contents/MacOS/Doormat"; fi
codesign --force --sign - --timestamp=none "$app"
echo "built $app ($(du -sh "$app" | cut -f1))"
