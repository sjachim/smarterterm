#!/bin/bash
# Run smarterterm on a private Xvfb display and save a screenshot of it.
# Never touches the real desktop: the app gets its own X server and no Wayland socket.
#
# usage: tools/xvfb-shot.sh <display-number> <seconds> <out.png> [program [args...]]
#   tools/xvfb-shot.sh 83 3 /tmp/shot.png /bin/bash --norc
# env:   PROFILE=debug|release (default debug), GSK_RENDERER (default cairo; Xvfb has no GPU)
#
# Needs: Xvfb, ImageMagick's `import`. Build first: cargo build -p st-app
set -u
n=$1; secs=$2; shot=$3; shift 3
bin="$(cd "$(dirname "$0")/.." && pwd)/target/${PROFILE:-debug}/smarterterm"
[ -x "$bin" ] || { echo "not built: $bin" >&2; exit 1; }
args=(); [ $# -gt 0 ] && args=(-e "$@")

(unset WAYLAND_DISPLAY; DISPLAY= exec Xvfb ":$n" -screen 0 1280x800x24 >/dev/null 2>&1) & xvfb=$!
sleep 1
(unset WAYLAND_DISPLAY; DISPLAY=":$n" GDK_BACKEND=x11 GSK_RENDERER="${GSK_RENDERER:-cairo}" exec "$bin" "${args[@]}" >"$shot.log" 2>&1) & app=$!
sleep "$secs"
DISPLAY=":$n" import -window root "$shot"
# Stop by exact PID; never pkill by name (the pattern would match this shell too).
kill "$app" 2>/dev/null; kill "$xvfb" 2>/dev/null; wait 2>/dev/null
grep -v "libEGL warning" "$shot.log" >&2
rm -f "$shot.log"
