#!/bin/bash
# Build DocBox.app and install it in /Applications.
#   ./make-app.sh               build + install
#   ./make-app.sh --no-install  build only (leaves the app in ./build)
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

echo "Building..."
mkdir -p build
swiftc -O -swift-version 5 helper/main.swift -o build/docbox-helper
cargo build --release

APP="build/DocBox.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/docbox "$APP/Contents/MacOS/docbox"
cp build/docbox-helper "$APP/Contents/MacOS/docbox-helper"
cp packaging/Info.plist "$APP/Contents/Info.plist"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
plutil -replace CFBundleShortVersionString -string "$VERSION" "$APP/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$VERSION" "$APP/Contents/Info.plist"

if [ -f packaging/icon-1024.png ]; then
  ICONSET="build/AppIcon.iconset"
  rm -rf "$ICONSET"; mkdir -p "$ICONSET"
  for s in 16 32 128 256 512; do
    sips -z $s $s packaging/icon-1024.png --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
    sips -z $((s*2)) $((s*2)) packaging/icon-1024.png --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
  done
  iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"
fi

# Same lasting certificate as Recipe Box, so the Keychain's "Always Allow" survives rebuilds.
IDENTITY="Recipe Box Developer"
if security find-identity -p codesigning 2>/dev/null | grep -q "\"$IDENTITY\""; then
    codesign --force --deep --sign "$IDENTITY" "$APP" >/dev/null
else
    codesign --force --deep --sign - "$APP" >/dev/null 2>&1 || true
fi
echo "Built $APP"

if [ "${1:-}" != "--no-install" ]; then
  pkill -x docbox 2>/dev/null && sleep 1 || true
  rm -rf "/Applications/DocBox.app"
  cp -R "$APP" /Applications/
  echo "Installed to /Applications/DocBox.app"
  # macOS prepares text recognition once for each new copy (about a minute): do it now, not during the first scan.
  echo "Getting text recognition ready (about a minute)..."
  /Applications/DocBox.app/Contents/MacOS/docbox-helper warmup >/dev/null || true
fi
