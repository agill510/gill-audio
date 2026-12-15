#!/bin/bash
# Makes "Gill-Audio.dmg" in dist/, to give to someone: the app, with a shortcut to Applications to
# drag it onto, and a note on opening it the first time.
#
#   scripts/make-dmg.sh               for Macs like this one (Apple Silicon)
#   scripts/make-dmg.sh --universal   for Apple Silicon and Intel Macs (slower to build, bigger)
#
# Run it on a Mac (it uses Apple's hdiutil). The app isn't signed with an Apple Developer ID, so
# macOS asks the person to allow it once (see the note in the disk image).
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "$(uname)" != "Darwin" ]]; then
    echo "This is for macOS." >&2
    exit 1
fi

if ! command -v cargo >/dev/null 2>&1 && [[ -f "$HOME/.cargo/env" ]]; then
    source "$HOME/.cargo/env"
fi

if ! command -v cargo >/dev/null 2>&1; then
    echo "Rust isn't installed: see the README's 'Run it on a Mac'." >&2
    exit 1
fi

VERSION=$(sed -nE 's/^version = "([^"]+)"/\1/p' Cargo.toml | head -1)

if [[ "${1:-}" == "--universal" ]]; then
    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    echo "Building Gill Audio for Apple Silicon and Intel Macs (this takes a few minutes)..."
    scripts/make-macos-app.sh --universal
else
    echo "Building Gill Audio..."
    scripts/make-macos-app.sh
fi

STAGING=$(mktemp -d)
trap 'rm -rf "$STAGING"' EXIT
cp -R "target/Gill Audio.app" "$STAGING/"
ln -s /Applications "$STAGING/Applications"

cat > "$STAGING/How to open Gill Audio.txt" <<NOTE
Gill Audio $VERSION

1. Drag Gill Audio onto the Applications folder.
2. Open Gill Audio from Applications. macOS will say it can't check it for malicious software
   (it isn't registered with Apple). Click Done.
3. Open System Settings > Privacy & Security, scroll down, and click "Open Anyway" next to
   Gill Audio. Confirm with your password or Touch ID.

From then on it opens like any other app. The first time you record, allow the microphone.
NOTE

mkdir -p dist
DMG="dist/Gill-Audio-$VERSION.dmg"
rm -f "$DMG"
echo "Making the disk image..."
hdiutil create -volname "Gill Audio" -srcfolder "$STAGING" -ov -format UDZO "$DMG" >/dev/null
echo
echo "Made $DMG ($(du -h "$DMG" | cut -f1))."
open -R "$DMG"
