#!/usr/bin/env bash
# Install a Linux package on clean systems and start Muxus there. The package is built on one
# distribution; a library another one does not have, or has under another name, shows here
# and nowhere else.
#
#   packaging/verify-package.sh PACKAGE.deb|PACKAGE.rpm [IMAGE...]
#
# Without images: Debian and Ubuntu for a .deb; Fedora, Rocky Linux and openSUSE for an .rpm.
# In a fresh container of each image:
#   1. the system's package manager installs the package with what it depends on and nothing
#      it only recommends;
#   2. /usr/bin/muxus, the desktop file, the icon, the license, NOTICE and the licenses of
#      what the program is built from are there, every library the program links is found,
#      and `muxus --version` names the package's version;
#   3. Muxus starts on an X display and must show its window and draw into it, with the
#      renderer the package's dependencies brought (no graphics driver is installed for the
#      test), and every library it asks the loader for while it runs must have come with
#      those dependencies;
#   4. the package is removed and leaves neither /usr/bin/muxus nor the program.
#
# With MUXUS_VERIFY_RECOMMENDS=1 the recommended packages are installed too, as a desktop's
# package manager does: the Vulkan loader then, and with it whatever Vulkan driver the
# distribution recommends in turn.
#
# Needs docker. The display is an Xvfb in a container beside the tested ones (the image in
# MUXUS_VERIFY_DISPLAY_IMAGE, a Debian), so that the tested systems hold the package only.

set -euo pipefail

if [ "$#" -lt 1 ]; then
    echo "usage: $0 PACKAGE.deb|PACKAGE.rpm [IMAGE...]" >&2
    exit 2
fi
package="$(realpath "$1")"
shift
[ -f "$package" ] || { echo "error: no package at $package" >&2; exit 1; }
case "$package" in
    *.deb) kind=deb; images=(debian:13 ubuntu:24.04) ;;
    *.rpm) kind=rpm; images=(fedora:45 rockylinux/rockylinux:10 opensuse/tumbleweed:latest) ;;
    *) echo "error: $package is neither a .deb nor an .rpm" >&2; exit 2 ;;
esac
[ "$#" -eq 0 ] || images=("$@")
display_image="${MUXUS_VERIFY_DISPLAY_IMAGE:-debian:13-slim}"

id="muxus-verify-$$"
work="$(mktemp -d)"
cleanup() {
    local index
    for index in "${!images[@]}"; do
        docker rm --force "$id-$index" >/dev/null 2>&1 || true
    done
    docker rm --force "$id-display" >/dev/null 2>&1 || true
    docker volume rm --force "$id-x11" >/dev/null 2>&1 || true
    rm -rf -- "$work"
}
trap cleanup EXIT
chmod 755 "$work"
cp -- "$package" "$work/muxus.$kind"

# What runs inside a tested system, one step at a time.
cat > "$work/steps.sh" <<'STEPS'
set -euo pipefail
PATH="$PATH:/usr/sbin:/sbin"
state=/tmp/muxus-verify
mkdir -p "$state"
recommends="${MUXUS_VERIFY_RECOMMENDS:-}"

# Names the program asks the loader for and does without: the Vulkan loader, which the
# package only recommends, and the second name it tries for a library it has.
OPTIONAL="libvulkan.so.1 libEGL.so libwayland-client.so libwayland-egl.so"

retry() {
    local attempt
    for attempt in 1 2 3; do
        if "$@" > "$state/output" 2>&1; then return 0; fi
        [ "$attempt" -eq 3 ] || sleep 10
    done
    tail -n 30 "$state/output" >&2
    return 1
}

if command -v apt-get > /dev/null; then manager=apt
elif command -v dnf > /dev/null; then manager=dnf
elif command -v zypper > /dev/null; then manager=zypper
else echo "this system has no package manager the check knows" >&2; exit 1
fi

