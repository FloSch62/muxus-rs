#!/usr/bin/env bash
# The app's screenshot set, light and dark, compared with the docs screenshots.
#
#   hack/app-shots.sh [--binary target/debug/muxus] [--out DIR] [--only LIST]
#                     [--theme light|dark] [--name ID] [scene...]
#
#   --binary PATH   the app to take the pictures of (default target/debug/muxus)
#   --out DIR       where the pictures go (default: a new temp dir)
#   --only LIST     only these, separated by commas; the same as naming them
#                   after the options: hack/app-shots.sh tab-menu sidebar
#   --theme T       only light or only dark (default: both)
#   --name ID       hack/shot.sh's --name (default app)
#
# What can be named, and what a run without names takes, in this order:
#
#   overview panes grouped-panes tab-views tab-menu sidebar auth-prompt host-key
#       Scenes of the demo (MUXUS_SCENE), compared with
#       ../muxus/docs/assets/screenshots/<scene>[-dark].png (MUXUS_UPSTREAM
#       names another Muxus checkout). Each is clipped as hack/capture.mjs of
#       Muxus clips its picture, in CSS pixels of the 2x window:
#         overview panes auth-prompt host-key   the whole 1420x880 window
#         grouped-panes   333,58 1087x490: the row of tabs and the panes under it
#         tab-views       287,58 1133x350: the tab views (the sidebar is 240 wide)
#         tab-menu        330,54 810x610 of a 1140x700 window, the pointer on
#                         "Send special key"
#         sidebar         0,0 620x880, the pointer on the row of db-primary
#       One line a picture: the share of pixels that differ. auth-prompt and
#       host-key print a second line for the dialog alone.
#   local localsplit
#       Local shells, captured only.
#   edge
#       The unmaximized window on a 1700x1100 monitor, light and dark, checked
#       with hack/window_edge.py for a light outline around the window (the
#       frame must shade into the desktop the way Electron's does).
#
# In DIR: <scene>[-dark].png is the compared (clipped) picture, with
# <scene>[-dark]-window.png the whole window where it was clipped, and
# <scene>[-dark]-cmp-{side,diff}.png and -blink.gif from hack/compare.py.
# Each run takes its own headless display, one at a time (hack/shot.sh).

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(dirname "$here")"
binary="$root/target/debug/muxus"
out=""
name=app
themes=(light dark)
compared=(overview panes grouped-panes tab-views tab-menu sidebar auth-prompt host-key)
all=("${compared[@]}" local localsplit edge)
chosen=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --binary) binary="$(realpath -m "$2")"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --only) IFS=, read -r -a more <<<"$2"; chosen+=("${more[@]}"); shift 2 ;;
    --theme) themes=("$2"); shift 2 ;;
    --name) name="$2"; shift 2 ;;
    -h|--help) sed -n '2,39p' "$0"; exit 0 ;;
    -*) echo "unknown option $1" >&2; exit 2 ;;
    *) chosen+=("$1"); shift ;;
  esac
