#!/usr/bin/env bash
# Build a directly installable Arch package (.pkg.tar.zst) from the release binary.
# cargo-packager's `pacman` format only emits a source PKGBUILD; this wraps the binary in a
# standard Arch package with .PKGINFO, .MTREE, desktop entry and icon.
set -euo pipefail

version="${1:?usage: build-pacman.sh VERSION [ARCH]}"
arch="${2:-$(uname -m)}"
bin="${BIN:-target/release/pi-client}"
[ -x "$bin" ] || { echo "missing release binary: $bin" >&2; exit 1; }
case "$arch" in
  x86_64|aarch64) ;;
  *) echo "unsupported Arch architecture: $arch" >&2; exit 1 ;;
esac
for tool in bsdtar tar zstd; do
  command -v "$tool" >/dev/null 2>&1 || { echo "missing required tool: $tool" >&2; exit 1; }
done

# Package files must be owned by root; use fakeroot like makepkg when running unprivileged.
if [ "$(id -u)" -ne 0 ] && command -v fakeroot >/dev/null 2>&1; then
  if [ "${PI_PACMAN_UNDER_FAKEROOT:-0}" != "1" ]; then
    PI_PACMAN_UNDER_FAKEROOT=1 exec fakeroot -- "$0" "$@"
  fi
fi

topdir="$(mktemp -d)"
trap 'rm -rf "$topdir"' EXIT
pkgdir="$topdir/pkg"
install -Dm755 "$bin" "$pkgdir/usr/bin/pi-client"
install -Dm644 apps/desktop/assets/icon.png \
  "$pkgdir/usr/share/icons/hicolor/256x256/apps/pi-rune.png"
mkdir -p "$pkgdir/usr/share/applications"
cat > "$pkgdir/usr/share/applications/pi-rune.desktop" <<'DESKTOP'
[Desktop Entry]
Name=pi-rune
Comment=A native desktop client for pi coding agent
Exec=pi-client
Icon=pi-rune
Terminal=false
Type=Application
Categories=Development;
DESKTOP
chmod 644 "$pkgdir/usr/share/applications/pi-rune.desktop"

size="$(du -sk "$pkgdir" | awk '{print $1 * 1024}')"
builddate="$(date +%s)"
cat > "$pkgdir/.PKGINFO" <<PKGINFO
pkgname = pi-rune
pkgbase = pi-rune
pkgver = ${version}-1
pkgdesc = A native desktop client for pi coding agent
url = https://github.com/xiyeming/pi-rune
builddate = ${builddate}
packager = xiyeming
size = ${size}
arch = ${arch}
license = MIT
depend = glibc
depend = fontconfig
depend = libxkbcommon
depend = wayland
depend = libx11
depend = libxcb
depend = dbus
depend = systemd-libs
depend = bubblewrap
PKGINFO

# Same .MTREE format makepkg writes: gzip-compressed mtree listing of package files.
(
  cd "$pkgdir"
  bsdtar -czf .MTREE --format=mtree \
    --options='!all,use-set,type,uid,gid,mode,time,size,md5,sha256,link' \
    .PKGINFO usr
)

mkdir -p dist
out="dist/pi-rune-${version}-1-${arch}.pkg.tar.zst"
tmpout="$topdir/out.pkg.tar.zst"
(
  cd "$pkgdir"
  tar --owner=0 --group=0 --numeric-owner -cf - .PKGINFO .MTREE usr | zstd -q -T0 -c > "$tmpout"
)
mv "$tmpout" "$out"
ls -lh "$out"
