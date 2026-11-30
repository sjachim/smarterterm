#!/bin/bash
# Check what a screen reader sees of smarterterm: the app on a private Xvfb display, inside a private
# D-Bus session whose only service is the accessibility bus (no portals, keyring or gvfs, so nothing
# reaches your desktop session), then the terminal read over AT-SPI as Orca would read it: its text
# and caret, how runs of the text look (bold, italic, underlined, struck through, coloured), and
# what is selected, with the notice a screen reader gets when that changes.
#
# usage: tools/a11y-check.sh [display-number]        (default 96)
# needs: Xvfb, dbus-run-session, at-spi-bus-launcher, python3 with gi's Atspi 2.0; cargo build -p st-app first.
#        With xclip, what is selected is also compared with what a middle click would paste.
set -u
n=${1:-96}
# Nothing started here is given your display: each gets the private one where it needs one.
unset DISPLAY WAYLAND_DISPLAY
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

# What the terminal is made to show: rows that are one word each, to select by pointing anywhere in
# them, then text in several looks, the second line with wide characters before it.
cat > "$work/home/look.sh" <<'LOOK'
for row in 00 01 02 03 04 05 06 07 08 09 10 11; do
    echo "row-$row-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
done
printf 'plain \033[1;31mBOLDRED\033[0m \033[3;4;9;48;2;0;0;255mfancy\033[0m end\n'
printf '漢字 \033[1mwide\033[0m\n'
LOOK

cat > "$work/read.py" <<'PY'
import os, re, shutil, subprocess, sys, time
import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib

display, xtest = sys.argv[1], sys.argv[2]
checks = failed = 0

def check(name, ok, got=None):
    global checks, failed
    checks += 1
    if ok:
        print("ok   ", name)
    else:
        failed += 1
        print("FAIL ", name, "" if got is None else f"(got {got!r})")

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

# ---- text and caret ----
count = Atspi.Text.get_character_count(terminal)
text = Atspi.Text.get_text(terminal, 0, count)
caret = Atspi.Text.get_caret_offset(terminal)
print("role:", terminal.get_role_name(), " characters:", count, " caret:", caret)
print("first lines:", repr("\n".join(text.split("\n")[:3])))
check("the screen reader reads what was typed and printed, with the caret after the prompt",
      "echo hello-a11y\nhello-a11y\n" in text and text[:caret].endswith("$ "), (text, caret))

# ---- how text looks ----
NAMES = ("weight", "style", "underline", "strikethrough", "fg-color", "bg-color")

def look(offset, defaults=True):
    """The look of the text at an offset and the run that has it, as Orca asks for it."""
    attributes, start, end = Atspi.Text.get_attribute_run(terminal, offset, defaults)
    return {name: attributes.get(name) for name in NAMES}, (start, end)

def rgb(value):
    return tuple(int(part) for part in value.split(","))

plain = {name: (Atspi.Text.get_default_attributes(terminal) or {}).get(name) for name in NAMES}
colours = all(re.fullmatch(r"\d{1,3},\d{1,3},\d{1,3}", plain[name] or "") for name in ("fg-color", "bg-color"))
check("plain text is of normal weight and upright, not underlined or struck through, in the theme's colours",
      (plain["weight"], plain["style"], plain["underline"], plain["strikethrough"]) == ("400", "normal", "none", "false")
      and colours and plain["fg-color"] != plain["bg-color"], plain)

line = "plain BOLDRED fancy end"
at = text.find(line)
check("the text in several looks is on the screen", at >= 0, text)
if at >= 0 and colours:
    check("plain text before a bold word is a run of its own, from the start of its row",
          look(at + 2) == (plain, (at, at + 6)), look(at + 2))
    bold, run = look(at + 8)
    red, green, blue = rgb(bold["fg-color"])
    check("a bold red word is read as bold (weight 700) and red, from its first letter to its last",
          run == (at + 6, at + 13) and bold == {**plain, "weight": "700", "fg-color": bold["fg-color"]}
          and red > green and red > blue and bold["fg-color"] != plain["fg-color"], (bold, run))
    check("every attribute is named even when the defaults are not asked for",
          look(at + 8, defaults=False) == (bold, run), look(at + 8, defaults=False))
    check("the blank between two looks is plain", look(at + 13) == (plain, (at + 13, at + 14)), look(at + 13))
    check("italic, underlined, struck-through text on blue is read as all of that",
          look(at + 16) == ({**plain, "style": "italic", "underline": "single", "strikethrough": "true", "bg-color": "0,0,255"},
                            (at + 14, at + 19)), look(at + 16))
    check("the last run of a row ends with its line break",
          look(at + 21) == (plain, (at + 19, at + 24)) and text[at + 23] == "\n", look(at + 21))
    wide = text.find("漢字 wide")
    check("after wide characters a run is still counted in characters, not cells",
          wide >= 0 and look(wide + 4) == ({**plain, "weight": "700"}, (wide + 3, wide + 8))
          and look(wide)[1] == (wide, wide + 3), (wide, look(max(wide, 0) + 4)))

# ---- selection ----
changes = []
listener = Atspi.EventListener.new(lambda event: changes.append(event.type))
listener.register("object:text-selection-changed")

