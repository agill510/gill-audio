#!/bin/bash
# Builds "Gill Audio.app" in target/ (macOS). Pass --universal for one app that runs natively on
# both Apple Silicon and Intel Macs (needs: rustup target add aarch64-apple-darwin x86_64-apple-darwin).
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(sed -nE 's/^version = "([^"]+)"/\1/p' Cargo.toml | head -1)
# The build number, set by the GitHub build (it's also compiled into the app for its updater).
BUILD=${GILL_BUILD:-$VERSION}
APP="target/Gill Audio.app"

if [[ "${1:-}" == "--universal" ]]; then
    cargo build --release -p gill-audio --target aarch64-apple-darwin
    cargo build --release -p gill-audio --target x86_64-apple-darwin
    BINARY=target/gill-audio-universal
    lipo -create -output "$BINARY" target/aarch64-apple-darwin/release/gill-audio target/x86_64-apple-darwin/release/gill-audio
else
    cargo build --release -p gill-audio
    BINARY=target/release/gill-audio
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BINARY" "$APP/Contents/MacOS/Gill Audio"
cp crates/gill-app/assets/icon/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Gill Audio</string>
    <key>CFBundleDisplayName</key><string>Gill Audio</string>
    <key>CFBundleExecutable</key><string>Gill Audio</string>
    <key>CFBundleIconFile</key><string>AppIcon</string>
    <key>CFBundleIdentifier</key><string>com.gill.audio</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>${VERSION}</string>
    <key>CFBundleVersion</key><string>${BUILD}</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSMicrophoneUsageDescription</key><string>Gill Audio records from your microphone or audio interface.</string>
</dict>
</plist>
PLIST

# An ad-hoc signature, so macOS doesn't report the app as damaged.
codesign --force --deep --sign - "$APP"
echo "Built $APP"
