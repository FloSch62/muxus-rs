#!/usr/bin/env bash
# Screenshots of the app and some of its examples on macOS, light and dark: what the
# macOS workflow (.github/workflows/macos.yml) runs on a GitHub runner.
#
#   hack/mac-shots.sh [--bin DIR] [--out DIR]
#
# --bin is where the programs are, the scenes example in its examples/ (default target/debug:
# `cargo build -p muxus-app --bin muxus --example scenes`; the list of shots is at the
# bottom). Each shot starts the program from a minimal app bundle (through
# LaunchServices, as an installed app starts) with a scratch data folder, waits for its
# window, lets it settle, brings it forward again so it draws a current frame, captures
# the window alone (screencapture -l) and quits it.
# The program's output lands next to each PNG as <name>.log; when no window shows up the
# whole screen is captured as <name>-screen.png instead. Capturing needs the Screen
# Recording permission, which the GitHub runners grant to bash.
#
# Exits 1 when a shot failed (the others are still taken).

set -uo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(dirname "$here")"
bin="$root/target/debug"
out=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin) bin="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    -h|--help) sed -n '2,15p' "$0"; exit 0 ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
done
bin="$(cd "$bin" && pwd)"
if [[ -z "$out" ]]; then out="$(mktemp -d "${TMPDIR:-/tmp}/muxus-shots-XXXXXX")"; fi
mkdir -p "$out"
out="$(cd "$out" && pwd)"
# Resolved (/var is /private/var): the programs are found by their path while they run.
scratch="$(cd "$(mktemp -d "${TMPDIR:-/tmp}/muxus-mac-shots-XXXXXX")" && pwd -P)"
# Keep the display awake: while it sleeps macOS reports every window as occluded and GPUI
# draws no frames for them.
caffeinate -d -u &
caffeinate_pid=$!
trap 'kill "$caffeinate_pid" 2>/dev/null; rm -rf "$scratch"' EXIT

# The window of a process: the largest on-screen, normal-level window it owns.
cat >"$scratch/window-id.swift" <<'SWIFT'
import CoreGraphics
import Foundation

guard CommandLine.arguments.count == 2, let pid = Int(CommandLine.arguments[1]) else { exit(2) }
let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
    as? [[String: Any]] ?? []
func area(_ window: [String: Any]) -> Double {
    let bounds = window[kCGWindowBounds as String] as? [String: Double] ?? [:]
    return (bounds["Width"] ?? 0) * (bounds["Height"] ?? 0)
}
let mine = windows.filter {
    ($0[kCGWindowOwnerPID as String] as? Int) == pid && ($0[kCGWindowLayer as String] as? Int) == 0
}
guard let window = mine.max(by: { area($0) < area($1) }), area(window) > 0,
    let number = window[kCGWindowNumber as String] as? Int
else { exit(1) }
print(number)
SWIFT
swiftc -O -o "$scratch/window-id" "$scratch/window-id.swift" || exit 2

failed=()

# shot <name> <program> <settle seconds> [VAR=value...]: one light and one dark capture.
# <program> is `muxus`, or `scenes:<feature>` for a feature of the scenes example.
shot() {
  local name="$1" program="$2" settle="$3"
  shift 3
  local theme
  for theme in light dark; do
    shot_one "$name-$theme" "$program" "$settle" MUXUS_THEME="$theme" "$@"
  done
}

