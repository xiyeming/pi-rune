#!/usr/bin/env bash
# Build a .rpm for the current Linux architecture from the release binary.
# cargo-packager 0.11.x has no rpm format, so rpmbuild wraps the binary directly.
set -euo pipefail

version="${1:?usage: build-rpm.sh VERSION [ARCH]}"
arch="${2:-$(uname -m)}"
bin="target/release/pi-client"
[ -x "$bin" ] || { echo "missing release binary: $bin" >&2; exit 1; }

topdir="$(mktemp -d)"
trap 'rm -rf "$topdir"' EXIT
mkdir -p "$topdir"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
mkdir -p "$topdir/SOURCES/pi-rune-${version}/usr/bin" \
         "$topdir/SOURCES/pi-rune-${version}/usr/share/applications" \
         "$topdir/SOURCES/pi-rune-${version}/usr/share/icons/hicolor/256x256/apps"

install -m 755 "$bin" "$topdir/SOURCES/pi-rune-${version}/usr/bin/pi-client"
install -m 644 apps/desktop/assets/icon.png \
  "$topdir/SOURCES/pi-rune-${version}/usr/share/icons/hicolor/256x256/apps/pi-rune.png"
cat > "$topdir/SOURCES/pi-rune-${version}/usr/share/applications/pi-rune.desktop" <<'DESKTOP'
[Desktop Entry]
Name=pi-rune
Comment=A native desktop client for pi coding agent
Exec=pi-client
Icon=pi-rune
Terminal=false
Type=Application
Categories=Development;
DESKTOP

tar -C "$topdir/SOURCES" -czf "$topdir/SOURCES/pi-rune-${version}.tar.gz" "pi-rune-${version}"

cat > "$topdir/SPECS/pi-rune.spec" <<SPEC
Name: pi-rune
Version: ${version}
Release: 1
Summary: A native desktop client for pi coding agent
License: MIT
URL: https://github.com/xiyeming/pi-rune
Source0: pi-rune-${version}.tar.gz
BuildArch: ${arch}
Requires: fontconfig
Requires: bubblewrap

%define __os_install_post %{nil}
%define debug_package %{nil}

%description
A native desktop client for pi coding agent built with Rust and Rune.

%prep
%setup -q

%install
cp -a usr %{buildroot}/

%files
/usr/bin/pi-client
/usr/share/applications/pi-rune.desktop
/usr/share/icons/hicolor/256x256/apps/pi-rune.png
SPEC

rpmbuild --define "_topdir $topdir" --define "_rpmdir $(pwd)/dist" -bb "$topdir/SPECS/pi-rune.spec"
# rpmbuild writes into an arch subdirectory; move the rpm up to dist/ for the upload step.
if [ -f "dist/${arch}/pi-rune-${version}-1.${arch}.rpm" ]; then
  mv "dist/${arch}/pi-rune-${version}-1.${arch}.rpm" dist/
  rmdir "dist/${arch}" 2>/dev/null || true
fi
ls -1 dist/*.rpm
