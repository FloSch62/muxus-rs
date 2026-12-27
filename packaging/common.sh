# Shared by build-deb.sh, build-rpm.sh, build-appimage.sh and release-feed.sh. Source it; do
# not run it.
#
# Inputs (environment):
#   MUXUS_BINARY       the release binary (default: $CARGO_TARGET_DIR or target, release/muxus)
#   MUXUS_VERSION      the package version (default: the workspace version)
#   MUXUS_PACKAGE_DIR  where packages go (default: packages/ next to the binary)

set -euo pipefail
umask 022

PACKAGING="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$PACKAGING/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"

VERSION="${MUXUS_VERSION:-$(sed -n 's/^version = "\(.*\)"$/\1/p' "$ROOT/Cargo.toml" | head -n 1)}"
BINARY="${MUXUS_BINARY:-${CARGO_TARGET_DIR:-$ROOT/target}/release/muxus}"
OUT="${MUXUS_PACKAGE_DIR:-$(dirname "$BINARY")/packages}"
ICON_SIZES=(16 24 32 48 64 128 256 512 1024)

die() {
    echo "error: $*" >&2
    exit 1
}

[ -n "$VERSION" ] || die "could not read the version from $ROOT/Cargo.toml"
[ -x "$BINARY" ] || die "no release binary at $BINARY (cargo build --release -p muxus-app)"
# Absolute, both: dpkg-shlibdeps and rpmbuild work from folders of their own, and a relative
# MUXUS_PACKAGE_DIR (the workflow's `dist`) would name nothing there.
BINARY="$(cd "$(dirname "$BINARY")" && pwd)/$(basename "$BINARY")"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"

# Node-style CPU name for file names (matches the release feeds), Debian and RPM architecture.
case "$(uname -m)" in
    x86_64) ARCH_FILE=x86_64; DEB_ARCH=amd64; RPM_ARCH=x86_64; RUST_TARGET=x86_64-unknown-linux-gnu ;;
    aarch64) ARCH_FILE=arm64; DEB_ARCH=arm64; RPM_ARCH=aarch64; RUST_TARGET=aarch64-unknown-linux-gnu ;;
    *) die "unsupported architecture $(uname -m)" ;;
esac

# What the packages say Muxus is.
SUMMARY="SSH, Telnet & serial client"
DESCRIPTION="Muxus desktop app: SSH, Telnet, serial, SFTP, RDP and VNC sessions in tabs and
split panes, with saved hosts, tunnels, workspaces and session history."

# Whether a binary was built with the `webview` feature: it then links WebKitGTK 4.1.
links_webkit() {
    command -v readelf >/dev/null 2>&1 || die "readelf is not installed (binutils)"
    LC_ALL=C readelf -d "$1" | grep -q 'libwebkit2gtk-4\.1'
}

# The desktop file with its Exec line filled in.
desktop_file() {
    local exec="$1" dest="$2"
    sed "s|@EXEC@|$exec|" "$PACKAGING/linux/muxus.desktop" > "$dest"
    chmod 0644 "$dest"
    if command -v desktop-file-validate >/dev/null 2>&1; then
        desktop-file-validate "$dest"
    fi
}

# hicolor icons under <root>/usr/share/icons.
install_icons() {
    local root="$1" size
    for size in "${ICON_SIZES[@]}"; do
        install -D -m 0644 "$PACKAGING/linux/icons/${size}x${size}.png" \
            "$root/usr/share/icons/hicolor/${size}x${size}/apps/muxus.png"
    done
}

# License and attribution files into <dir>: Muxus' own license and notice, the attribution of
# bundled assets, the font and icon licenses, and every linked crate's license.
install_licenses() {
    local dir="$1"
    mkdir -p "$dir"
    install -m 0644 "$ROOT/LICENSE" "$dir/LICENSE"
    install -m 0644 "$ROOT/NOTICE" "$dir/NOTICE"
    install -m 0644 "$ROOT/ATTRIBUTION.md" "$dir/ATTRIBUTION.md"
    local license
    for license in "$ROOT"/assets/fonts/*-LICENSE.txt "$ROOT"/assets/icons/LICENSE-*.txt; do
        [ -f "$license" ] && install -m 0644 "$license" "$dir/$(basename "$license")"
    done
    # A binary built with the `webview` feature also links wry, tao and the GTK bindings.
    local features="" list="$OUT/THIRD_PARTY_LICENSES.txt"
    if links_webkit "$BINARY"; then
        features="muxus-app/webview"
        list="$OUT/THIRD_PARTY_LICENSES-webview.txt"
        # The containerlab viewer the topology window serves is built into such a binary.
        install -m 0644 "$ROOT/crates/muxus-webview/assets/clab-viewer/LICENSE" \
            "$dir/clab-viewer-LICENSE.txt"
    fi
    if [ ! -f "$list" ] || [ "$ROOT/Cargo.lock" -nt "$list" ]; then
        python3 -I "$PACKAGING/third_party_licenses.py" "$list" --target "$RUST_TARGET" --features "$features"
    fi
    install -m 0644 "$list" "$dir/THIRD_PARTY_LICENSES.txt"
}

# What the Debian and the RPM package install, laid out like the Electron packages so either
# replaces the other: /opt/Muxus/muxus (linux/postinst links /usr/bin/muxus to it through
# update-alternatives), muxus.desktop (also offered for ssh:// and telnet:// links), hicolor
# icons, and beside the program its license, NOTICE and the licenses of what it bundles.
install_package_tree() {
    local root="$1"
    rm -rf "$root"
    mkdir -p "$root/opt/Muxus" "$root/usr/share/applications"
    install -m 0755 "$BINARY" "$root/opt/Muxus/muxus"
    desktop_file /opt/Muxus/muxus "$root/usr/share/applications/muxus.desktop"
    install_icons "$root"
    install_licenses "$root/opt/Muxus"
}

# Base64 SHA-512 and size of a file, as release feeds list them.
feed_entry() {
    python3 -I - "$1" <<'PY'
import base64, hashlib, os, sys
path = sys.argv[1]
digest = hashlib.sha512()
with open(path, "rb") as handle:
    for chunk in iter(lambda: handle.read(1 << 20), b""):
        digest.update(chunk)
print(base64.b64encode(digest.digest()).decode(), os.path.getsize(path))
PY
}
