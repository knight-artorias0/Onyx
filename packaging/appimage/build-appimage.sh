#!/bin/sh
# Build an ONYX AppImage from the repository root.
# Requires: cargo, appimagetool (on PATH or APPIMAGETOOL=/path/to/appimagetool).
set -eu

ROOT="$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)"
cd "$ROOT"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
TOOL="${APPIMAGETOOL:-appimagetool}"
DIST="$ROOT/dist"
APPDIR="$DIST/ONYX.AppDir"

cargo build --release --locked
rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" \
         "$APPDIR/usr/share/applications" \
         "$APPDIR/usr/share/icons/hicolor/scalable/apps"

install -m 0755 target/release/onyx "$APPDIR/usr/bin/onyx"
install -m 0644 packaging/linux/dev.onyx.onyx.desktop \
    "$APPDIR/usr/share/applications/dev.onyx.onyx.desktop"
install -m 0644 assets/onyx.svg \
    "$APPDIR/usr/share/icons/hicolor/scalable/apps/onyx.svg"
cp assets/onyx.svg "$APPDIR/onyx.svg"
cp assets/onyx.svg "$APPDIR/.DirIcon"

cat > "$APPDIR/AppRun" <<'APPRUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/onyx" "$@"
APPRUN
chmod 0755 "$APPDIR/AppRun"

cat > "$APPDIR/dev.onyx.onyx.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=ONYX
Comment=Raw USB imaging utility
Exec=onyx
Icon=onyx
Terminal=false
Categories=Utility;System;
StartupNotify=true
DESKTOP

mkdir -p "$DIST"
"$TOOL" --no-appstream "$APPDIR" "$DIST/ONYX-${VERSION}-x86_64.AppImage"
echo "Created $DIST/ONYX-${VERSION}-x86_64.AppImage"
