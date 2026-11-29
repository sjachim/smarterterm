#!/bin/bash
# Check what only a Wayland compositor can show: the app under a private, headless GNOME Shell (its
# own D-Bus session with no services, its own runtime directory, home and settings, a virtual
# monitor and a virtual keyboard), so nothing appears on your desktop. Xvfb cannot stand in for
# this: on Wayland a program may not bring its own window to the front, and the quake window has to
# come forward all the same when it is asked for from another program.
# (The one thing not private is the system bus, which the shell reads as any program may.)
#
# usage: tools/wayland-check.sh
# needs: gnome-shell (46 or later), dbus-run-session, gdbus, /usr/bin/python3 with gi;
#        cargo build -p st-app -p stctl first (PROFILE=release for the release build).
set -u
repo="$(cd "$(dirname "$0")/.." && pwd)"
bin="$repo/target/${PROFILE:-debug}"
work=$(mktemp -d /tmp/st-wayland.XXXXXX)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/services" "$work/run" "$work/home/.config/smarterterm" "$work/data" "$work/cache" "$work/tmux" "$work/screen"
chmod 700 "$work/run" "$work/screen"
# The standard session bus configuration, with an empty service directory and nothing included.
sed -e "s|<standard_session_servicedirs */>|<servicedir>$work/services</servicedir>|" \
    -e '/<includedir>/d' -e '/<include ignore_missing/d' /usr/share/dbus-1/session.conf > "$work/session.conf"
echo '{ "defaultProfile": "Bash", "restoreLayout": false, "profiles": { "list": [ { "name": "Bash", "commandline": "/bin/bash --norc" } ] } }' \
    > "$work/home/.config/smarterterm/settings.json"

# A keyboard for the shell's seat: without one no window is ever told it has the keyboard. A
# remote-desktop session of the compositor's, kept open for as long as this runs.
cat > "$work/keyboard.py" <<'PY'
from gi.repository import Gio, GLib
name, base = "org.gnome.Mutter.RemoteDesktop", "/org/gnome/Mutter/RemoteDesktop"
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
session = bus.call_sync(name, base, name, "CreateSession", None, GLib.VariantType("(o)"), 0, -1, None).unpack()[0]
bus.call_sync(name, session, name + ".Session", "Start", None, None, 0, -1, None)
for down in (True, False):  # left shift, pressed and let go
    bus.call_sync(name, session, name + ".Session", "NotifyKeyboardKeycode", GLib.Variant("(ub)", (42, down)), None, 0, -1, None)
print("ready", flush=True)
GLib.MainLoop().run()
PY

cat > "$work/inner.sh" <<'INNER'
bin=$1; work=$2
checks=0; failed=0
check() { # check NAME GOT WANTED
    checks=$((checks + 1))
    if [ "$2" = "$3" ]; then echo "ok    $1"; else failed=$((failed + 1)); echo "FAIL  $1 (got \"$2\", wanted \"$3\")"; fi
}
gnome-shell --headless --wayland --no-x11 --wayland-display=st-wayland --virtual-monitor 1600x900 > "$work/shell.log" 2>&1 &
shell=$!
for _ in $(seq 40); do [ -S "$XDG_RUNTIME_DIR/st-wayland" ] && break; sleep 0.5; done
if ! [ -S "$XDG_RUNTIME_DIR/st-wayland" ]; then
    echo "FAIL  the headless GNOME Shell did not start"; tail -20 "$work/shell.log"; kill $shell 2>/dev/null; exit 1
fi
export WAYLAND_DISPLAY=st-wayland GDK_BACKEND=wayland
/usr/bin/python3 -I "$work/keyboard.py" > "$work/keyboard.log" 2>&1 &
keyboard=$!
for _ in $(seq 20); do grep -q ready "$work/keyboard.log" && break; sleep 0.5; done
# The shell starts in its overview, where no window has the keyboard.
sleep 2
gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.freedesktop.DBus.Properties.Set \
    org.gnome.Shell OverviewActive '<false>' > /dev/null
sleep 1

"$bin/smarterterm" --quake > "$work/quake.log" 2>&1 &
first=$!
quake() { # the quake window: "front", "behind" or "hidden"
    SMARTERTERM_SOCKET="$XDG_RUNTIME_DIR/smarterterm/$first.sock" "$bin/stctl" --json list-windows | /usr/bin/python3 -I -c "
import sys, json
d = json.load(sys.stdin); d = d['windows'] if isinstance(d, dict) else d
q = [w for w in d if w.get('is_quake')]
print('none' if not q else 'hidden' if not q[0]['is_visible'] else 'front' if q[0]['is_focused'] else 'behind')"
}
for _ in $(seq 20); do [ "$(quake 2>/dev/null)" = front ] && break; sleep 0.5; done
check "the quake window opens in front" "$(quake)" front
# Another program's window takes the keyboard (a second smarterterm is another program to the shell).
"$bin/smarterterm" > "$work/other.log" 2>&1 &
second=$!
for _ in $(seq 20); do [ "$(quake)" = behind ] && break; sleep 0.5; done
check "another program's window in front leaves it behind" "$(quake)" behind
check "asked for from there, without the desktop's leave" "$("$bin/stctl" quake)" shown
sleep 1.5
check "it comes to the front" "$(quake)" front
check "asked again, it hides" "$("$bin/stctl" quake)" hidden
sleep 1
check "and is out of view" "$(quake)" hidden
check "asked once more, it is shown" "$("$bin/stctl" quake)" shown
sleep 1.5
check "in front again" "$(quake)" front
# Asked for many times in a row, as from a key held down: shown and hidden in turn, and still there.
answers=$(for _ in 1 2 3 4 5 6 7 8 9 10 11 12; do "$bin/stctl" quake; done | sort | uniq -c | tr -s ' \n' ' ')
check "asked for twelve times in a row, it answers every time" "$answers" " 6 hidden 6 shown "
sleep 1.5
check "and is still there, in front" "$(quake)" front
# From behind again, and asked for twice at once.
kill $second 2>/dev/null
"$bin/smarterterm" > "$work/other.log" 2>&1 &
second=$!
for _ in $(seq 20); do [ "$(quake)" = behind ] && break; sleep 0.5; done
"$bin/stctl" quake > /dev/null & "$bin/stctl" quake > /dev/null; wait $!
sleep 1.5
check "asked for twice at once from behind, the program lives" "$(quake | grep -c 'front\|hidden')" 1
check "the shell had nothing to say against any of it" "$(grep -c 'Clutter-CRITICAL\|mutter-CRITICAL' "$work/shell.log")" 0

kill $first $second $keyboard 2>/dev/null; sleep 1; kill $shell 2>/dev/null; wait 2>/dev/null
if [ "$failed" != 0 ]; then
    for log in quake other shell; do echo "--- $log.log"; grep -v '^$' "$work/$log.log" | tail -15 | cut -c1-240; done
fi
echo
echo "$checks checks, $failed failed"
[ "$failed" = 0 ]
INNER

# Nothing of your session is handed on: no display, no bus, no runtime directory, no settings.
env -i PATH="/usr/bin:/bin" HOME="$work/home" XDG_RUNTIME_DIR="$work/run" XDG_CONFIG_HOME="$work/home/.config" \
    XDG_DATA_HOME="$work/data" XDG_CACHE_HOME="$work/cache" GSETTINGS_BACKEND=memory LANG=C.UTF-8 \
    SMARTERTERM_TMUX_SOCKET="$work/tmux/sock" SCREENDIR="$work/screen" \
    dbus-run-session --config-file="$work/session.conf" -- bash "$work/inner.sh" "$bin" "$work"
