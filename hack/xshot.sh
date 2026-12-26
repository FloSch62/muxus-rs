#!/usr/bin/env bash
# Screenshot one GUI program on a throwaway Xvfb display. hack/shot.sh hands over to this
# script where there is no GNOME Shell (containers, WSL); the options are the same:
#   xshot.sh [--size WxH] [--scale N] [--wait SEC] [--home DIR] [--env K=V]... [--step ...] out.png -- cmd [args]
# There is no window manager: the window is resized to the whole screen and given the
# input focus with xdotool. --step click:X,Y / rclick:X,Y / move:X,Y / wait:S work as in
# shot.sh; key:CODE[+CODE...] takes the same evdev codes (X keycodes are those plus 8).
# --name and --dark are accepted and ignored: every run has a display of its own, and there
# is no desktop whose colour scheme could be set (use the program's own switch, such as
# MUXUS_THEME=dark).
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
size=1420x880; scale=2; wait=6; steps=(); extra_env=(); out=""; home=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --size) size="$2"; shift 2 ;;
    --scale) scale="$2"; shift 2 ;;
    --wait) wait="$2"; shift 2 ;;
    --env) extra_env+=("$2"); shift 2 ;;
    --name) shift 2 ;;
    --home) home="$2"; shift 2 ;;
    --dark) shift ;;
    --step) steps+=("$2"); shift 2 ;;
    --) shift; break ;;
    *) if [[ -z "$out" ]]; then out="$1"; shift; else break; fi ;;
  esac
done
[[ "${1:-}" == "--" ]] && shift
out="$(realpath -m "$out")"; mkdir -p "$(dirname "$out")"
w=${size%x*}; h=${size#*x}; pw=$((w*scale)); ph=$((h*scale))
work="$(mktemp -d "${TMPDIR:-/tmp}/mx-xshot-XXXXXX")"
# A scratch HOME: the one given with --home (kept afterwards) or one that goes with the run.
h="$work/home"; [[ -z "$home" ]] || h="$(realpath -m "$home")"
mkdir -p "$h/.config" "$h/.local/share" "$h/.cache" "$h/.local/state" "$work/run" "$work/fb"
chmod 700 "$work/run"
xpid=""; apid=""
cleanup() {
  # The program runs in a session of its own (setsid): stop the whole group, then
  # whatever still carries this run's scratch HOME (the a11y bus daemonizes).
  [[ -n "$apid" ]] && kill -- "-$apid" 2>/dev/null || true
  sleep 0.3
  [[ -n "$apid" ]] && kill -9 -- "-$apid" 2>/dev/null || true
  for env in /proc/[0-9]*/environ; do
    if grep -qa "HOME=$h" "$env" 2>/dev/null; then kill "$(basename "$(dirname "$env")")" 2>/dev/null || true; fi
  done
  [[ -n "$xpid" ]] && kill "$xpid" 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT INT TERM
n=90; while ss -xl 2>/dev/null | grep -q "X11-unix/X$n\b" || [[ -e /tmp/.X11-unix/X$n ]]; do n=$((n+1)); done
# -nocursor: the frame buffer would hold the pointer's picture too, which a screenshot of a
# browser's page never does (the pictures that hover something would show an arrow on it).
Xvfb ":$n" -screen 0 "${pw}x${ph}x24" -dpi $((96*scale)) -fbdir "$work/fb" -nolisten tcp -nocursor >"$out.log.shell" 2>&1 &
xpid=$!
ready=0
for _ in $(seq 100); do DISPLAY=":$n" xrdb -query >/dev/null 2>&1 && { ready=1; break; }; sleep 0.1; done
[[ $ready -eq 1 ]] || { echo "Xvfb did not start; see $out.log.shell" >&2; exit 1; }
export DISPLAY=":$n"
echo "Xft.dpi: $((96*scale))" | xrdb -merge
setsid env -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS -u ZDOTDIR \
  HOME="$h" XDG_RUNTIME_DIR="$work/run" XDG_CONFIG_HOME="$h/.config" \
  XDG_DATA_HOME="$h/.local/share" XDG_CACHE_HOME="$h/.cache" \
  XDG_STATE_HOME="$h/.local/state" NO_AT_BRIDGE=1 GPUI_X11_SCALE_FACTOR="$scale" "${extra_env[@]}" \
  dbus-run-session -- "$@" >"$out.log" 2>&1 &
apid=$!
wid=""
for _ in $(seq 100); do
  # The program's window: the visible one that is not the root window (examples open untitled windows).
  # (xdotool's search needs a name or a class, and the examples' windows have neither: ask
  # which window is under the pointer, which Xvfb starts in the middle of the screen.)
  root="$(xdotool search --maxdepth 0 --name '.*' 2>/dev/null | head -1 || true)"
  wid="$(xdotool getmouselocation --shell 2>/dev/null | sed -n 's/^WINDOW=//p' || true)"
  [[ "$wid" == "$root" || "$wid" == 0 ]] && wid=""
  [[ -n "$wid" ]] && break
  sleep 0.2
done
if [[ -z "$wid" ]]; then echo "no window; logs: $out.log" >&2; exit 1; fi
xdotool windowmove "$wid" 0 0 windowsize "$wid" "$pw" "$ph" windowfocus "$wid" || true
# Park the pointer in the bottom right corner, away from anything that reacts to hovering.
xdotool mousemove $((pw-1)) $((ph-1)) || true
sleep "$wait"
xdotool windowfocus "$wid" || true
for step in "${steps[@]}"; do
  kind=${step%%:*}; arg=${step#*:}
  case "$kind" in
    wait) sleep "$arg" ;;
    move) xdotool mousemove $(( ${arg%,*} * scale )) $(( ${arg#*,} * scale )) ;;
    click) xdotool mousemove $(( ${arg%,*} * scale )) $(( ${arg#*,} * scale )) click 1 ;;
    rclick) xdotool mousemove $(( ${arg%,*} * scale )) $(( ${arg#*,} * scale )) click 3 ;;
    key)
      # One chord: every key down in order, then up in reverse.
      IFS=+ read -r -a codes <<<"$arg"
      down=(); up=()
      for code in "${codes[@]}"; do down+=(keydown $((code + 8))); up=(keyup $((code + 8)) "${up[@]}"); done
      xdotool "${down[@]}" "${up[@]}" ;;
  esac
  sleep 0.2
done
# The picture says that its window has no desktop around it: hack/window_edge.py has no
# window edge to look at then.
python3 "$here/xwd2png.py" "$work/fb/Xvfb_screen0" "$out" "Window=fills the screen"
echo "$out"