case "$1" in
install)
    case "$manager" in
        apt)
            export DEBIAN_FRONTEND=noninteractive
            retry apt-get update
            retry apt-get install --yes $([ -n "$recommends" ] || echo --no-install-recommends) /verify/muxus.deb
            version="$(dpkg-query -W -f '${Version}' muxus)"
            ;;
        dnf)
            # RHEL and its clones have WebKitGTK 4.1 in EPEL only; a package built with the
            # `webview` feature needs it, and whoever installs that package there needs EPEL.
            if grep -q '^ID_LIKE=.*rhel' /etc/os-release \
                && rpm -qp --requires /verify/muxus.rpm 2>/dev/null | grep -q 'libwebkit2gtk-4\.1'; then
                retry dnf install -y epel-release
                echo "EPEL enabled: WebKitGTK 4.1 comes from there"
            fi
            retry dnf install -y --nogpgcheck --setopt=install_weak_deps="$([ -n "$recommends" ] && echo True || echo False)" /verify/muxus.rpm
            version="$(rpm -q --qf '%{VERSION}' muxus)"
            ;;
        zypper)
            retry zypper --non-interactive install "$([ -n "$recommends" ] && echo --recommends || echo --no-recommends)" --allow-unsigned-rpm /verify/muxus.rpm
            version="$(rpm -q --qf '%{VERSION}' muxus)"
            ;;
    esac

    test "$(readlink -f /usr/bin/muxus)" = /opt/Muxus/muxus
    test -f /usr/share/applications/muxus.desktop
    test -f /usr/share/icons/hicolor/256x256/apps/muxus.png
    # Apache-2.0 section 4(d), and the licenses of what the program is built from, with the
    # texts the crates of the terminal engine leave out (packaging/licenses).
    for file in LICENSE NOTICE ATTRIBUTION.md THIRD_PARTY_LICENSES.txt; do
        test -s "/opt/Muxus/$file"
    done
    grep -q -- '^--- rio-LICENSE.txt ---$' /opt/Muxus/THIRD_PARTY_LICENSES.txt
    grep -q -- '^--- simdutf-library-LICENSE.txt ---$' /opt/Muxus/THIRD_PARTY_LICENSES.txt

    if ldd /opt/Muxus/muxus | grep "not found"; then
        echo "the program does not load" >&2
        exit 1
    fi
    # A pre-release has a tilde in an RPM version where the program has a hyphen.
    said="$(muxus --version)"
    if [ "$said" != "muxus ${version//\~/-}" ]; then
        echo "muxus --version says '$said'; the package is $version" >&2
        exit 1
    fi
    # What this system can load, with the package and what it depends on and nothing else.
    ldconfig -p | sed -n 's/^[[:space:]]*\([^ ]*\) (.*/\1/p' | sort -u > "$state/libraries"
    echo "installed $version"
    ;;

start)
    # Started detached, with DISPLAY set; the loader notes every library it is asked for.
    export HOME="$state/home" NO_AT_BRIDGE=1
    mkdir -p "$HOME"
    cd "$state"
    echo "$$" > "$state/pid"
    LD_DEBUG=files LD_DEBUG_OUTPUT="$state/ld" exec muxus > "$state/muxus.log" 2>&1
    ;;

log)
    cat "$state/muxus.log" 2>/dev/null || true
    ;;

loaded)
    if ! kill -0 "$(cat "$state/pid")" 2>/dev/null; then
        echo "Muxus did not keep running:" >&2
        cat "$state/muxus.log" >&2
        exit 1
    fi
    # "file=NAME [0];  dynamically loaded by muxus [0]": what the program itself asked for.
    # A library another library loads (EGL its driver) is that library's business.
    asked="$(cat "$state"/ld.* | sed -n 's/.*file=\([^ /]*\) \[0\];  dynamically loaded by \(.*\/\)\{0,1\}muxus \[0\]$/\1/p' | sort -u)"
    missing=""
    for name in $asked; do
        grep -qxF -- "$name" "$state/libraries" && continue
        case " $OPTIONAL " in *" $name "*) continue ;; esac
        missing="$missing $name"
    done
    if [ -n "$missing" ]; then
        echo "Muxus asks for$missing while it runs; the package's dependencies do not bring that" >&2
        exit 1
    fi
    echo "asked the loader for:" $asked
    ;;