def act(*steps, wait=0.8):
    """Synthetic input on the private display, then time for the terminal to tell of the change
    (it tells of changes at most ten times a second). Returns the notices that came."""
    del changes[:]
    subprocess.run([sys.executable, "-I", xtest, *steps], env={**os.environ, "DISPLAY": display}, check=True)
    context = GLib.MainContext.default()
    until = time.monotonic() + wait
    while time.monotonic() < until:
        while context.iteration(False):
            pass
        time.sleep(0.02)
    return list(changes)

def selections():
    ranges = [Atspi.Text.get_selection(terminal, i) for i in range(Atspi.Text.get_n_selections(terminal))]
    return [(r.start_offset, r.end_offset) for r in ranges]

def primary():
    """What a middle click would paste, when xclip is there to ask."""
    if not shutil.which("xclip"):
        return None
    asked = subprocess.run(["xclip", "-o", "-selection", "primary"], env={**os.environ, "DISPLAY": display},
                           capture_output=True, text=True, timeout=5)
    return asked.stdout

def told(notices):
    return any("text-selection-changed" in notice for notice in notices)

check("nothing is selected at first", selections() == [], selections())

notices = act("clicks", "200", "220", "2")
picked = [text[start:end] for start, end in selections()]
print("the double click selected:", picked)
check("a double click selects the word under it, and the screen reader is given just that word",
      len(picked) == 1 and re.fullmatch(r"row-\d\d-x{40}", picked[0]), picked)
check("the screen reader is told that the selection changed", told(notices), notices)
check("the caret stays with the cursor", Atspi.Text.get_caret_offset(terminal) == caret, Atspi.Text.get_caret_offset(terminal))

notices = act("drag", "200", "220", "420", "262")
picked = [text[start:end] for start, end in selections()]
rows = picked[0].split("\n") if len(picked) == 1 else []
print("the drag selected:", picked)
check("a selection dragged over several rows is given with their line breaks",
      len(rows) >= 2 and re.fullmatch(r"x+", rows[0]) and re.fullmatch(r"row-\d\d-x+", rows[-1])
      and all(re.fullmatch(r"row-\d\d-x{40}", row) for row in rows[1:-1]) and told(notices), (picked, notices))
pasted = primary()
if pasted is None:
    print("skip  no xclip: the selection is not compared with what a middle click would paste")
else:
    check("it is the text a middle click would paste", picked == [pasted], (picked, pasted))

notices = act("key", "ctrl+shift+a")
check("select all gives the whole screen as selected", selections() == [(0, count)] and told(notices), (selections(), count, notices))

notices = act("click", "200", "220")
check("a click selects nothing again, and the screen reader is told", selections() == [] and told(notices), (selections(), notices))

# ---- the About box ----
def labels(node, out, depth=0):
    """The names of everything under a node: a label's name is its text."""
    if node is None or depth > 80:
        return out
    out.append(node.get_name() or "")
    for i in range(node.get_child_count()):
        labels(node.get_child_at_index(i), out, depth + 1)
    return out

def app_labels():
    desktop = Atspi.get_desktop(0)
    found = []
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        if app and "smarterterm" in (app.get_name() or "").lower():
            labels(app, found)
    return found

version = sys.argv[3]
act("key", "ctrl+shift+p", "sleep", "0.5", "type", "about smarterterm", "sleep", "0.4", "key", "Return", wait=1.5)
seen = app_labels()
check("the About box (openAbout) shows the program's name and version", "smarterterm" in seen and version in seen,
      [name for name in seen if name][:12])
act("key", "Escape", wait=1)
check("and Escape closes it", version not in app_labels())

print(f"{checks - failed} of {checks} checks passed")
sys.exit(1 if failed else 0)
PY

cat > "$work/inside.sh" <<SH
Xvfb :$n -screen 0 1100x800x24 -nolisten tcp >/dev/null 2>&1 & xvfb=\$!
sleep 1
( cd "$work"; HOME="$work/home" DISPLAY=:$n SMARTERTERM_TMUX_SOCKET="$work/tmux.sock" SCREENDIR="$work/screens" \\
  GDK_BACKEND=x11 GDK_DEBUG=no-portals GSK_RENDERER=cairo XDG_RUNTIME_DIR="$work/run" XDG_CONFIG_HOME="$work/home/.config" \\
  XDG_STATE_HOME="$work/home/.local/state" exec "$bin/smarterterm" >"$work/app.log" 2>&1 ) & app=\$!
sleep 3
DISPLAY=:$n python3 -I "$repo/tools/xtest.py" click 300 200 sleep 0.3 type "echo hello-a11y" key Return sleep 1 \\
  type "sh ~/look.sh" key Return sleep 1.5
/usr/bin/python3 -I "$work/read.py" :$n "$repo/tools/xtest.py" "$("$bin/smarterterm" --version | cut -d" " -f2)" 2>&1; result=\$?
kill \$app; sleep 0.5; kill \$xvfb
exit \$result
SH
XDG_RUNTIME_DIR="$work/bus-run" /usr/bin/dbus-run-session --config-file="$work/session.conf" -- bash "$work/inside.sh" 2>/dev/null
