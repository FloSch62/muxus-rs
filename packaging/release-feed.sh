#!/usr/bin/env bash
# Write what a release carries beside the Linux packages built by build-appimage.sh,
# build-deb.sh and build-rpm.sh, under the names the Electron releases use:
#
#   latest-linux.yml       the feed the in-app updater reads (muxus_session::updater). The
#                          AppImage comes first, so clients that read only `path` update the
#                          AppImage; the packages a package manager installs are listed after.
#   SHA256SUMS-linux.txt   the checksums an install script compares a download with. The
#                          Electron release signs this file with its release key
#                          (SHA256SUMS-linux.txt.asc); no key is held here, so it is unsigned.
#
#   packaging/release-feed.sh [PACKAGE_DIR]

source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

DIR="${1:-$OUT}"
APPIMAGE="muxus-$VERSION-linux-$ARCH_FILE.AppImage"
DEB="muxus-$VERSION-linux-$DEB_ARCH.deb"
RPM="muxus-$VERSION-linux-$RPM_ARCH.rpm"
[ -f "$DIR/$APPIMAGE" ] || die "missing $DIR/$APPIMAGE"
FEED="$DIR/latest-linux.yml"
[ "$ARCH_FILE" = x86_64 ] || FEED="$DIR/latest-linux-$ARCH_FILE.yml"

{
    echo "version: \"$VERSION\""
    echo "files:"
    for file in "$APPIMAGE" "$DEB" "$RPM"; do
        [ -f "$DIR/$file" ] || continue
        read -r sha512 size < <(feed_entry "$DIR/$file")
        echo "  - url: \"$file\""
        echo "    sha512: \"$sha512\""
        echo "    size: $size"
    done
    read -r sha512 _ < <(feed_entry "$DIR/$APPIMAGE")
    echo "path: \"$APPIMAGE\""
    echo "sha512: \"$sha512\""
    echo "releaseDate: \"$(date -u +%Y-%m-%dT%H:%M:%S.000Z)\""
} > "$FEED"

SUMS="$DIR/SHA256SUMS-linux.txt"
[ "$ARCH_FILE" = x86_64 ] || SUMS="$DIR/SHA256SUMS-linux-$ARCH_FILE.txt"
(
    cd "$DIR"
    for file in "$APPIMAGE" "$DEB" "$RPM"; do
        [ -f "$file" ] && sha256sum -- "$file"
    done
) > "$SUMS"

echo "$FEED"
echo "$SUMS"
