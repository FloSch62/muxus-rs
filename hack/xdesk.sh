#!/usr/bin/env bash
# A long-lived Xvfb display for driving GUI programs by hand (clicks, keys, several shots),
# where hack/shot.sh takes one picture and ends.
#
#   hack/xdesk.sh start DIR [--size WxH] [--scale N]   start a display; prints DISPLAY=:N
#   hack/xdesk.sh shot DIR out.png                      the whole screen as PNG
#   hack/xdesk.sh fit DIR                               resize the window under the pointer to the screen and focus it
#   hack/xdesk.sh stop DIR                              stop the display
#
# DIR keeps the display number, the framebuffer and a scratch HOME (DIR/home). Start
# programs yourself with the printed DISPLAY, HOME=DIR/home, the XDG_* variables pointing
# below it and GPUI_X11_SCALE_FACTOR=N (Electron: --force-device-scale-factor=N), and drive
# them with xdotool (positions in device pixels: logical times scale). There is no window
# manager: place and size windows with `fit` or xdotool windowmove/windowsize.

set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cmd="${1:-}"; dir="${2:-}"
[[ -n "$cmd" && -n "$dir" ]] || { sed -n "2,14p" "$0"; exit 2; }
dir="$(realpath -m "$dir")"
case "$cmd" in
  start)
    shift 2; size=1420x880; scale=2
    while [[ $# -gt 0 ]]; do case "$1" in --size) size="$2"; shift 2 ;; --scale) scale="$2"; shift 2 ;; *) echo "unknown option $1" >&2; exit 2 ;; esac; done
    mkdir -p "$dir/fb" "$dir/home/.config" "$dir/home/.local/share" "$dir/home/.cache" "$dir/home/.local/state" "$dir/run"
    chmod 700 "$dir/run"
    w=${size%x*}; h=${size#*x}
    # A display is taken when its socket is listened on (it may have no file) or its lock is there.
    n=90; while ss -xl 2>/dev/null | grep -q "X11-unix/X$n\b" || [[ -e /tmp/.X11-unix/X$n || -e /tmp/.X$n-lock ]]; do n=$((n + 1)); done
    setsid Xvfb ":$n" -screen 0 "$((w * scale))x$((h * scale))x24" -dpi $((96 * scale)) -fbdir "$dir/fb" -nolisten tcp >"$dir/xvfb.log" 2>&1 &
    echo $! >"$dir/pid"; echo "$n" >"$dir/display"; echo "$scale" >"$dir/scale"
    for _ in $(seq 100); do DISPLAY=":$n" xrdb -query >/dev/null 2>&1 && break; sleep 0.1; done
    echo "Xft.dpi: $((96 * scale))" | DISPLAY=":$n" xrdb -merge
    echo "DISPLAY=:$n" ;;
  shot)
    python3 "$here/xwd2png.py" "$dir/fb/Xvfb_screen0" "${3:?out.png}" ;;
  fit)
    export DISPLAY=":$(cat "$dir/display")"
    wid="$(xdotool getmouselocation --shell | sed -n "s/^WINDOW=//p")"
    read -r pw ph < <(xdotool getdisplaygeometry)
    xdotool windowmove "$wid" 0 0 windowsize "$wid" "$pw" "$ph" windowfocus "$wid" ;;
  stop)
    [[ -f "$dir/pid" ]] && kill "$(cat "$dir/pid")" 2>/dev/null || true
    rm -f "$dir/pid" "$dir/display" ;;
  *) sed -n "2,14p" "$0"; exit 2 ;;
esac
