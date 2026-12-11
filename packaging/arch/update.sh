#!/usr/bin/env bash
# Points the PKGBUILD at a published release and refreshes the checksum and .SRCINFO.
#   packaging/arch/update.sh 0.1.6
set -euo pipefail
v=${1:?version, e.g. 0.1.6}
dir=$(cd "$(dirname "$0")" && pwd)
url="https://github.com/isolonenko/budz/releases/download/v$v/GameBudz-linux-amd64.deb"
sum=$(curl -fsSL "$url" | shasum -a 256 | cut -d' ' -f1)
sed -i.bak -e "s/^pkgver=.*/pkgver=$v/" -e "s/^pkgrel=.*/pkgrel=1/" \
  -e "s/^sha256sums=.*/sha256sums=('$sum')/" "$dir/PKGBUILD" && rm "$dir/PKGBUILD.bak"
cat > "$dir/.SRCINFO" <<SRC
pkgbase = gamebudz-bin
	pkgdesc = Voice and chat for friends who game: peer-to-peer, end-to-end encrypted
	pkgver = $v
	pkgrel = 1
	url = https://budz.win
	arch = x86_64
	license = MIT
	depends = alsa-lib
	depends = libxkbcommon
	depends = libxkbcommon-x11
	depends = wayland
	depends = vulkan-icd-loader
	depends = fontconfig
	depends = freetype2
	depends = libx11
	depends = libxcb
	depends = pipewire
	depends = mesa
	provides = gamebudz
	conflicts = gamebudz
	source = GameBudz-$v.deb::$url
	sha256sums = $sum

pkgname = gamebudz-bin
SRC
echo "PKGBUILD and .SRCINFO updated to $v ($sum)"
