#!/bin/bash
# Builds Gill Audio on this Mac, puts it in Applications and opens it.
#
#   scripts/install-mac.sh             the app
#   scripts/install-mac.sh --plugins   the app, and the AG plugins (VST3 and AU; needs CMake)
#
# Run it again after getting new code to update. An app built on your own Mac isn't blocked by
# macOS the way a downloaded one is.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "$(uname)" != "Darwin" ]]; then
    echo "This is for macOS." >&2
    exit 1
fi

if ! xcode-select -p >/dev/null 2>&1; then
    echo "First install Apple's command-line tools: run  xcode-select --install  then run this again." >&2
    exit 1
fi

# Rust installs into ~/.cargo; a Terminal opened before installing it doesn't know yet.
if ! command -v cargo >/dev/null 2>&1 && [[ -f "$HOME/.cargo/env" ]]; then
    source "$HOME/.cargo/env"
fi

if ! command -v cargo >/dev/null 2>&1; then
    echo "First install Rust: run this, press Enter at its question, then run this script again:" >&2
    echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
    exit 1
fi

echo "Building Gill Audio (the first time takes a few minutes)..."
scripts/make-macos-app.sh

if [[ -d "/Applications/Gill Audio.app" ]]; then
    osascript -e 'quit app "Gill Audio"' >/dev/null 2>&1 || true
    rm -rf "/Applications/Gill Audio.app"
fi

cp -R "target/Gill Audio.app" /Applications/
echo "Installed: /Applications/Gill Audio.app"

if [[ "${1:-}" == "--plugins" ]]; then
    if ! command -v cmake >/dev/null 2>&1; then
        echo "The plugins need CMake: install it from https://cmake.org/download (or: brew install cmake), then run this again." >&2
        exit 1
    fi

    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    echo "Building the AG plugins (the first time downloads JUCE and takes a while)..."
    cmake -S plugins -B plugins/build -DCMAKE_BUILD_TYPE=Release
    cmake --build plugins/build --config Release --parallel
    echo "Installed the plugins in ~/Library/Audio/Plug-Ins (VST3 and Components). Rescan them in your DAW."
fi

open "/Applications/Gill Audio.app"
