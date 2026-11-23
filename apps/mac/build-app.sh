#!/bin/sh
# Builds Doormat.app: the Rust core (./build-core.sh), then the Swift package,
# wrapped as an agent app (LSUIElement, no Dock icon), ad-hoc signed, never
# notarized. Output: apps/mac/build/Doormat.app
#
#   ./build-app.sh            optimised build
#   ./build-app.sh debug      debug build (symbols, no optimisation)
#
# Run it:  open build/Doormat.app                       (the real core, default store)
#          build/Doormat.app/Contents/MacOS/Doormat       (same, logging to the terminal)
#          build/Doormat.app/Contents/MacOS/Doormat --fake-core   (invented mail)
set -eu
cd "$(dirname "$0")"
config=${1:-release}
# The Rust core first, as the local package Generated/DoormatCore (cargo
# builds only what changed). DOORMAT_SKIP_CORE=1 reuses the package as is.
if [ "${DOORMAT_SKIP_CORE:-}" = 1 ]; then
    [ -f Generated/DoormatCore/Package.swift ] || { echo "build-app.sh: no core package in Generated/; run without DOORMAT_SKIP_CORE" >&2; exit 1; }
else
    ./build-core.sh || { echo "build-app.sh: building the Rust core failed (above); the app needs it" >&2; exit 1; }
fi
swift build -c "$config" --product Doormat
bin="$(swift build -c "$config" --show-bin-path)/Doormat"
app=build/Doormat.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp Resources/Info.plist "$app/Contents/Info.plist"
cp "$bin" "$app/Contents/MacOS/Doormat"
if [ "$config" = release ]; then strip -x "$app/Contents/MacOS/Doormat"; fi
codesign --force --sign - --timestamp=none "$app"
echo "built $app ($(du -sh "$app" | cut -f1))"
