#!/bin/sh
# Builds Doormat.app from the Swift package: an agent app (LSUIElement, no
# Dock icon), ad-hoc signed, never notarized. Output: apps/mac/build/Doormat.app
#
#   ./build-app.sh            optimised build
#   ./build-app.sh debug      debug build (symbols, no optimisation)
#
# Run it:  open build/Doormat.app --args --fake-core
#     or:  build/Doormat.app/Contents/MacOS/Doormat --fake-core   (logs to the terminal)
set -eu
cd "$(dirname "$0")"
config=${1:-release}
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
