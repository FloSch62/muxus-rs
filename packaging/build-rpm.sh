#!/usr/bin/env bash
# Build the RPM package from a release binary, for Fedora, RHEL and its clones, and openSUSE:
# the tree common.sh lays out (install_package_tree), which is the Debian package's and the
# Electron package's, so either replaces the other.
#
#   cargo build --release -p muxus-app --features webview
#   packaging/build-rpm.sh
#
# Needs rpmbuild (the package `rpm` on Debian and Ubuntu, `rpm-build` elsewhere). The
# dependencies are libraries, not package names, which differ between Fedora, RHEL and
# openSUSE: rpmbuild reads the libraries the binary links from the binary itself, and the ones
# it loads at run time are named below. packaging/verify-package.sh installs the package on
# each of those systems and starts Muxus there.

source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

command -v rpmbuild >/dev/null 2>&1 || die "rpmbuild is not installed (rpm on Debian and Ubuntu, rpm-build elsewhere)"

PACKAGE_NAME="${MUXUS_RPM_NAME:-muxus}"
# A hyphen ends an RPM version; a pre-release sorts before its release with a tilde.
RPM_VERSION="${VERSION//-/\~}"
TOP="$OUT/rpm-build"
STAGE="$TOP/root"
RPM="$OUT/muxus-$VERSION-linux-$RPM_ARCH.rpm"
rm -rf "$TOP"
mkdir -p "$TOP"
install_package_tree "$STAGE"

# A maintainer script of the Debian package as an RPM scriptlet: the same text, without its
# first line, and with the percent signs rpmbuild would read as macros doubled.
scriptlet() {
    sed -e '1{/^#!/d}' -e 's/%/%%/g' "$1"
}

SPEC="$TOP/muxus.spec"
{
    cat <<EOF
Name: $PACKAGE_NAME
Version: $RPM_VERSION
Release: 1
Summary: $SUMMARY
License: Apache-2.0
URL: https://github.com/FloSch62/muxus
Vendor: Florian Schwarz <schwarz.flori.88@gmail.com>
Group: Applications/Internet
# The program is no library of anything else.
AutoProv: no
# What the binary links comes from the binary (AutoReq). What it does not link and does not
# start without; desktops have these, minimal systems may not:
#   libEGL              the renderer asks for Vulkan first and draws with OpenGL ES through EGL
#                       where no Vulkan driver answers
#   libwayland-client, libwayland-egl
#                       loaded on a Wayland session
#   DejaVu Sans Mono    the monospace font of the window's own texts, and DejaVu Sans, one of
#                       the fonts GPUI falls back to: with none of those installed the program
#                       stops when it starts. One package on openSUSE, two elsewhere.
#   xdg-utils           opens files and links, and registers Muxus for ssh:// and telnet://
# The Vulkan loader is recommended: the renderer of choice where a Vulkan driver is installed.
Requires: libEGL.so.1()(64bit)
Requires: libwayland-client.so.0()(64bit)
Requires: libwayland-egl.so.1()(64bit)
Requires: (dejavu-sans-mono-fonts or dejavu-fonts)
Requires: (dejavu-sans-fonts or dejavu-fonts)
Requires: xdg-utils
Recommends: libvulkan.so.1()(64bit)

%description
$DESCRIPTION

%install
mkdir -p %{buildroot}
cp -a "$STAGE/." %{buildroot}/

%post
set -- configure
EOF
    scriptlet "$PACKAGING/linux/postinst"
    cat <<EOF

%postun
# An update keeps the link: the count of installed copies is 0 when the package goes.
[ "\$1" = 0 ] || exit 0
set -- remove
EOF
    scriptlet "$PACKAGING/linux/postrm"
    cat <<EOF

%files
%defattr(-,root,root,-)
%dir /opt/Muxus
/opt/Muxus/muxus
EOF
    # Everything beside the program is a license or a notice.
    for file in "$STAGE"/opt/Muxus/*; do
        [ "$(basename "$file")" = muxus ] || echo "%license /opt/Muxus/$(basename "$file")"
    done
    echo "/usr/share/applications/muxus.desktop"
    for size in "${ICON_SIZES[@]}"; do
        echo "/usr/share/icons/hicolor/${size}x${size}/apps/muxus.png"
    done
} > "$SPEC"

# The binary is stripped and laid out already: no debug package, none of the distribution's
# own passes over the tree, no build-id links, and a payload every rpm since 4.14 reads,
# whichever system builds the package.
rm -f "$RPM"
rpmbuild -bb --target "$RPM_ARCH" \
    --define "_topdir $TOP" \
    --define "_rpmdir $OUT" \
    --define "_build_name_fmt $(basename "$RPM")" \
    --define "debug_package %{nil}" \
    --define "__os_install_post %{nil}" \
    --define "_build_id_links none" \
    --define "_binary_payload w6T0.xzdio" \
    "$SPEC" >"$TOP/rpmbuild.log" 2>&1 || {
    cat "$TOP/rpmbuild.log" >&2
    die "rpmbuild failed"
}
[ -f "$RPM" ] || die "rpmbuild wrote no $RPM"
rm -rf "$TOP"
echo "$RPM"
