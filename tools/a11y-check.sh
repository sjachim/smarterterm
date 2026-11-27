#!/bin/bash
# Check what a screen reader sees of smarterterm: the app on a private Xvfb display, inside a private
# D-Bus session whose only service is the accessibility bus (no portals, keyring or gvfs, so nothing
# reaches your desktop session), then the terminal's text read over AT-SPI as Orca would read it.
#
# usage: tools/a11y-check.sh [display-number]        (default 96)
# needs: Xvfb, dbus-run-session, at-spi-bus-launcher, python3 with gi's Atspi 2.0; cargo build -p st-app first
set -u
n=${1:-96}
repo="$(cd "$(dirname "$0")/.." && pwd)"
bin="$repo/target/${PROFILE:-debug}"
work=$(mktemp -d /tmp/st-a11y.XXXXXX)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/services" "$work/bus-run" "$work/run" "$work/home/.config/smarterterm"
chmod 700 "$work/bus-run" "$work/run"
ln -s /usr/share/dbus-1/services/org.a11y.Bus.service "$work/services/"
# The standard session bus configuration, with our one service directory and nothing included.
sed -e "s|<standard_session_servicedirs */>|<servicedir>$work/services</servicedir>|" \
    -e '/<includedir>/d' -e '/<include ignore_missing/d' /usr/share/dbus-1/session.conf > "$work/session.conf"
echo '{ "defaultProfile": "Bash", "profiles": { "list": [ { "name": "Bash", "commandline": "/bin/bash --norc" } ] } }' \
    > "$work/home/.config/smarterterm/settings.json"

cat > "$work/read.py" <<'PY'
import sys, time
import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi

def find(node):
    if node.get_role() == Atspi.Role.TERMINAL:
        return node
    for i in range(node.get_child_count()):
        found = find(node.get_child_at_index(i))
        if found:
            return found
    return None

terminal = None
for _ in range(20):
    desktop = Atspi.get_desktop(0)
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        if app and "smarterterm" in (app.get_name() or "").lower():
            terminal = find(app)
    if terminal:
        break
    time.sleep(0.5)
if not terminal:
    print("FAIL  no terminal in the accessibility tree")
    sys.exit(1)
count = Atspi.Text.get_character_count(terminal)
text = Atspi.Text.get_text(terminal, 0, count)
caret = Atspi.Text.get_caret_offset(terminal)
print("role:", terminal.get_role_name(), " characters:", count, " caret:", caret)
print("first lines:", repr("\n".join(text.split("\n")[:3])))
ok = "echo hello-a11y\nhello-a11y\n" in text and text[:caret].endswith("$ ")
print("ok    the screen reader reads what was typed and printed, with the caret after the prompt" if ok else "FAIL  unexpected text or caret")
sys.exit(0 if ok else 1)
PY

cat > "$work/inside.sh" <<SH
Xvfb :$n -screen 0 1100x800x24 -nolisten tcp >/dev/null 2>&1 & xvfb=\$!
sleep 1
( unset WAYLAND_DISPLAY; cd "$work"; HOME="$work/home" DISPLAY=:$n SMARTERTERM_TMUX_SOCKET="$work/tmux.sock" SCREENDIR="$work/screens" \\
  GDK_BACKEND=x11 GDK_DEBUG=no-portals GSK_RENDERER=cairo XDG_RUNTIME_DIR="$work/run" XDG_CONFIG_HOME="$work/home/.config" \\
  XDG_STATE_HOME="$work/home/.local/state" exec "$bin/smarterterm" >"$work/app.log" 2>&1 ) & app=\$!
sleep 3
DISPLAY=:$n python3 -I "$repo/tools/xtest.py" click 300 200 sleep 0.3 type "echo hello-a11y" key Return sleep 1.5
/usr/bin/python3 -I "$work/read.py"; result=\$?
kill \$app; sleep 0.5; kill \$xvfb
exit \$result
SH
XDG_RUNTIME_DIR="$work/bus-run" /usr/bin/dbus-run-session --config-file="$work/session.conf" -- bash "$work/inside.sh" 2>/dev/null
