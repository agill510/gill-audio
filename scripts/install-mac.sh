#!/bin/bash
# Builds Gill Audio on this Mac, puts it in Applications and opens it.
#
#   scripts/install-mac.sh             the app
#   scripts/install-mac.sh --plugins   the app, and the Gill plugins (VST3 and AU; needs CMake)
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
    # Quit the copy that's running, and wait until it has really gone (opening the new one while
    # the old is still closing makes macOS fail with error -600).
    osascript -e 'quit app "Gill Audio"' >/dev/null 2>&1 || true

    for _ in $(seq 1 50); do
        pgrep -f "Gill Audio.app/Contents/MacOS" >/dev/null || break
        sleep 0.1
    done

    pkill -f "Gill Audio.app/Contents/MacOS" 2>/dev/null || true
    rm -rf "/Applications/Gill Audio.app"
fi

cp -R "target/Gill Audio.app" /Applications/
# So Finder and the Dock pick up the icon rather than one they remember.
touch "/Applications/Gill Audio.app"
echo "Installed: /Applications/Gill Audio.app"

if [[ "${1:-}" == "--plugins" ]]; then
    if ! command -v cmake >/dev/null 2>&1; then
        echo "The plugins need CMake: install it from https://cmake.org/download (or: brew install cmake), then run this again." >&2
        exit 1
    fi

    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    echo "Building the Gill plugins (the first time downloads JUCE and takes a while)..."
    cmake -S plugins -B plugins/build -DCMAKE_BUILD_TYPE=Release
    cmake --build plugins/build --config Release --parallel

    # The same plugins under their old names (AG-EQ..., and AG-Tune): gone, so DAWs don't list each one twice.
    for name in EQ Compressor Limiter Saturator Delay PolyChorus Reverb Convolver Tune; do
        rm -rf "$HOME/Library/Audio/Plug-Ins/VST3/AG-$name.vst3" "$HOME/Library/Audio/Plug-Ins/Components/AG-$name.component"
    done
    echo "Installed the plugins in ~/Library/Audio/Plug-Ins (VST3 and Components). Rescan them in your DAW."
fi

# Let macOS notice the new copy, then open it (once more after a moment if it's slow to).
sleep 1
if ! open "/Applications/Gill Audio.app" 2>/dev/null; then
    sleep 2
    open "/Applications/Gill Audio.app" || echo "Open Gill Audio from your Applications folder."
fi