remove)
    kill "$(cat "$state/pid")" 2>/dev/null || true
    case "$manager" in
        apt) retry apt-get remove --yes muxus ;;
        *) rpm -e muxus ;;
    esac
    test ! -e /usr/bin/muxus
    test ! -L /usr/bin/muxus
    test ! -e /opt/Muxus/muxus
    echo "removed"
    ;;
esac
STEPS

# The display: one Xvfb for each tested system, their sockets in a volume the tested
# containers mount. They share its IPC namespace too: Mesa's software renderer hands its
# pictures to the X server through shared memory.
docker volume create "$id-x11" >/dev/null
docker run --detach --name "$id-display" --ipc shareable \
    --volume "$id-x11:/tmp/.X11-unix" "$display_image" sleep infinity >/dev/null
docker exec "$id-display" sh -c '
    export DEBIAN_FRONTEND=noninteractive
    for attempt in 1 2 3; do
        apt-get update -qq && apt-get install -y -qq --no-install-recommends xvfb x11-utils x11-apps && exit 0
        sleep 10
    done
    exit 1' >"$work/display.log" 2>&1 || {
    cat "$work/display.log" >&2
    echo "error: the display container could not install Xvfb" >&2
    exit 1
}
for index in "${!images[@]}"; do
    docker exec --detach "$id-display" Xvfb ":$((index + 1))" -screen 0 1420x880x24 -ac -nolisten tcp
done

verify() {
    local index="$1" image="$2" name="$id-$1" display=":$(($1 + 1))" waited colours
    docker run --detach --name "$name" --ipc "container:$id-display" \
        --volume "$id-x11:/tmp/.X11-unix" --volume "$work:/verify:ro,z" "$image" sleep infinity >/dev/null
    docker exec --env "MUXUS_VERIFY_RECOMMENDS=${MUXUS_VERIFY_RECOMMENDS:-}" "$name" bash /verify/steps.sh install

    docker exec --detach --env "DISPLAY=$display" "$name" bash /verify/steps.sh start
    waited=0
    until docker exec "$id-display" xwininfo -display "$display" -root -tree 2>/dev/null \
        | grep -q '("muxus" "muxus")'; do
        waited=$((waited + 1))
        if [ "$waited" -ge 60 ]; then
            echo "Muxus showed no window within a minute:" >&2
            docker exec "$name" bash /verify/steps.sh log >&2
            return 1
        fi
        sleep 1
    done
    # An empty window is one colour; the start page is hundreds.
    waited=0
    while :; do
        colours="$(docker exec "$id-display" sh -c \
            "xwd -display $display -root -silent | tail -c 1000000 | od -An -v -tx1 -w3 | sort -u | wc -l")"
        [ "$colours" -le 16 ] || break
        waited=$((waited + 1))
        if [ "$waited" -ge 30 ]; then
            echo "Muxus opened a window and drew nothing into it:" >&2
            docker exec "$name" bash /verify/steps.sh log >&2
            return 1
        fi
        sleep 1
    done
    echo "a window, drawn ($colours colours)"

    docker exec "$name" bash /verify/steps.sh loaded
    docker exec "$name" bash /verify/steps.sh remove
}

pids=()
for index in "${!images[@]}"; do
    verify "$index" "${images[$index]}" > "$work/$index.log" 2>&1 &
    pids+=("$!")
done

failed=0
for index in "${!images[@]}"; do
    if wait "${pids[$index]}"; then result=OK; else result=FAILED; failed=1; fi
    echo "== $(basename "$package") on ${images[$index]}: $result"
    sed 's/^/   /' "$work/$index.log"
done
exit "$failed"