done
[[ ${#chosen[@]} -gt 0 ]] || chosen=("${all[@]}")
for scene in "${chosen[@]}"; do
  [[ " ${all[*]} " == *" $scene "* ]] || { echo "unknown scene $scene (one of: ${all[*]})" >&2; exit 2; }
done
for theme in "${themes[@]}"; do
  [[ $theme == light || $theme == dark ]] || { echo "unknown theme $theme (light or dark)" >&2; exit 2; }
done
[[ -x "$binary" ]] || { echo "no binary at $binary (cargo build -p muxus-app first)" >&2; exit 2; }
if [[ -z "$out" ]]; then out="$(mktemp -d "${TMPDIR:-/tmp}/muxus-shots-XXXXXX")"; fi
mkdir -p "$out"
out="$(realpath "$out")"
# The Muxus checkout sits beside the main checkout, also when this runs from a worktree.
main="$(dirname "$(cd "$root" && cd "$(git rev-parse --git-common-dir)" && pwd)")"
refs="${MUXUS_UPSTREAM:-$main/../muxus}/docs/assets/screenshots"

# What hack/capture.mjs does around a scene's picture: the window's size, how long the scene
# takes to settle, where the pointer rests, the clip, and the dialog a second number is for.
setup() {
  size=1420x880; wait=7; clip=""; dialog=""; steps=()
  case "$1" in
    panes|grouped-panes) wait=11 ;;&
    grouped-panes) clip=333,58,1087,490 ;;
    tab-views) wait=12; clip=287,58,1133,350 ;;
    tab-menu) size=1140x700; clip=330,54,810,610; steps=(--step move:554,458 --step wait:0.8) ;;
    # 432 is on the row of db-primary with and without the line that counts the hosts above
    # the list (the row is 15px further down with it, where the capture's pointer is at 440).
    sidebar) clip=0,0,620,880; steps=(--step move:194,432 --step wait:1.2) ;;
    auth-prompt) dialog=488,330,444,220 ;;
    host-key) dialog=410,334,600,212 ;;
  esac
  # Before a picture the capture parks the pointer low in the middle of the window, unless
  # the picture is of what the pointer is on.
  if [[ ${#steps[@]} -eq 0 ]]; then
    steps=(--step "move:$(( ${size%x*} / 2 )),$(( ${size#*x} - 60 ))" --step wait:0.3)
  fi
}

# clip_png WINDOW.png OUT.png X,Y,W,H: the clip, in CSS pixels of the 2x picture.
clip_png() {
  python3 - "$1" "$2" "$3" <<'PY'
import sys
from PIL import Image
src, out, clip = sys.argv[1:4]
x, y, w, h = (int(float(v) * 2) for v in clip.split(","))
Image.open(src).crop((x, y, x + w, y + h)).save(out)
PY
}

differing() { python3 "$here/compare.py" "$@" | grep differing; }

for scene in "${chosen[@]}"; do
  [[ $scene == edge ]] && continue
  setup "$scene"
  for theme in "${themes[@]}"; do
    suffix=""; [[ $theme == dark ]] && suffix="-dark"
    shot="$out/$scene$suffix.png"
    [[ -z "$clip" ]] || shot="$out/$scene$suffix-window.png"
    timeout 200 "$here/shot.sh" --name "$name" --size "$size" --wait "$wait" --step key:42 --step wait:0.5 \
      "${steps[@]}" \
      --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=$scene --env MUXUS_THEME=$theme \
      "$shot" -- "$binary" >/dev/null
    [[ -z "$clip" ]] || clip_png "$shot" "$out/$scene$suffix.png" "$clip"
    if [[ " ${compared[*]} " == *" $scene "* && -f "$refs/$scene$suffix.png" ]]; then
      echo "$scene$suffix: $(differing "$out/$scene$suffix.png" "$refs/$scene$suffix.png" "$out/$scene$suffix-cmp")"
      if [[ -n "$dialog" ]]; then
        echo "$scene$suffix (dialog): $(differing "$out/$scene$suffix.png" "$refs/$scene$suffix.png" "$out/$scene$suffix-dialog" --crop "$dialog")"
      fi
    else
      echo "$scene$suffix: captured"
    fi
  done
done

if [[ " ${chosen[*]} " == *" edge "* ]]; then
  for theme in light dark; do
    dark=(); [[ $theme == dark ]] && dark=(--dark)
    timeout 200 "$here/shot.sh" --name "$name" --size 1700x1100 --wait 6 "${dark[@]}" \
      --step key:42 --step wait:0.5 --env MUXUS_SCENE=local --env MUXUS_THEME=$theme \
      "$out/unmaximized-$theme.png" -- "$binary" >/dev/null
  done
  python3 "$here/window_edge.py" "$out/unmaximized-light.png" "$out/unmaximized-dark.png"
fi
echo "shots in $out"
