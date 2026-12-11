#!/usr/bin/env bash
# Usage: make-dmg.sh <universal-binary> <version> <out.dmg>
# Needs: rsvg-convert (brew install librsvg), iconutil, hdiutil.
set -euo pipefail
BIN=$1 VERSION=$2 OUT=$3
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
WORK=$(mktemp -d)
APP="$WORK/GameBudz.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/budz"
sed "s/__VERSION__/$VERSION/g" "$ROOT/packaging/macos/Info.plist" > "$APP/Contents/Info.plist"

ICONSET="$WORK/GameBudz.iconset"
mkdir -p "$ICONSET"
SVG="$ROOT/crates/app/assets/logo/gamebudz-icon-pair.svg"
render() { # render <size> <out.png>
  if command -v rsvg-convert >/dev/null; then
    rsvg-convert -w "$1" -h "$1" "$SVG" -o "$2"
  else
    # Fallback without librsvg: Quick Look renders SVG, sips resizes.
    [[ -f "$WORK/master.png" ]] || { qlmanage -t -s 1024 -o "$WORK" "$SVG" >/dev/null 2>&1; mv "$WORK/$(basename "$SVG").png" "$WORK/master.png"; }
    sips -z "$1" "$1" "$WORK/master.png" --out "$2" >/dev/null
  fi
}
for s in 16 32 128 256 512; do
  render $s "$ICONSET/icon_${s}x${s}.png"
  render $((s*2)) "$ICONSET/icon_${s}x${s}@2x.png"
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/GameBudz.icns"

# Ad-hoc signature so the bundle is internally consistent (not a Developer ID).
codesign --force --deep --sign - "$APP"

STAGE="$WORK/dmg"
mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
# Size the image explicitly: hdiutil's estimate can come out too small on
# newer macOS ("No space left on device"). App size + 25% + 20 MB headroom.
SIZE_MB=$(( $(du -sm "$STAGE" | cut -f1) * 125 / 100 + 20 ))
hdiutil create -volname GameBudz -srcfolder "$STAGE" -fs HFS+ -size "${SIZE_MB}m" -ov -format UDZO "$OUT"
echo "built $OUT"