shot_one() {
  local name="$1" program="$2" settle="$3"
  shift 3
  local data="$scratch/$name" png="$out/$name.png" log="$out/$name.log"
  local program_args=()
  if [[ "$program" == *:* ]]; then
    program_args=(--args "${program#*:}")
    program="${program%%:*}"
  fi
  local path="$bin/$program"
  [[ -x "$path" ]] || path="$bin/examples/$program"
  mkdir -p "$data"
  local app
  app="$(bundle "$program" "$path")"
  # macOS's bash (the runner's login shell) otherwise opens with a note that zsh is the default.
  local env_args=() var
  for var in MUXUS_DATA_DIR="$data" MUXUS_WINDOW=1420x880 BASH_SILENCE_DEPRECATION_WARNING=1 "$@"; do
    env_args+=(--env "$var")
  done
  : >"$log"
  # --args comes last: open hands everything after it to the program.
  open -n -a "$app" "${env_args[@]}" --stdout "$log" --stderr "$log" \
    ${program_args[@]+"${program_args[@]}"}
  local pid="" id="" waited=0
  while [[ -z "$id" && $waited -lt 60 ]]; do
    sleep 1
    waited=$((waited + 1))
    [[ -n "$pid" ]] || pid="$(pgrep -n -f "$app/Contents/MacOS/")" || pid=""
    [[ -n "$pid" ]] || continue
    kill -0 "$pid" 2>/dev/null || break
    id="$("$scratch/window-id" "$pid" 2>/dev/null)" || id=""
  done
  if [[ -n "$id" ]]; then
    sleep "$settle"
    # The window shows the frames its display link hands it, and on the runners' virtual
    # display that link stops soon after the window opens. A window that becomes key again
    # draws a frame at once: hand the focus to Finder and back.
    open -a Finder
    sleep 1
    open -a "$app"
    sleep 1
    # The window may have been replaced while it settled (a fullscreen or restored one).
    id="$("$scratch/window-id" "$pid" 2>/dev/null)" || id=""
  fi
  if [[ -n "$id" ]] && screencapture -x -o -l "$id" "$png" && [[ -s "$png" ]]; then
    echo "$name: ok"
  else
    if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
      echo "$name: no window after ${waited}s" | tee -a "$log"
    else
      echo "$name: exited before a window showed" | tee -a "$log"
    fi
    screencapture -x "$out/$name-screen.png" || true
    failed+=("$name")
  fi
  [[ -n "$pid" ]] || return 0
  kill "$pid" 2>/dev/null
  # Give it a moment to quit, then make sure it has.
  local tries=0
  while kill -0 "$pid" 2>/dev/null && [[ $tries -lt 10 ]]; do sleep 0.5; tries=$((tries + 1)); done
  kill -9 "$pid" 2>/dev/null
}

# bundle <program> <path>: a minimal app bundle around the program, started through
# LaunchServices as an installed app is, so that `open -a` can bring it forward again.
bundle() {
  local program="$1" path="$2" app="$scratch/apps/$1.app"
  if [[ ! -d "$app" ]]; then
    mkdir -p "$app/Contents/MacOS"
    cp "$path" "$app/Contents/MacOS/$program"
    cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>$program</string>
  <key>CFBundleIdentifier</key><string>dev.muxus.shots.${program//_/-}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
  fi
  echo "$app"
}

# The main window with the documentation's scenes (crates/muxus-app/src/ui/scenes.rs).
shot app-empty muxus 3 MUXUS_SCENE=empty
shot app-overview muxus 7 MUXUS_SCENE=overview
shot app-panes muxus 11 MUXUS_SCENE=panes
shot app-local muxus 6 MUXUS_SCENE=local
shot app-localsplit muxus 7 MUXUS_SCENE=localsplit
# Features of the scenes example, each a part of the app on a sandboxed backend.
shot settings scenes:settings 4
shot settings-terminal scenes:settings 4 MUXUS_SETTINGS_SECTION=terminal
shot host-editor scenes:host_editor 4
shot launcher scenes:launcher 8 TZ=UTC
shot workspaces scenes:workspaces 4 TZ=UTC
shot sftp scenes:sftp 8 MUXUS_SCENE=sftp
shot remote-editor scenes:sftp 8 MUXUS_SCENE=remote-editor
shot remote-desktop scenes:remote_desktop 8

echo "shots in $out"
if [[ ${#failed[@]} -gt 0 ]]; then
  echo "failed: ${failed[*]}" >&2
  exit 1
fi
