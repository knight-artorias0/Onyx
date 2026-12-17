#!/bin/sh
# Build an unsigned or Developer ID signed ONYX.app and DMG on macOS.
# Usage:
#   packaging/macos/build-dmg.sh
#   CODESIGN_IDENTITY="Developer ID Application: Example (TEAMID)" \
#     packaging/macos/build-dmg.sh
set -eu

ROOT="$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)"
cd "$ROOT"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
DIST="$ROOT/dist"
APP="$DIST/ONYX.app"

cargo build --release --locked
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
install -m 0755 target/release/onyx "$APP/Contents/MacOS/onyx"
install -m 0644 packaging/macos/Info.plist "$APP/Contents/Info.plist"

if [ -n "${CODESIGN_IDENTITY:-}" ]; then
    codesign --force --deep --options runtime --timestamp \
        --sign "$CODESIGN_IDENTITY" "$APP"
    codesign --verify --deep --strict --verbose=2 "$APP"
fi

rm -f "$DIST/ONYX-${VERSION}.dmg"
hdiutil create -volname "ONYX" -srcfolder "$APP" -ov -format UDZO \
    "$DIST/ONYX-${VERSION}.dmg"

if [ -n "${CODESIGN_IDENTITY:-}" ]; then
    codesign --force --timestamp --sign "$CODESIGN_IDENTITY" "$DIST/ONYX-${VERSION}.dmg"
fi

echo "Created $DIST/ONYX-${VERSION}.dmg"
