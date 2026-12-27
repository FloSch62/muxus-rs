#!/usr/bin/env bash
# Run a program of this checkout on a machine without a single font: a Debian container with
# the libraries the app links and loads, and no font file. The program draws on the X display
# of the caller, so a picture of the app there is
#
#   hack/xshot.sh out.png -- hack/nofonts.sh target/debug/muxus
#
# The app has to start and draw its text from the fonts it carries (assets/fonts); what the
# picture lacks against one taken on a desktop are the glyphs those fonts do not have.
# MUXUS_*, GPUI_* and RUST_BACKTRACE are handed on. The image is built on first use.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
image=muxusrs-nofonts
bin="$(realpath "$1")"; shift
if ! docker image inspect "$image" >/dev/null 2>&1; then
  docker build -t "$image" - >&2 <<'EOF'
FROM debian:13-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      libxcb1 libxkbcommon0 libxkbcommon-x11-0 libvulkan1 mesa-vulkan-drivers libstdc++6 \
    && rm -rf /var/lib/apt/lists/* /usr/share/fonts /usr/local/share/fonts /usr/share/X11/fonts /etc/fonts \
    && ! dpkg -l | grep -qi '^ii *fonts-' \
    && test -z "$(find / -xdev \( -iname '*.ttf' -o -iname '*.otf' -o -iname '*.ttc' -o -iname '*.pfb' -o -iname '*.pcf*' -o -iname '*.woff*' \) -print -quit)"
EOF
fi
# A debug build reads its icons and pictures from the source tree and the registry (a release
# build carries them). Neither is a place the text system looks for fonts in. The caller's
# HOME may be a scratch one (xshot.sh): the registry is the user's.
registry="$(getent passwd "$(id -u)" | cut -d: -f6)/.cargo/registry/src"
mounts=(-v "$bin":/app/bin:ro -v "$here":"$here":ro)
[[ ! -d "$registry" ]] || mounts+=(-v "$registry":"$registry":ro)
envs=()
while IFS='=' read -r key value; do
  case "$key" in MUXUS_*|GPUI_*|RUST_BACKTRACE) envs+=(-e "$key=$value") ;; esac
done < <(env)
# Xvfb listens on an abstract socket, which is the host's network namespace.
exec docker run --rm --network host --user "$(id -u):$(id -g)" \
  -e DISPLAY="$DISPLAY" -e HOME=/home/u -e XDG_RUNTIME_DIR=/tmp/run "${envs[@]}" \
  --tmpfs "/home/u:uid=$(id -u),gid=$(id -g),mode=700" \
  --tmpfs "/tmp/run:uid=$(id -u),gid=$(id -g),mode=700" \
  "${mounts[@]}" "$image" /app/bin "$@"
