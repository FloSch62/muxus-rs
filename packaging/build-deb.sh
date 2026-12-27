#!/usr/bin/env bash
# Build the Debian package from a release binary: the tree common.sh lays out
# (install_package_tree), which is the Electron package's, so either replaces the other.
#
#   CARGO_TARGET_DIR=target-release cargo build --release -p muxus-app --features webview
#   MUXUS_BINARY=target-release/release/muxus packaging/build-deb.sh
#
# Needs dpkg-deb (no root: --root-owner-group); dpkg-shlibdeps, when present, computes the
# library dependencies. The `webview` feature (saved web pages in Muxus windows) needs
# libwebkit2gtk-4.1-dev to build, and the package then depends on WebKitGTK 4.1.
# packaging/verify-package.sh installs the package on clean systems and starts Muxus there.

source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

PACKAGE_NAME="${MUXUS_DEB_NAME:-muxus}"
STAGE="$OUT/deb-root"
install_package_tree "$STAGE"
mkdir -p "$STAGE/DEBIAN"

# Debian's copyright file: Muxus' license, then a pointer to the full list.
DOC="$STAGE/usr/share/doc/$PACKAGE_NAME"
mkdir -p "$DOC"
{
    echo "Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/"
    echo "Upstream-Name: Muxus"
    echo "Source: https://github.com/FloSch62/muxus"
    echo
    echo "Files: *"
    echo "Copyright: 2026 Florian Schwarz"
    echo "License: Apache-2.0"
    sed '/./,$!d; s/^$/./; s/^/ /' "$ROOT/LICENSE"
    echo
    echo "Comment: Bundled fonts, icons and linked Rust crates keep their own licenses;"
    echo " see /opt/Muxus/ATTRIBUTION.md and /opt/Muxus/THIRD_PARTY_LICENSES.txt."
} > "$DOC/copyright"
chmod 0644 "$DOC/copyright"

# Library dependencies of the binary, then what it does not link and does not start without.
# Desktops have these, minimal systems may not:
#   libegl1             the renderer asks for Vulkan first and draws with OpenGL ES through EGL
#                       where no Vulkan driver answers; EGL brings Mesa and its software
#                       renderer along, so a window opens on every machine
#   libwayland-client0, libwayland-egl1
#                       loaded on a Wayland session
#   fonts-dejavu-core   DejaVu Sans Mono is the monospace font of the window's own texts, and
#                       DejaVu Sans one of the fonts GPUI falls back to: with none of those
#                       installed the program stops when it starts
#   xdg-utils           opens files and links, and registers Muxus for ssh:// and telnet://
# libvulkan1 is recommended: the renderer of choice where a Vulkan driver is installed.
DEPENDS="libc6, libgcc-s1, libstdc++6, libxcb1, libxkbcommon0, libxkbcommon-x11-0, zlib1g"
if command -v dpkg-shlibdeps >/dev/null 2>&1; then
    SHLIBS="$(mktemp -d)"
    mkdir -p "$SHLIBS/debian"
    printf 'Source: muxus\n\nPackage: muxus\nArchitecture: any\n' > "$SHLIBS/debian/control"
    if computed="$(cd "$SHLIBS" && dpkg-shlibdeps -O "$STAGE/opt/Muxus/muxus" 2>/dev/null)"; then
        DEPENDS="${computed#shlibs:Depends=}"
    fi
    rm -rf "$SHLIBS"
fi
DEPENDS="$DEPENDS, libegl1, libwayland-client0, libwayland-egl1, fonts-dejavu-core, xdg-utils"
# Built with the `webview` feature, `muxus --web-window` shows saved web pages with WebKitGTK
# 4.1 (its library and helper processes), which dpkg-shlibdeps names where the library is
# installed: on the machine that built the binary.
if links_webkit "$BINARY"; then
    case "$DEPENDS" in
        *libwebkit2gtk-4.1-0*) ;;
        *) DEPENDS="$DEPENDS, libwebkit2gtk-4.1-0, libgtk-3-0" ;;
    esac
fi

INSTALLED_SIZE="$(du -sk --exclude=DEBIAN "$STAGE" | cut -f1)"
cat > "$STAGE/DEBIAN/control" <<EOF
Package: $PACKAGE_NAME
Version: $VERSION
Architecture: $DEB_ARCH
Maintainer: Florian Schwarz <schwarz.flori.88@gmail.com>
Installed-Size: $INSTALLED_SIZE
Depends: $DEPENDS
Recommends: libvulkan1
Section: net
Priority: optional
Homepage: https://github.com/FloSch62/muxus
Description: $SUMMARY
$(sed 's/^/ /' <<<"$DESCRIPTION")
EOF
install -m 0755 "$PACKAGING/linux/postinst" "$STAGE/DEBIAN/postinst"
install -m 0755 "$PACKAGING/linux/postrm" "$STAGE/DEBIAN/postrm"

DEB="$OUT/muxus-$VERSION-linux-$DEB_ARCH.deb"
rm -f "$DEB"
dpkg-deb --root-owner-group -Zxz --build "$STAGE" "$DEB" >/dev/null
rm -rf "$STAGE"
echo "$DEB"
