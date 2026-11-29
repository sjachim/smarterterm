#!/bin/bash
# Check what only a Wayland compositor can show: the app under a private, headless GNOME Shell (its
# own D-Bus session with no services, its own runtime directory, home and settings, a virtual
# monitor and a virtual keyboard), so nothing appears on your desktop. Xvfb cannot stand in for
# this: on Wayland a program may not bring its own window to the front, and the quake window has to
# come forward all the same when it is asked for from another program; and only a compositor
# shows what is behind a window through a pane whose profile has an opacity under 100.
# (The one thing not private is the system bus, which the shell reads as any program may.)
#
# usage: tools/wayland-check.sh
# needs: gnome-shell (46 or later), dbus-run-session, gdbus, /usr/bin/python3 with gi (and GdkPixbuf);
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

# A picture of the whole screen, taken by the shell, and how much of it is red, half red (red
# seen through a black pane of opacity 50) and black, each in tenths of the screen.
cat > "$work/shot.py" <<'PY'
import sys
import gi
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import Gio, GLib, GdkPixbuf
# The shell takes pictures only for a few programs it knows by name; on this private bus the
# name of its own screenshot tool is free to take.
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
loop = GLib.MainLoop()
Gio.bus_own_name_on_connection(bus, "org.gnome.Screenshot", Gio.BusNameOwnerFlags.NONE, lambda *a: loop.quit(), None)
GLib.timeout_add_seconds(5, loop.quit)
loop.run()
done = bus.call_sync("org.gnome.Shell.Screenshot", "/org/gnome/Shell/Screenshot", "org.gnome.Shell.Screenshot", "Screenshot",
                     GLib.Variant("(bbs)", (False, False, sys.argv[1])), None, 0, -1, None).unpack()
if not done[0]:
    sys.exit("the shell took no picture")
picture = GdkPixbuf.Pixbuf.new_from_file(sys.argv[1])
data, step, row = picture.get_pixels(), picture.get_n_channels(), picture.get_rowstride()
red = half = black = 0
for y in range(picture.get_height()):
    line = data[y * row:y * row + picture.get_width() * step]
    for x in range(0, len(line), step):
        r, g, b = line[x], line[x + 1], line[x + 2]
        if g < 12 and b < 12:
            if r > 243:
                red += 1
            elif 100 <= r <= 155:
                half += 1
            elif r < 12:
                black += 1
total = picture.get_width() * picture.get_height()
print(*(round(10 * n / total) for n in (red, half, black)))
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


# What is behind a window shows through a pane whose profile has an opacity under 100: a red
# window, and in front of it a black one, both filling the screen, text and cursor in the
# background's colour.
kill $first $second 2>/dev/null; sleep 1
filling() { # filling DIR COLOUR OPACITY: settings for a maximised window of one colour
    mkdir -p "$work/$1/smarterterm"
    echo "{ \"launchMode\": \"maximized\", \"profiles\": { \"list\": [ { \"name\": \"Bash\", \"commandline\": \"/bin/bash --norc\", \"background\": \"$2\", \"foreground\": \"$2\", \"cursorColor\": \"$2\", \"scrollbarState\": \"hidden\", \"opacity\": $3 } ] } }" \
        > "$work/$1/smarterterm/settings.json"
}
colours() { /usr/bin/python3 -I "$work/shot.py" "$work/$1.png" 2>> "$work/shot.log"; }
filling behind '#ff0000' 100
XDG_CONFIG_HOME="$work/behind" "$bin/smarterterm" > "$work/quake.log" 2>&1 &
first=$!
sleep 4
check "a red window fills the screen (tenths of it red, half red, black)" "$(colours red)" "9 0 0"
filling front '#000000' 50
XDG_CONFIG_HOME="$work/front" "$bin/smarterterm" > "$work/other.log" 2>&1 &
second=$!
sleep 4
check "through a black pane of opacity 50 in front of it, it shows half as bright" "$(colours half)" "0 9 0"
filling front '#000000' 100
sleep 2.5
check "and with the opacity set back to 100 it is hidden, without a restart" "$(colours solid)" "0 0 9"

kill $first $second $keyboard 2>/dev/null; sleep 1; kill $shell 2>/dev/null; wait 2>/dev/null
if [ "$failed" != 0 ]; then
    grep -v '^$' "$work/shot.log" 2>/dev/null | tail -5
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
