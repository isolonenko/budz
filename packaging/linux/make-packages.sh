#!/usr/bin/env bash
# Usage: make-packages.sh <binary> <version> <out-dir>
# Builds GameBudz-linux-x86_64.AppImage and GameBudz-linux-amd64.deb.
# Needs: rsvg-convert (librsvg2-bin), dpkg-deb, curl; downloads appimagetool.
set -euo pipefail
BIN=$1 VERSION=$2 OUT=$3
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
WORK=$(mktemp -d)
SVG="$ROOT/crates/app/assets/logo/gamebudz-icon-pair.svg"
mkdir -p "$OUT"

# ── AppImage ──
APPDIR="$WORK/GameBudz.AppDir"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/icons/hicolor/256x256/apps"
install -m755 "$BIN" "$APPDIR/usr/bin/gamebudz"
cp "$ROOT/packaging/linux/gamebudz.desktop" "$APPDIR/gamebudz.desktop"
rsvg-convert -w 256 -h 256 "$SVG" -o "$APPDIR/gamebudz.png"
cp "$APPDIR/gamebudz.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/gamebudz.png"
cat > "$APPDIR/AppRun" <<'RUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/gamebudz" "$@"
RUN
chmod +x "$APPDIR/AppRun"
TOOL="$WORK/appimagetool"
curl -fsSL -o "$TOOL" https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
chmod +x "$TOOL"
ARCH=x86_64 "$TOOL" --appimage-extract-and-run "$APPDIR" "$OUT/GameBudz-linux-x86_64.AppImage"

# ── .deb ──
DEB="$WORK/deb"
mkdir -p "$DEB/DEBIAN" "$DEB/usr/bin" "$DEB/usr/share/applications" "$DEB/usr/share/icons/hicolor/256x256/apps"
install -m755 "$BIN" "$DEB/usr/bin/gamebudz"
cp "$ROOT/packaging/linux/gamebudz.desktop" "$DEB/usr/share/applications/"
cp "$APPDIR/gamebudz.png" "$DEB/usr/share/icons/hicolor/256x256/apps/"
cat > "$DEB/DEBIAN/control" <<CTRL
Package: gamebudz
Version: $VERSION
Section: net
Priority: optional
Architecture: amd64
Depends: libasound2, libpipewire-0.3-0, libgbm1, libegl1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libvulkan1, libfontconfig1, libfreetype6, libx11-xcb1, libxcb1
Maintainer: GameBudz <noreply@budz.win>
Homepage: https://budz.win
Description: Voice and chat for friends who game
 Peer-to-peer, end-to-end encrypted voice and text for small friend groups.
CTRL
dpkg-deb --build --root-owner-group "$DEB" "$OUT/GameBudz-linux-amd64.deb"
echo "built packages in $OUT"
