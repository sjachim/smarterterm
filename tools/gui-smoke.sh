#!/bin/bash
# A smoke test of the whole application: starts smarterterm on a private X display, drives it
# with synthetic keys and mouse, and checks what happened through `stctl`, the clipboard and
# the event stream. Prints one line per check and exits non-zero if any failed.
#
# Nothing of yours is touched: the app gets its own X server (Xvfb), no Wayland socket, no
# session bus, a tmux server on a socket of its own, and a scratch home, runtime and state
# directory that are removed afterwards.
# The agent is a mock (docs/research/spike-b/mock_acp_agent.py), so no account or quota is used.
#
# usage: tools/gui-smoke.sh [display-number]        (default 190)
# env:   PROFILE=debug|release (default debug)   KEEP=1 keeps the scratch directory and screenshots
# needs: Xvfb, ImageMagick's `import` and `convert`, xclip, python3; build first:
#        cargo build --workspace && cargo build -p st-session --example take && tools/build-wta.sh
set -u
n=${1:-190}
repo="$(cd "$(dirname "$0")/.." && pwd)"
bin="$repo/target/${PROFILE:-debug}"
for program in smarterterm stctl stex stmd sthost stlocal; do
    [ -x "$bin/$program" ] || { echo "not built: $bin/$program (cargo build --workspace)" >&2; exit 2; }
done
for tool in Xvfb import convert xclip python3; do
    command -v "$tool" >/dev/null || { echo "missing: $tool" >&2; exit 2; }
done

# Short paths: a Unix socket path is limited to about 107 bytes.
work=$(mktemp -d /tmp/st-smoke.XXXXXX)
home="$work/home"; runtime="$work/run"; shots="$work/shots"
mkdir -p "$home/.config/smarterterm" "$runtime" "$shots" "$work/drop dir" "$work/screens"
chmod 700 "$runtime" "$work/screens"
printf 'PS1="smoke$ "\n' > "$home/.bashrc"
printf '. ~/.bashrc\n' > "$home/.bash_profile"   # tmux starts login shells
x() { DISPLAY=":$n" python3 -I "$repo/tools/xtest.py" "$@"; }
st() { "$bin/stctl" "$@"; }
shot() { DISPLAY=":$n" import -window root -crop 900x560+0+0 +repage "$shots/$1.png" 2>/dev/null; }

# A stand-in for an agent's own program, found first on the app's PATH: it says what it was
# given and ends, which closes its tab.
mkdir -p "$work/bin"
printf '#!/bin/sh\necho "FAKE-AGENT: $*"\nsleep 4\n' > "$work/bin/claude"
chmod +x "$work/bin/claude"
# A stand-in for Ollama's program (its presence is what makes the local model selectable) and
# one for its chat API, which answers with a tool call (tools/fake-ollama.py).
printf '#!/bin/sh\nexit 0\n' > "$work/bin/ollama"
chmod +x "$work/bin/ollama"
ollama_port=$((20000 + n))
# A stand-in for ssh: it writes down what it was given (one line per run, each argument between
# angle brackets) and is a shell on this machine. No connection is made to anywhere. Asked to
# run tmux as a control-mode client "on the host", it runs it here on a server of this run's
# own, and ends as ssh does when its connection breaks (255) if that client is killed.
# Asked where it would connect (-G), it names this machine and the port in ssh-port.
cat > "$work/bin/ssh" <<SSH
#!/bin/sh
if [ "\$1" = -G ]; then printf 'hostname 127.0.0.1\nport %s\n' "\$(cat "$work/ssh-port")"; exit 0; fi
for a in "\$@"; do printf "<%s>" "\$a"; done >> "$work/ssh.log"
echo >> "$work/ssh.log"
for last in "\$@"; do :; done
# Two "hosts" that are other kinds of machine, each with a home of its own.
rh="$work/rh"; rs="$work/rs"
case " \$* " in
    *" me@armbox "*) rh="$work/rh-arm"; rs="$work/rs-arm"; [ "\$last" = "uname -sm" ] && { echo "Linux smokearch"; exit 0; } ;;
    *" me@oddbox "*) rh="$work/rh-odd"; rs="$work/rs-odd"; [ "\$last" = "uname -sm" ] && { echo "Plan9 mips"; exit 0; } ;;
esac
case "\$last" in
    "tmux -CC "*) tmux -S "$work/remote.sock" \${last#tmux }; status=\$?
                  [ \$status -gt 128 ] && exit 255; exit \$status ;;
    # What smarterterm runs on a host for the shells its own helper keeps there: run here,
    # with a home and a place for the sessions that are this run's own.
    *" on-host "*|"uname -sm"|"mkdir -p "*|"rm -f "*)
                  HOME="\$rh" SMARTERTERM_SESSIONS_DIR="\$rs" exec sh -c "\$last" ;;
esac
exec /bin/bash --noprofile
SSH
chmod +x "$work/bin/ssh"
# A session helper "built for another kind of host" (in truth this machine's, told apart by
# its last bytes), where the app is told to look for such helpers.
mkdir -p "$work/hosts"
cp "$bin/sthost" "$work/hosts/sthost-linux-smokearch"
printf 'smokearch' >> "$work/hosts/sthost-linux-smokearch"

failed=0; passed=0
check() { # check NAME COMMAND...: passes if the command succeeds
    local name=$1; shift
    if "$@" >/dev/null 2>&1; then passed=$((passed + 1)); echo "ok    $name"; return; fi
    failed=$((failed + 1)); echo "FAIL  $name"
    # A comparison that failed says what it found.
    if [ "$1" = is ]; then echo "      found:    $2"; echo "      expected: $3"; fi
}
eventually() { # eventually COMMAND...: the command succeeds within ten seconds
    local i
    for i in $(seq 100); do "$@" >/dev/null 2>&1 && return 0; sleep 0.1; done
    return 1
}
# In the settings window, each step that opens or closes a page or dialog waits for it to be
# drawn (xtest.py's mark and settle) rather than for a fixed time, and each change to the file is
# waited for (eventually): on a busy machine a dialog can take seconds to open, and a click or a
# key before then goes elsewhere. Keys and clicks after that arrive in order and need no wait.
scroll_to_end() { x mark $(for i in $(seq 20); do echo click 450 400 5; done) settle; }
count() { # count KIND: number of panes or tabs
    st --json "list-$1" | python3 -I -c "import sys,json; d=json.load(sys.stdin); print(len(d['$1'] if isinstance(d,dict) else d))"
}
shell_panes() { # the panes that are not agent panes: those a layout remembers
    st --json list-panes | python3 -I -c "import sys,json; print(sum(1 for p in json.load(sys.stdin)['panes'] if not p['is_agent_pane']))"
}
pane_id() { # pane_id shell|agent [index]
    st --json list-panes | python3 -I -c "import sys,json; p=[p['session_id'] for p in json.load(sys.stdin)['panes'] if p['is_agent_pane']==('$1'=='agent')]; print(p[${2:-0}])"
}
focused_pane() { # the active pane of the tab in view
    local tab; tab=$(st --json list-tabs | python3 -I -c "import sys,json; d=json.load(sys.stdin); d=d['tabs'] if isinstance(d,dict) else d; print([t['tab_id'] for t in d if t['is_active']][0])")
    st --json list-panes | python3 -I -c "import sys,json; p=[p for p in json.load(sys.stdin)['panes'] if str(p['tab_id'])=='$tab' and not p['is_agent_pane']]; print(([q for q in p if q['is_active']] or p)[0]['session_id'])"
}
pane_ids() { # the panes that are not agent panes, by id
    st --json list-panes | python3 -I -c "import sys,json; print(' '.join(p['session_id'] for p in json.load(sys.stdin)['panes'] if not p['is_agent_pane']))"
}
profile_of() { # profile_of PANE: the name of the profile the pane runs
    st --json list-panes | python3 -I -c "import sys,json; print([p['profile'] for p in json.load(sys.stdin)['panes'] if p['session_id']=='$1'][0])"
}
kept() { HOME="$work/rh" SMARTERTERM_SESSIONS_DIR="$work/rs" "$bin/sthost" on-host "$@"; }   # the "host's" kept sessions
some_pane_has() { local pane; for pane in $(pane_ids); do screen_has "$1" "$pane" && return 0; done; return 1; }
windows() { # how many windows, then the quake window's visible/focused/size, if there is one
    st --json list-windows | python3 -I -c "
import sys, json
d = json.load(sys.stdin); d = d['windows'] if isinstance(d, dict) else d
q = [w for w in d if w.get('is_quake')]
# (Without a window manager GTK takes a few pixels of the size for the window's own border.)
size = lambda w: 'across' if w['width'] >= 1260 and 380 <= w['height'] <= 400 else '%sx%s' % (w['width'], w['height'])
print(len(d), *([q[0]['is_visible'], q[0]['is_focused'], size(q[0])] if q else []))"
}
screen_has() { st capture-pane ${2:+-t "$2"} -l 400 | grep -qF -- "$1"; }
events_have() { grep -qF -- "$1" "$work/events.jsonl"; }
is() { [ "$1" = "$2" ]; }
# The app is started holding a marker file open without close-on-exec, as libraries in a GTK
# process leave some of their files; the programs it starts must not get it.
: > "$work/leak-marker"
holds_marker() { [ -n "$1" ] && ls -l "/proc/$1/fd" 2>/dev/null | grep -q leak-marker; }
none_hold_marker() { [ -n "$1" ] && for pid in "$@"; do ! holds_marker "$pid" || return 1; done; }
red_pixels() { # red_pixels [right]: how many pixels of the window (or of its 16 rightmost columns,
               # where the scrollbar is) are the red of a failed command's mark
    st screenshot -o "$work/red.png" >/dev/null && convert "$work/red.png" -depth 8 txt:- | python3 -I -c "
import sys, re
n, width, right = 0, 0, '${1:-}' == 'right'
for line in sys.stdin:
    if line.startswith('#'):
        width = int(re.search(r': (\d+),', line).group(1))
        continue
    m = re.match(r'(\d+),\d+: \((\d+),(\d+),(\d+)', line)
    if m and (not right or int(m.group(1)) >= width - 16):
        r, g, b = map(int, m.groups()[1:])
        n += r > 170 and g < 110 and b < 100
print(n)"
}

settings() { # settings [EXTRA-JSON-MEMBERS [MORE-PROFILES]]
    # The questions before closing several tabs and before a paste are off unless a test is
    # about them (it then names all three).
    local quiet='"warning.confirmCloseAllTabs": false, "warning.multiLinePaste": false, "warning.largePaste": false,'
    case "${1:-}" in *'"warning.'*) quiet= ;; esac
    cat > "$home/.config/smarterterm/settings.json" <<JSON
{ "defaultProfile": "Bash", "acpAgent": "custom:mock",
  "acpCustomCommand": "python3 -I $repo/docs/research/spike-b/mock_acp_agent.py",
  $quiet ${1:-}
  "profiles": { "list": [ { "name": "Python", "hidden": true }, { "name": "IPython", "hidden": true }${2:-} ] } }
JSON
}

launch() {
    ( unset WAYLAND_DISPLAY ZDOTDIR PYTHONSTARTUP XDG_DATA_HOME; cd "$work"
      # What keeps the app off the real desktop is exported on lines of its own, so that a
      # mistake in the long command below cannot drop it.
      export DISPLAY=":$n" HOME="$home" XDG_RUNTIME_DIR="$runtime" XDG_CONFIG_HOME="$home/.config"
      export DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent/bus GDK_BACKEND=x11
      export SMARTERTERM_TMUX_SOCKET="$work/tmux.sock" SCREENDIR="$work/screens"
      exec 9<"$work/leak-marker"   # a file the app holds open; see holds_marker
      DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent/bus HOME="$home" SHELL=/bin/bash DISPLAY=":$n" PATH="$work/bin:$PATH" \
      SMARTERTERM_TMUX_SOCKET="$work/tmux.sock" SCREENDIR="$work/screens" OLLAMA_HOST="127.0.0.1:$ollama_port" \
      SMARTERTERM_HOST_HELPERS="$work/hosts" \
      GDK_BACKEND=x11 GSK_RENDERER=cairo XDG_RUNTIME_DIR="$runtime" XDG_CONFIG_HOME="$home/.config" \
      XDG_STATE_HOME="$home/.local/state" exec "$bin/smarterterm" > "$work/app.log" 2>&1 ) &
    app=$!
    sleep 2.5
    export SMARTERTERM_SOCKET="$runtime/smarterterm/$app.sock" XDG_RUNTIME_DIR="$runtime"
    x click 300 200; sleep 0.3
}

cleanup() {
    # Session hosts of this run: only those under our own runtime directory.
    for id in $(XDG_RUNTIME_DIR="$runtime" "$bin/sthost" list 2>/dev/null | cut -f1); do
        XDG_RUNTIME_DIR="$runtime" "$bin/sthost" kill "$id" 2>/dev/null
    done
    # Only ever the server on our own socket, and screens in our own directory.
    [ -S "$work/tmux.sock" ] && tmux -S "$work/tmux.sock" kill-server 2>/dev/null
    [ -S "$work/remote.sock" ] && tmux -S "$work/remote.sock" kill-server 2>/dev/null
    for id in $(kept list 2>/dev/null | cut -f1); do kept kill "$id" 2>/dev/null; done
    for screen in $(SCREENDIR="$work/screens" screen -ls 2>/dev/null | awk '/^\t/ { print $1 }'); do
        SCREENDIR="$work/screens" screen -S "$screen" -X quit 2>/dev/null
    done
    kill "$app" 2>/dev/null; sleep 0.5; kill -9 "$app" 2>/dev/null
    [ -n "${listener:-}" ] && kill "$listener" 2>/dev/null
    [ -n "${fake_ollama:-}" ] && kill "$fake_ollama" 2>/dev/null
    kill "$xvfb" 2>/dev/null; wait 2>/dev/null
    if [ "${KEEP:-0}" = 1 ]; then echo "kept: $work"; else rm -rf "$work"; fi
}
trap cleanup EXIT

( unset WAYLAND_DISPLAY; DISPLAY= exec Xvfb ":$n" -screen 0 1280x800x24 >/dev/null 2>&1 ) & xvfb=$!
sleep 1
kill -0 "$xvfb" 2>/dev/null || { echo "Xvfb did not start on :$n (display in use?)" >&2; exit 2; }

settings
launch
st listen > "$work/events.jsonl" 2>&1 & listener=$!
sleep 0.5

# ---- a shell, tabs and panes ----
x type "echo smoke-one" key Return sleep 0.5
check "typing reaches the shell" screen_has "smoke-one"
x key alt+shift+plus sleep 1.2
check "Alt+Shift+Plus splits the pane" is "$(count panes)" 2
x key ctrl+shift+w sleep 0.8
check "Ctrl+Shift+W closes it" is "$(count panes)" 1
x key ctrl+shift+t sleep 1.2
check "Ctrl+Shift+T opens a tab" is "$(count tabs)" 2
x key ctrl+shift+w sleep 0.8
check "closing its only pane closes the tab" is "$(count tabs)" 1
# A pane closed in a tab that is not in view (here from outside, through stctl): the keyboard stays
# in the tab that is.
x key ctrl+shift+t sleep 1.2 key alt+shift+plus sleep 1.2 key ctrl+pgup sleep 0.8
hidden=$(st --json list-panes | python3 -I -c "import sys,json; print(json.load(sys.stdin)['panes'][-1]['session_id'])")
st kill-pane -t "$hidden" >/dev/null; sleep 0.8
x type "echo still-typing-here" key Return sleep 0.8
check "a pane closed in a tab out of view leaves the keyboard where it was" sh -c "[ $(count panes) = 2 ] && '$bin/stctl' capture-pane -t '$(focused_pane)' | grep -q '^still-typing-here'"
st kill-pane -t "$(st --json list-panes | python3 -I -c "import sys,json; print(json.load(sys.stdin)['panes'][-1]['session_id'])")" >/dev/null; sleep 0.8
x type "echo after-the-tab-went" key Return sleep 0.8
check "and so does the last pane of such a tab, which ends the tab" sh -c "[ $(count tabs) = 1 ] && '$bin/stctl' capture-pane | grep -q '^after-the-tab-went'"

# ---- shell integration and the error indicator ----
check "no command is marked as failed before one has" is "$(red_pixels)" 0
x type "ls /nonexistent-smoke" key Return sleep 0.8
check "a failed command is reported with its exit code" events_have '"osc:133;D;2"'
check "capture of the last command starts at its prompt" sh -c "'$bin/stctl' capture-pane --last-prompt | head -1 | grep -q 'ls /nonexistent-smoke'"
check "and knows how that command ended" sh -c "'$bin/stctl' --json capture-pane --last-prompt | grep -q '\"exit_code\": *2'"
check "a failed command gets a red mark beside it" test "$(red_pixels)" -ge 20
x type "seq 1 60" key Return sleep 0.6
check "out of view, the failed command is still marked on the scrollbar" test "$(red_pixels right)" -ge 4
x key ctrl+shift+p sleep 0.5 type "previous failed" sleep 0.3 key Return sleep 0.8
check "Scroll to the previous failed command finds it in the history" sh -c "grep -F 'ScrollToPreviousFailedCommand' '$work/events.jsonl' | grep -q '\"applied\":true'"
x key ctrl+shift+end sleep 0.3

# ---- padding round the text: taken away by a live settings change, more columns fit ----
x type "stty size > $work/size-padded" key Return sleep 0.5
cat > "$home/.config/smarterterm/settings.json" <<JSON
{ "defaultProfile": "Bash", "acpAgent": "custom:mock",
  "acpCustomCommand": "python3 -I $repo/docs/research/spike-b/mock_acp_agent.py",
  "profiles": { "defaults": { "padding": "0" }, "list": [ { "name": "Python", "hidden": true }, { "name": "IPython", "hidden": true } ] } }
JSON
sleep 1.5
x type "stty size > $work/size-bare" key Return sleep 0.5
check "without padding the same window holds more columns (padding)" \
    sh -c "[ \$(cut -d' ' -f2 '$work/size-bare') -gt \$(cut -d' ' -f2 '$work/size-padded') ]"
cat > "$home/.config/smarterterm/settings.json" <<JSON
{ "defaultProfile": "Bash", "acpAgent": "custom:mock",
  "acpCustomCommand": "python3 -I $repo/docs/research/spike-b/mock_acp_agent.py",
  "profiles": { "defaults": { "padding": "0", "scrollbarState": "hidden" }, "list": [ { "name": "Python", "hidden": true }, { "name": "IPython", "hidden": true } ] } }
JSON
sleep 1.5
x type "stty size > $work/size-nobar" key Return sleep 0.5
check "without the scrollbar, more still (scrollbarState hidden)" \
    sh -c "[ \$(cut -d' ' -f2 '$work/size-nobar') -gt \$(cut -d' ' -f2 '$work/size-bare') ]"
settings
sleep 1.5
mkdir -p "$home/smoke-dir"
x type "cd ~/smoke-dir" key Return sleep 0.6
check "a tab whose program sets no title is named by its folder, as it changes" sh -c "'$bin/stctl' --json list-tabs | grep -q '\"title\": *\"smoke-dir\"'"
x type "cd" key Return sleep 0.4

# ---- the kitty keyboard protocol: every key as an escape code, with releases ----
cat > "$work/keys.py" <<'PY'
import os, select, sys, termios, time, tty
fd = sys.stdin.fileno(); before = termios.tcgetattr(fd); tty.setraw(fd)
os.write(1, b"\x1b[>11u")  # disambiguate (1), event types (2), all keys as escape codes (8)
got, end = b"", time.time() + 4
while time.time() < end:
    if select.select([fd], [], [], 0.1)[0]:
        got += os.read(fd, 256)
os.write(1, b"\x1b[<u"); termios.tcsetattr(fd, termios.TCSADRAIN, before)
open(sys.argv[1], "w").write(repr(got))
PY
x type "python3 -I $work/keys.py $work/keys.out" key Return sleep 1 key a sleep 0.2 key shift+a sleep 0.2 key ctrl+a sleep 4.5
check "kitty keyboard: keys as escape codes, presses and releases, Shift and Ctrl" sh -c "for want in '[97u' '[97;1:3u' '[97;2u' '[97;2:3u' '[97;5u' '[97;5:3u'; do grep -qF \"\$want\" '$work/keys.out' || exit 1; done"

# ---- an animated image (iTerm2 protocol): its frames take turns ----
convert -size 60x60 -delay 50 xc:red xc:blue -loop 0 "$work/anim.gif"
printf '#!/bin/sh\nprintf "\\033]1337;File=inline=1:%%s\\007\\n" "$(base64 -w0 %s)"\n' "$work/anim.gif" > "$work/anim.sh"
chmod +x "$work/anim.sh"
x type "clear; $work/anim.sh" key Return sleep 1
# Screenshots first, quickly one after another (a frame shows for half a second), counted after.
for i in 1 2 3 4 5 6 7 8; do DISPLAY=":$n" import -window root -crop 900x560+0+0 +repage "$shots/anim-$i.png" 2>/dev/null; sleep 0.1; done
pure() { convert "$1" -depth 8 txt:- | grep -c "($2,$3,$4)"; } # pure FILE R G B: pixels of exactly that colour
reds=0; blues=0
for i in 1 2 3 4 5 6 7 8; do
    [ "$(pure "$shots/anim-$i.png" 255 0 0)" -gt 1000 ] && reds=$((reds + 1))
    [ "$(pure "$shots/anim-$i.png" 0 0 255)" -gt 1000 ] && blues=$((blues + 1))
done
check "an animated image shows its frames in turn" sh -c "[ $reds -gt 0 ] && [ $blues -gt 0 ]"
x type "clear" key Return sleep 0.3

# ---- selection, clipboard, clearing ----
x type "echo out-one; echo out-two" key Return sleep 0.5 key ctrl+shift+o sleep 0.3 key ctrl+shift+c sleep 0.3
check "Ctrl+Shift+O selects the last command's output" is "$(DISPLAY=:$n xclip -o -selection clipboard)" "$(printf 'out-one\nout-two')"
x type "seq 1 40" key Return sleep 0.5 key ctrl+shift+a sleep 0.3 key ctrl+shift+c sleep 0.3
check "select all and copy put the history on the clipboard" sh -c "[ \$(DISPLAY=:$n xclip -o -selection clipboard | wc -l) -ge 40 ]"
x type "seq 1 200" key Return sleep 0.5
x move 300 300 down 1 sleep 0.1 move 300 200 sleep 0.1 move 300 20 sleep 1.5 move 300 200 sleep 0.2 up 1 sleep 0.2 key ctrl+shift+c sleep 0.3
check "dragging a selection past the top edge scrolls the view" sh -c "DISPLAY=:$n xclip -o -selection clipboard > '$work/dragged'; grep -qx 150 '$work/dragged' && ! grep -q smoke-one '$work/dragged'"
# A drag with Alt held selects a block: the same columns of each row, one row to a line.
for i in 1 2 3 4 5 6 7 8 9 10 11 12; do echo "abcdefghijklmnopqrstuvwxyz0123456789"; done > "$work/block.txt"
x type "clear; cat $work/block.txt" key Return sleep 0.6
x hold Alt_L sleep 0.1 move 100 140 sleep 0.1 down 1 sleep 0.1 move 130 160 sleep 0.1 move 200 180 sleep 0.2 up 1 sleep 0.1 release Alt_L sleep 0.2 key ctrl+shift+c sleep 0.4
DISPLAY=:$n xclip -o -selection clipboard > "$work/block.out"
check "Alt+drag selects a block: the same columns of each row it crosses" \
    sh -c "[ \$(wc -l < '$work/block.out') = 2 ] && [ \$(sort -u '$work/block.out' | wc -l) = 1 ] && grep -qx '[a-z]\{6,20\}' '$work/block.out'"
x click 400 300 sleep 0.2
x move 100 140 sleep 0.1 down 1 sleep 0.1 move 130 160 sleep 0.1 move 200 180 sleep 0.2 up 1 sleep 0.2 key ctrl+shift+c sleep 0.4
check "without Alt the same drag takes the text between its ends" sh -c "DISPLAY=:$n xclip -o -selection clipboard | grep -qx 'abcdefghijklmnopqrstuvwxyz0123456789'"
printf '\033]52;c;c21va2Utb3NjNTI=\007' > "$work/osc52"
x type "cat $work/osc52" key Return sleep 0.6
check "a program can set the clipboard (OSC 52)" sh -c "DISPLAY=:$n xclip -o -selection clipboard | grep -q smoke-osc52"
x key ctrl+shift+k sleep 0.6
check "Ctrl+Shift+K clears screen and history" sh -c "[ \$('$bin/stctl' capture-pane | grep -vc '^\s*$') -le 1 ]"

# ---- drag and drop is covered by hand; the context menu by its effect ----
x click 400 150 3 sleep 0.8
shot context-menu
x click 465 282 sleep 1.0   # "Split pane right"
check "the right-click menu splits the pane" is "$(count panes)" 2
x type "exit 3" key Return sleep 1.0
check "a pane whose program failed stays (closeOnExit)" is "$(count panes)" 2
x key Return sleep 0.8
check "and Enter dismisses it" is "$(count panes)" 1

# ---- search and prompts: no crash, keyboard returns ----
x type "echo needle-a; echo needle-b" key Return sleep 0.4
x key ctrl+shift+f sleep 0.5 type "needle" sleep 0.5 key Return sleep 0.3
shot search
x key Escape sleep 0.4 key ctrl+shift+z sleep 0.3 key ctrl+shift+x sleep 0.3
x type "echo after-search" key Return sleep 0.5
check "the keyboard is back in the shell after a search" screen_has "after-search"

# ---- formulas and Markdown ----
printf '# Title\n\nSome **bold** text and $E = mc^2$.\n' > "$work/doc.md"
x type "$bin/stex 'x^2' && echo stex-ok; $bin/stmd $work/doc.md && echo stmd-ok" key Return sleep 2.0
shot formulas
check "stex draws a formula" screen_has "stex-ok"
check "stmd shows a Markdown document" screen_has "stmd-ok"

# ---- a text typed for you, focus mode, a pane zoomed, typing broadcast ----
convert -size 64x64 xc:'#ff00ff' "$work/magenta.png"
settings '"copyFormatting": true, "actions": [ { "command": { "action": "sendInput", "input": "echo typed-for-me\r" }, "keys": "ctrl+alt+g", "name": "Say typed" } ],' \
    ", { \"name\": \"Pictured\", \"commandline\": \"bash --norc\", \"backgroundImage\": \"$work/magenta.png\", \"tabColor\": \"#00ff00\" }"
sleep 1.5
winfo() { st --json list-windows | python3 -I -c "import sys,json; d=json.load(sys.stdin); d=d['windows'] if isinstance(d,dict) else d; print(d[0]['$1'])"; }
tinfo() { st --json list-tabs | python3 -I -c "import sys,json; d=json.load(sys.stdin); d=d['tabs'] if isinstance(d,dict) else d; print([t['$1'] for t in d if t['is_active']][0])"; }
cols_of() { st --json list-panes | python3 -I -c "import sys,json; print([p['columns'] for p in json.load(sys.stdin)['panes'] if p['session_id']=='$1'][0])"; }
lines_of() { st capture-pane -t "$1" -l 60 | grep -c "^$2"; }   # lines_of PANE TEXT: lines of the pane that start with TEXT
x key ctrl+alt+g sleep 0.6
check "a text written down in the settings is typed by its key (sendInput)" is "$(lines_of "$(focused_pane)" typed-for-me)" 1
x key ctrl+shift+p sleep 0.5 type "say typed" sleep 0.4 key Return sleep 0.6
check "and from the command palette, under its name" is "$(lines_of "$(focused_pane)" typed-for-me)" 2
# Suggestions: the commands run here before and the texts of the settings; one chosen is typed,
# and a command from the pane's past is left at the prompt for the user to send.
x key ctrl+shift+p sleep 0.5 type "suggestions" sleep 0.4 key Return sleep 1
x type "echo typed" sleep 0.5 key Return sleep 0.8
check "a command chosen from the suggestions is typed at the prompt, not sent" \
    sh -c "'$bin/stctl' capture-pane -l 60 | grep -v '^\s*\$' | tail -1 | grep -q 'smoke\\$ echo typed-for-me' && [ \$('$bin/stctl' capture-pane -l 60 | grep -c '^typed-for-me') = 2 ]"
x key Return sleep 0.6
check "and Enter sends it" is "$(lines_of "$(focused_pane)" typed-for-me)" 3
x key ctrl+shift+p sleep 0.5 type "suggestions" sleep 0.4 key Return sleep 1
x type "say typed" sleep 0.5 key Return sleep 0.8
check "a text of the settings chosen there is typed as it is" is "$(lines_of "$(focused_pane)" typed-for-me)" 4
x key ctrl+shift+p sleep 0.5 type "focus mode" sleep 0.4 key Return sleep 0.8
check "focus mode takes the title bar and the tabs out of the way" is "$(winfo focus_mode)" True
x type "echo still-typing" key Return sleep 0.4
check "the terminal works as before in it" is "$(lines_of "$(focused_pane)" still-typing)" 1
x key ctrl+shift+p sleep 0.5 type "focus mode" sleep 0.4 key Return sleep 0.8
check "and asked again, they are back" is "$(winfo focus_mode)" False
left=$(focused_pane)
x key alt+shift+plus sleep 1.2
right=$(focused_pane); half=$(cols_of "$right")
x key ctrl+shift+p sleep 0.5 type "zoom the pane" sleep 0.4 key Return sleep 1
check "a zoomed pane fills its tab" sh -c "[ $(tinfo is_zoomed) = True ] && [ $(cols_of "$right") -gt $((half * 2 - 6)) ]"
x key ctrl+shift+p sleep 0.5 type "zoom the pane" sleep 0.4 key Return sleep 1
check "and goes back to its place" is "$(tinfo is_zoomed)/$(cols_of "$right")" "False/$half"
x key ctrl+shift+p sleep 0.5 type "broadcast input" sleep 0.4 key Return sleep 0.8
check "with broadcast input on, every pane of the tab says so" \
    is "$(tinfo is_broadcasting) $(st --json list-panes | python3 -I -c "import sys,json; print(sum(1 for p in json.load(sys.stdin)['panes'] if p['badge']=='Broadcast'))")" "True 2"
x type "echo to-both-panes" key Return sleep 0.8
check "and what is typed in one goes to the other too" is "$(lines_of "$left" to-both-panes)/$(lines_of "$right" to-both-panes)" "1/1"
x key ctrl+shift+p sleep 0.5 type "broadcast input" sleep 0.4 key Return sleep 0.8
x type "echo only-here" key Return sleep 0.6
check "turned off, typing stays where it is" is "$(tinfo is_broadcasting)/$(lines_of "$left" only-here)/$(lines_of "$right" only-here)" "False/0/1"
# Panes change places, a split is turned, a pane becomes a tab, tabs are moved and closed.
tab_panes() { local tab; tab=$(tinfo tab_id); st --json list-panes | python3 -I -c "import sys,json; print(' '.join(p['session_id'] for p in json.load(sys.stdin)['panes'] if str(p['tab_id'])=='$tab' and not p['is_agent_pane']))"; }
position() { st --json list-tabs | python3 -I -c "import sys,json; d=json.load(sys.stdin); d=d['tabs'] if isinstance(d,dict) else d; print([i for i,t in enumerate(d) if t['is_active']][0])"; }
pinfo() { st --json list-panes | python3 -I -c "import sys,json; print([p['$2'] for p in json.load(sys.stdin)['panes'] if p['session_id']=='$1'][0])"; }
palette() { x key ctrl+shift+p sleep 0.5 type "$1" sleep 0.4 key Return sleep "${2:-1}"; }
palette "swap with the pane to the left"
check "two panes change places, the keyboard staying with its pane" is "$(tab_panes)/$(focused_pane)" "$right $left/$right"
palette "turn the split"
check "a split is turned from side by side to one above the other" sh -c "[ $(cols_of "$right") -gt $((half * 2 - 6)) ] && [ $(cols_of "$left") -gt $((half * 2 - 6)) ]"
tabs_n=$(count tabs)
palette "move the pane to a tab" 1.2
check "a pane moved to a tab of its own keeps its program and what it showed" \
    is "$(count tabs)/$(tab_panes)/$(lines_of "$right" to-both-panes)" "$((tabs_n + 1))/$right/1"
x key ctrl+shift+t sleep 1 key ctrl+shift+t sleep 1 key ctrl+Page_Up sleep 0.5 key ctrl+Page_Up sleep 0.5
palette "close the tabs to the right" 1.2
check "the tabs to the right of one are closed, the rest stay" is "$(count tabs)/$(focused_pane)" "$((tabs_n + 1))/$right"
at=$(position)
palette "move the tab to the left"
check "a tab is moved along the row" is "$(position)" "$((at - 1))"
palette "move the tab to the right"
# Selecting with the keyboard, and a copy that keeps the look.
x type "echo mark-me-please" key Return sleep 0.5 key ctrl+shift+m sleep 0.5
check "Ctrl+Shift+M starts mark mode" is "$(pinfo "$right" mark_mode)" True
x key Up sleep 0.2 key Home sleep 0.2 key shift+End sleep 0.3 key Return sleep 0.6
check "arrows move the mark, Shift stretches the selection, Enter copies it and leaves the mode" \
    is "$(DISPLAY=:$n xclip -o -selection clipboard)/$(pinfo "$right" mark_mode)" "mark-me-please/False"
check "with copyFormatting the copy is offered as HTML too, in the terminal's look" \
    sh -c "DISPLAY=:$n xclip -o -selection clipboard -t text/html | grep -q 'white-space:pre.*mark-me-please</div>'"
check "and as Rich Text Format, for the programs that take that" \
    sh -c "DISPLAY=:$n xclip -o -selection clipboard -t text/rtf | grep -q '^{.rtf1.*fcharset0 .*chcbpat2 .*mark-me-please}}\$'"
x type "echo typing-again" key Return sleep 0.4
check "and the keys go to the program again" is "$(lines_of "$right" typing-again)" 1
# A profile's picture behind the text, and its colour on the tab.
palette "pictured" 1.5
check "a profile's tabColor marks its tab" is "$(tinfo color)" "#00ff00"
st screenshot -o "$work/pictured.png" >/dev/null
check "a profile's backgroundImage is drawn behind its text" \
    sh -c "[ \$(convert '$work/pictured.png' -depth 8 txt:- | grep -c '(255,0,255') -gt 100000 ]"
x key ctrl+shift+w sleep 0.8
st kill-pane -t "$right" >/dev/null; sleep 0.8
st focus-pane -t "$left" >/dev/null; sleep 0.6

# ---- program status and the sidebar ----
x key ctrl+shift+s sleep 0.6
printf '\033]7501;state=blocked:kind=question\007' > "$work/status"
x type "cat $work/status" key Return sleep 0.6
shot sidebar
# "Agents" in its header keeps only the tabs an agent works in: here, the one whose program
# has just reported a state of its own, as agents do.
x key ctrl+shift+t sleep 1.2
tabs_listed() { st --json sidebar "$@" | python3 -I -c "import sys,json; d=json.load(sys.stdin); print(d['tabs_listed'], d['agents_only'])"; }
all_tabs=$(count tabs)
check "the sidebar lists every tab" is "$(tabs_listed)" "$all_tabs False"
check "with Agents on, only the tabs an agent works in" is "$(tabs_listed --agents-only on)" "1 True"
check "which the list of tabs says too" is "$(st --json list-tabs | python3 -I -c "import sys,json; d=json.load(sys.stdin); d=d['tabs'] if isinstance(d,dict) else d; print(sum(t['has_agent'] for t in d))")" 1
check "and off again, all of them" is "$(tabs_listed --agents-only off)" "$all_tabs False"
x key ctrl+shift+w sleep 0.8
x key ctrl+shift+s sleep 0.4

# ---- a tab's own colour, the new-tab menu, the look without the keyboard, the list of tabs, a pane to another tab ----
settings '"tabSwitcherMode": "mru", "actions": [ { "command": { "action": "movePane", "index": 0 }, "keys": "ctrl+alt+m" } ], "newTabMenu": [ { "type": "profile", "profile": "Dim" }, { "type": "separator" }, { "type": "folder", "name": "The rest", "entries": [ { "type": "remainingProfiles" } ] } ],' \
    ', { "name": "Dim", "commandline": "bash --norc", "background": "#102030", "unfocusedAppearance": { "background": "#302010" } }, { "name": "Glass", "commandline": "bash --norc", "background": "#000000", "opacity": 50 }'
sleep 1.5
palette "tab colour" 1
x type "#12ab34" sleep 0.3 key Return sleep 0.8
check "a tab is given a colour of its own (tab colour)" is "$(tinfo color)" "#12ab34"
palette "tab colour" 1
x key ctrl+a key BackSpace key Return sleep 0.8
check "and goes back to its profile's" is "$(tinfo color)" ""
# The menu beside "+", laid out by the settings: the profile named first, the rest in a folder.
x key ctrl+shift+space sleep 1
shot newtab-menu
x key Return sleep 1.5
check "the new-tab menu is laid out by newTabMenu: its first entry opens that profile" is "$(count tabs)/$(pinfo "$(focused_pane)" profile)" "2/Dim"
# A profile's look for panes without the keyboard.
of_colour() { st screenshot -o "$work/look.png" >/dev/null && convert "$work/look.png" -depth 8 txt:- | grep -c "($1,$2,$3[,)]"; } # pixels of the window of exactly that colour
check "a pane with the keyboard has the profile's own colours" sh -c "[ $(of_colour 16 32 48) -gt 50000 ] && [ $(of_colour 48 32 16) = 0 ]"
x key alt+shift+plus sleep 1.5
check "and without it the look of unfocusedAppearance" sh -c "[ $(of_colour 48 32 16) -gt 50000 ] && [ $(of_colour 16 32 48) = 0 ]"
x key alt+Left sleep 0.8
check "which it leaves when the keyboard comes back" sh -c "[ $(of_colour 16 32 48) -gt 50000 ] && [ $(of_colour 48 32 16) = 0 ]"
x key alt+Right sleep 0.6
x key ctrl+shift+w sleep 0.8
# The list of tabs: three tabs, the first looked at last but one.
x key ctrl+shift+t sleep 1.2 key ctrl+alt+1 sleep 0.6
check "three tabs, the first in view" is "$(count tabs)/$(position)" "3/0"
x key ctrl+Tab sleep 0.8
check "with tabSwitcherMode mru, Ctrl+Tab goes to the tab used before this one" is "$(position)" 2
x hold Control_L key Tab sleep 0.4
shot tab-switcher
x key Tab sleep 0.4 release Control_L sleep 0.8
check "held, it walks on through the list; letting go of Ctrl chooses" is "$(position)" 1
x hold Control_L key Tab sleep 0.4 key Escape sleep 0.4 release Control_L sleep 0.6
check "Escape leaves the tab as it was" is "$(position)" 1
palette "next tab" 1
check "asked for without a key held, the next tab is the next of the row" is "$(position)" 2
x key ctrl+shift+w sleep 0.8 key ctrl+shift+w sleep 0.8
# A pane moved into another tab: chosen from the list of tabs, and by a key with the tab's place.
first=$(focused_pane)
x key ctrl+shift+t sleep 1.2 type "echo moving-pane" key Return sleep 0.5
moved=$(focused_pane)
palette "move the pane to another tab" 1
shot move-pane-list
x key Return sleep 1.5
check "a pane moved into another tab joins it with its program and what it showed, and its own tab closes" \
    is "$(count tabs)/$(tab_panes)/$(focused_pane)/$(lines_of "$moved" moving-pane)" "1/$first $moved/$moved/1"
shot move-pane-joined
x key ctrl+shift+t sleep 1.2
third=$(focused_pane)
x key ctrl+alt+m sleep 1.5
check "Windows Terminal's movePane with an index moves it to the tab at that place" is "$(count tabs)/$(count panes)/$(focused_pane)" "1/3/$third"
st kill-pane -t "$third" >/dev/null; sleep 0.6
st kill-pane -t "$moved" >/dev/null; sleep 0.6
st focus-pane -t "$first" >/dev/null; sleep 0.4
# A profile's opacity: its background lets what is behind the window through (the compositor's
# part is in tools/wayland-check.sh; here, that the window's own picture is see-through there
# and nowhere else).
palette "new tab: glass" 1.5
st screenshot -o "$work/glass.png" >/dev/null
convert "$work/glass.png" -depth 8 txt:- > "$work/glass.txt"
check "a profile's opacity leaves its panes' background see-through, and the bars as solid as they were" \
    sh -c "[ $(grep -c '(0,0,0,12[78])' "$work/glass.txt") -gt 50000 ] && [ $(grep -c '(36,36,36,255)' "$work/glass.txt") -gt 20000 ] && [ $(grep -c ',0)' "$work/glass.txt") = 0 ]"
x key ctrl+shift+w sleep 0.8
st screenshot -o "$work/glass.png" >/dev/null
check "and the other profiles' panes are not" is "$(convert "$work/glass.png" -depth 8 txt:- | grep -c ',12[78])')" 0
check "back to one tab" is "$(count tabs)/$(count panes)" "1/1"

# ---- read-only, opacity keys, closing the other panes, reopening, restarting, tab search ----
pane=$(focused_pane)
palette "read-only" 1
x type "echo typed-while-read-only" key Return sleep 0.6
check "a read-only pane lets nothing typed through, and says why" \
    sh -c "[ $(pinfo "$pane" read_only) = True ] && [ $(lines_of "$pane" typed-while-read-only) = 0 ] && grep -q 'This pane is read-only' '$work/events.jsonl'"
palette "read-only" 1
x type "echo typed-again" key Return sleep 0.6
check "and lets it through again when turned off" is "$(pinfo "$pane" read_only)/$(lines_of "$pane" typed-again)" "False/1"
palette "more see-through" 1
check "the pane's opacity is changed from the command palette (adjustOpacity)" is "$(pinfo "$pane" opacity)" 90
x hold Control_L hold Shift_L click 400 300 4 release Shift_L release Control_L sleep 0.5
check "and with Ctrl, Shift and the wheel" is "$(pinfo "$pane" opacity)" 95
st screenshot -o "$work/dimmed.png" >/dev/null
check "which the background shows" test "$(convert "$work/dimmed.png" -depth 8 txt:- | grep -c ',24[123])')" -gt 50000
palette "more solid" 1
check "back to solid, as far as it goes" is "$(pinfo "$pane" opacity)" 100
cols=$(cols_of "$pane")
x hold Control_L click 400 300 4 click 400 300 4 release Control_L sleep 0.8
check "Ctrl and the wheel make the font larger" test "$(cols_of "$pane")" -lt "$cols"
palette "reset font size" 0.8
check "and it comes back to the profile's" is "$(cols_of "$pane")" "$cols"
# Three panes, two of them closed at once; then opened again, the latest first.
x type "cd /tmp" key Return sleep 0.3 key alt+shift+plus sleep 1.2 key alt+shift+minus sleep 1.2
third=$(focused_pane)
check "three panes" is "$(count panes)" 3
palette "close the other panes" 1
check "close the other panes leaves only the active one" is "$(count panes)/$(focused_pane)" "1/$third"
palette "reopen" 1.5
check "a closed pane is opened again, in a tab of its own, in its folder" is "$(count tabs)/$(pinfo "$(focused_pane)" cwd)" "2//tmp"
x key ctrl+shift+w sleep 0.8
palette "reopen" 1.5
check "and so is a tab closed with its last pane" is "$(count tabs)/$(pinfo "$(focused_pane)" cwd)" "2//tmp"
x key ctrl+shift+w sleep 0.8
check "back to one tab and pane" is "$(count tabs)/$(count panes)" "1/1"
# A pane started anew in its place.
before=$(focused_pane)
x type "echo before-restart" key Return sleep 0.4
palette "restart the pane" 1.5
after=$(focused_pane)
check "restart starts the pane's profile anew in its place" \
    sh -c "[ '$after' != '$before' ] && [ $(count panes) = 1 ] && [ $(lines_of "$after" before-restart) = 0 ]"
# The tabs listed for one to be chosen.
x key ctrl+shift+t sleep 1.2 key ctrl+alt+1 sleep 0.6
palette "search the tabs" 1
x key Down sleep 0.3 key Return sleep 0.6
check "search the tabs lists them, the one in view chosen first" is "$(count tabs)/$(position)" "2/1"
x key ctrl+shift+w sleep 0.8

# ---- the web, the folder, the pane's text to a file, a pane's own scheme, wt, ids of one's own ----
# A stand-in for the desktop's opener of web addresses and folders: it writes down what it was
# given. Nothing is opened, and checked first, so that no real browser is ever started.
mkdir -p "$home/.local/share/applications"
printf '#!/bin/sh\nprintf "%%s\\n" "$1" >> "%s/opened.log"\n' "$work" > "$work/bin/fake-open"
chmod +x "$work/bin/fake-open"
printf '[Desktop Entry]\nType=Application\nName=Stand-in opener\nExec=%s/bin/fake-open %%u\nMimeType=x-scheme-handler/https;x-scheme-handler/http;inode/directory;\nNoDisplay=true\n' "$work" \
    > "$home/.local/share/applications/st-fake-open.desktop"
printf '[Default Applications]\nx-scheme-handler/https=st-fake-open.desktop\nx-scheme-handler/http=st-fake-open.desktop\ninode/directory=st-fake-open.desktop\n' > "$home/.config/mimeapps.list"
opener() { HOME="$home" XDG_CONFIG_HOME="$home/.config" XDG_DATA_HOME="$home/.local/share" gio mime "$1" 2>/dev/null | head -1; }
if [ "$(opener x-scheme-handler/https | grep -c st-fake-open)$(opener inode/directory | grep -c st-fake-open)" != 11 ]; then
    echo "the stand-in opener is not the one the desktop would use; stopping before anything is opened" >&2; exit 1
fi
settings "\"actions\": [ { \"command\": { \"action\": \"exportBuffer\", \"path\": \"$work/exported.txt\" }, \"keys\": \"ctrl+alt+e\" }, { \"command\": { \"action\": \"setColorScheme\", \"colorScheme\": \"Campbell\" }, \"keys\": \"ctrl+alt+k\" }, { \"command\": { \"action\": \"wt\", \"commandline\": \"wt new-tab --title from-wt ; split-pane -H\" }, \"keys\": \"ctrl+alt+y\" }, { \"id\": \"User.hello\", \"command\": { \"action\": \"sendInput\", \"input\": \"echo hello-by-id\\r\" } } ], \"keybindings\": [ { \"id\": \"User.hello\", \"keys\": \"ctrl+alt+h\" } ],"
sleep 1.5
pane=$(focused_pane)
x type "cd /tmp ; echo find-me-on-the-web" key Return sleep 0.5 key ctrl+shift+o sleep 0.4
palette "search the web" 1.5
check "search the web looks the selection up (searchWeb)" grep -qx 'https://www.google.com/search?q=%22find-me-on-the-web%22' "$work/opened.log"
palette "open the pane's folder" 1.5
check "the pane's folder is handed to the file manager (openCWD)" grep -qxE '(file://)?/tmp' "$work/opened.log"
x key ctrl+alt+e sleep 0.8
check "the pane's text goes to a file (exportBuffer)" grep -qx 'find-me-on-the-web' "$work/exported.txt"
x key ctrl+alt+k sleep 0.8
st screenshot -o "$work/scheme.png" >/dev/null
check "a pane is given a colour scheme of its own (setColorScheme)" test "$(convert "$work/scheme.png" -depth 8 txt:- | grep -c '(12,12,12,255)')" -gt 100000
palette "colour scheme of the pane" 1
x type "profile's own" sleep 0.3 key Return sleep 0.8
st screenshot -o "$work/scheme.png" >/dev/null
check "and its profile's again, chosen from the list" test "$(convert "$work/scheme.png" -depth 8 txt:- | grep -c '(39,40,34,255)')" -gt 100000
x key ctrl+alt+h sleep 0.6
check "a key bound to an action by an id of one's own (the newer settings format)" is "$(lines_of "$pane" hello-by-id)" 1
x key ctrl+alt+y sleep 2
check "a wt command line opens what it says (wt)" is "$(count tabs)/$(tinfo title)/$(tab_panes | wc -w)" "2/from-wt/2"
x key ctrl+shift+w sleep 0.8 key ctrl+shift+w sleep 0.8
check "back to one tab" is "$(count tabs)/$(count panes)" "1/1"
x type "cd" key Return sleep 0.3   # back to the home folder, which later checks start from
rm -f "$home/.config/mimeapps.list"
settings
sleep 1.5

# ---- panes and tabs into other windows ----
win_of() { st --json list-panes | python3 -I -c "import sys,json; print([p['window_id'] for p in json.load(sys.stdin)['panes'] if p['session_id']=='$1'][0])"; }
first=$(focused_pane)
x key alt+shift+plus sleep 1.2
moving=$(focused_pane)
x type "echo going-places" key Return sleep 0.4
palette "move the pane to a new window" 1.5
check "a pane moves to a new window of its own, its program running" \
    sh -c "[ $(count windows) = 2 ] && [ $(win_of "$moving") != $(win_of "$first") ] && [ $(lines_of "$moving" going-places) = 1 ]"
x focus 300 200 sleep 0.4
palette "move the pane to another tab or window" 1
x key Return sleep 1.5
check "and back into the first window's tab, which the emptied window leaves with" \
    is "$(count windows)/$(win_of "$moving")/$(count panes)" "1/$(win_of "$first")/2"
st kill-pane -t "$moving" >/dev/null; sleep 0.6
x key ctrl+shift+t sleep 1.2
second=$(focused_pane)
palette "move the tab to a new window" 1.5
check "a tab moves to a new window" sh -c "[ $(count windows) = 2 ] && [ $(win_of "$second") != $(win_of "$first") ]"
st kill-pane -t "$second" >/dev/null; sleep 1
check "which closes with its last pane" is "$(count windows)/$(count tabs)" "1/1"
x focus 300 200 sleep 0.4   # the keyboard back to the first window, as a window manager would give it

# ---- endpoints of one's own, in the settings window ----
sfile="$home/.config/smarterterm/settings.json"
endpoints() { python3 -I -c "import json,sys; print(' '.join(p['id'] + ('+key' if p.get('apiKeyCredential') else '') + ':' + ','.join(m['id'] for m in p['models']) for p in json.load(open(sys.argv[1])).get('customModelProviders', [])))" "$sfile"; }
endpoints_are() { [ "$(endpoints)" = "$1" ]; }
settings '"customModelProviders": [ { "id": "smokeai", "apiContract": "openai-compatible", "baseUrl": "https://ai.example.invalid/v1", "models": [ { "id": "tiny-1" } ], "apiKeyCredential": "smokeai" } ],'
sleep 1.5
x mark key ctrl+comma settle move 450 400
scroll_to_end
x click 630 297
check "the settings window lists an endpoint of one's own, and Use makes its model the agent's" eventually grep -q '"acpModel": "custom:smokeai:tiny-1"' "$sfile"
check "and says that only Copilot and OpenCode can use one" eventually events_have 'Choose Copilot or OpenCode'
x mark click 450 356 settle type "second" click 450 274 sleep 0.3 type "http://127.0.0.1:9/v1" click 450 329 sleep 0.3 type "m1, m2" mark click 566 456 settle
eventually endpoints_are "smokeai+key:tiny-1 second:m1,m2"
check "Add writes a new one to the file, with its models (no key given, none asked of the keyring)" is "$(endpoints)" "smokeai+key:tiny-1 second:m1,m2"
x click 684 297
eventually endpoints_are "second:m1,m2"
check "the bin removes one" is "$(endpoints)" "second:m1,m2"
x mark click 746 57 settle   # (Escape would go nowhere: the focus went with the removed row)
settings
sleep 1.5

# ---- a window's name ----
wname() { st --json list-windows | python3 -I -c "import sys,json; d=json.load(sys.stdin); d=d['windows'] if isinstance(d,dict) else d; print(d[0]['name'])"; }
palette "rename window" 1
x type "night shift" key Return sleep 0.8
check "a window is given a name (openWindowRenamer)" is "$(wname)" "night shift"
settings '"actions": [ { "command": { "action": "renameWindow", "name": "" }, "keys": "ctrl+alt+r" } ],'
sleep 1.5
x key ctrl+alt+r sleep 0.6
check "and an empty renameWindow takes it away" is "$(wname)" ""
settings
sleep 1.5

# ---- Windows Terminal's settings for the mouse, pastes, titles and new tabs ----
# copyOnSelect and wordDelimiters: a double click on a path takes one part of it, straight to the clipboard.
settings '"copyOnSelect": true, "wordDelimiters": " /",'
sleep 1.5
echo -n | DISPLAY=:$n xclip -selection clipboard
x type "clear; for i in \$(seq 20); do echo aaaa/bbbbbbbbbbbbbbbbbbbbbbbb/cccc; done" key Return sleep 0.8
x click 120 200 click 120 200 sleep 0.6
check "a double click selects between wordDelimiters and copyOnSelect copies it" is "$(DISPLAY=:$n xclip -o -selection clipboard)" "bbbbbbbbbbbbbbbbbbbbbbbb"
x click 400 300 sleep 0.2 type "clear" key Return sleep 0.3
# trimPaste, and the question before several lines go to a program that would run them one by one.
settings '"warning.confirmCloseAllTabs": false, "warning.multiLinePaste": true, "warning.largePaste": true,'
sleep 1.5
x type "cat > $work/pasted" key Return sleep 0.5
printf 'one-line   ' | DISPLAY=:$n xclip -selection clipboard
x key ctrl+shift+v sleep 0.5 key Return sleep 0.3
printf 'first\nsecond\n' | DISPLAY=:$n xclip -selection clipboard
x key ctrl+shift+v sleep 0.8
check "a paste of several lines for a program without bracketed paste waits for a yes (warning.multiLinePaste)" is "$(cat "$work/pasted")" "one-line"
x key Return sleep 0.6 key ctrl+d sleep 0.5
check "and is pasted after it; a one-line paste loses its trailing blanks (trimPaste)" is "$(cat "$work/pasted" | tr '\n' ' ')" "one-line first second "
x type "clear" key Return sleep 0.3
# tabTitle and suppressApplicationTitle.
tabs_at_first=$(count tabs)
panes_at_first=" $(pane_ids) "
home_pane=$(focused_pane)
settings '"newTabPosition": "afterCurrentTab",' ', { "name": "Titled", "commandline": "bash --norc", "tabTitle": "Fixed title", "suppressApplicationTitle": true }'
sleep 1.5
st new-tab -p Titled > /dev/null; sleep 1.5
x type "printf '\\033]0;from the program\\007'" key Return sleep 0.6
check "a profile's tabTitle stays when suppressApplicationTitle turns the program's down" is "$(tinfo title)" "Fixed title"
# newTabPosition: a new tab beside the one in use, not at the end.
x key ctrl+shift+t sleep 1.2 key ctrl+alt+1 sleep 0.4
x key ctrl+shift+t sleep 1.2
where() { st --json list-tabs | python3 -I -c "import sys,json; d=json.load(sys.stdin); d=d['tabs'] if isinstance(d,dict) else d; print([i for i, t in enumerate(d) if t['is_active']][0])"; }
check "a new tab opens beside the tab in use (newTabPosition)" is "$(where)/$(count tabs)" "1/$((tabs_at_first + 3))"
# warning.confirmCloseAllTabs (on by default): a window with several tabs asks before closing.
settings
sleep 0.5
cp "$home/.config/smarterterm/settings.json" "$work/settings.saved"
sed -i 's/"warning.confirmCloseAllTabs": false,//' "$home/.config/smarterterm/settings.json"
sleep 1.5
x key alt+F4 sleep 1.2
check "a window with several tabs asks before it closes (warning.confirmCloseAllTabs)" is "$(kill -0 $app && count tabs)" "$((tabs_at_first + 3))"
x key Escape sleep 0.6
cp "$work/settings.saved" "$home/.config/smarterterm/settings.json"
sleep 1.5
# Back to the tabs there were, by closing exactly the panes this part opened.
for pane in $(pane_ids); do
    case "$panes_at_first" in *" $pane "*) ;; *) st kill-pane -t "$pane" > /dev/null; sleep 0.5 ;; esac
done
st focus-pane -t "$home_pane" > /dev/null; sleep 0.4
x click 300 200 sleep 0.3
# experimental.repositionCursorWithMouse: a click at the start of the prompt's row moves the
# cursor back to the start of what is typed (as far as the shell lets it go).
settings '' ', { "name": "Bash", "experimental.repositionCursorWithMouse": true }'
sleep 1.5
x type "clear" key Return sleep 0.5 type "echo xyz" sleep 0.3 click 12 64 sleep 0.4 type "Q" key Return sleep 0.6
check "a click on the command line moves the cursor there (repositionCursorWithMouse)" screen_has "Qecho"
x type "clear" key Return sleep 0.3
# rowsToScroll: one step of the wheel moves the view by that many rows (the number on the top row tells).
settings '"rowsToScroll": 10,'
sleep 1.5
x type "clear; seq 1 300" key Return sleep 0.8
top_row() { x clicks 200 64 3 sleep 0.3 key ctrl+shift+c sleep 0.3; DISPLAY=:$n xclip -o -selection clipboard | tr -dc '0-9'; }
live=$(top_row)
x click 400 300 4 sleep 0.6
scrolled=$(top_row)
check "a step of the wheel scrolls rowsToScroll rows" is "$(( ${live:-0} - ${scrolled:-0} ))" 10
x type "clear" key Return sleep 0.3
# focusFollowMouse: the pane under the pointer gets the keyboard.
settings '"focusFollowMouse": true,'
sleep 1.5
before_split=" $(pane_ids) "
x key alt+shift+plus sleep 1.2
x move 700 300 sleep 0.6
right=$(focused_pane)
x move 150 300 sleep 0.6
left=$(focused_pane)
check "the pane under the pointer gets the keyboard (focusFollowMouse)" sh -c "[ '$right' != '$left' ] && [ '$left' = '$home_pane' ]"
for pane in $(pane_ids); do
    case "$before_split" in *" $pane "*) ;; *) st kill-pane -t "$pane" > /dev/null; sleep 0.6 ;; esac
done
st focus-pane -t "$home_pane" > /dev/null; sleep 0.3
settings
sleep 1.5

# ---- settings reload ----
settings '"keybindings": [ { "keys": "ctrl+shift+e", "id": "Terminal.DuplicatePaneRight" } ],'
sleep 1.5
x key ctrl+shift+e sleep 1.2
check "a key added to the settings file works at once" is "$(count panes)" 2
x key ctrl+shift+w sleep 0.8
settings

# ---- a key chosen in the settings window: Keys page, the first row (New tab) ----
sleep 1.5
x mark key ctrl+comma settle mark click 634 52 settle mark click 450 209 settle
tabs_then=$(count tabs)
x key ctrl+shift+y sleep 0.3
check "a key pressed in the key dialog is taken by it, not by the window" is "$(count tabs)" "$tabs_then"
x key Return
check "a key chosen in the settings window is written to the file" eventually grep -qF '{ "id": "Terminal.OpenNewTab", "keys": "ctrl+shift+y" }' "$home/.config/smarterterm/settings.json"
x mark key Escape settle sleep 1
x key ctrl+shift+t sleep 1.2
check "and the old key no longer opens a tab" is "$(count tabs)" "$tabs_then"
x key ctrl+shift+y sleep 1.5
check "the new one does" is "$(count tabs)" $((tabs_then + 1))
x key ctrl+shift+w sleep 1
# "Default" in the same dialog.
x mark key ctrl+comma settle mark click 634 52 settle mark click 450 209 settle mark click 497 377 settle mark key Escape settle
check "Default gives the key back and the file no longer mentions it" eventually sh -c "! grep -q 'ctrl+shift+[ty]' '$home/.config/smarterterm/settings.json'"
settings

# ---- the Colours page: the default scheme duplicated, the copy renamed, then deleted ----
sleep 1.5
x mark key ctrl+comma settle mark click 510 52 settle mark click 474 222 settle mark key Return settle
check "Duplicate writes a full copy of a built-in scheme to the file" eventually grep -qF '{ "name": "Monokai (copy)", "foreground": "#f8f8f2"' "$home/.config/smarterterm/settings.json"
x mark click 573 228 settle key ctrl+a type "Renamed copy" mark key Return settle
check "Rename gives the copy its new name in the file" eventually sh -c "grep -qF '\"name\": \"Renamed copy\"' '$home/.config/smarterterm/settings.json' && ! grep -q 'Monokai (copy)' '$home/.config/smarterterm/settings.json'"
x mark click 662 228 settle mark click 524 346 settle
check "Delete takes the copy out of the file" eventually sh -c "! grep -q 'Renamed copy' '$home/.config/smarterterm/settings.json'"
# The keyboard is still in the settings window: Escape closes it, and the window's keys work again.
tabs_then=$(count tabs)
x mark key Escape settle key ctrl+shift+t sleep 1.2
check "after Delete, Escape still closes the settings window" is "$(count tabs)" $((tabs_then + 1))
x key ctrl+shift+w sleep 1
settings

# ---- the Profiles page: a profile added, renamed and deleted; one copied; a hidden one shown ----
sleep 1.5
file="$home/.config/smarterterm/settings.json"
x mark key ctrl+comma settle mark click 388 52 settle mark click 672 127 settle
check "Add writes a new profile to the file (profiles)" eventually grep -qE '"name": "New profile", "guid": "\{[-0-9a-f]{36}\}"' "$file"
# The keyboard is in the new profile's name.
x key ctrl+a type "Smoke" key Return
check "and its name is changed where it was typed" eventually grep -qE '"name": "Smoke", "guid"' "$file"
check "the new profile is in the new-tab menu" eventually sh -c "'$bin/stctl' list-profiles | grep -q Smoke"
x mark click 676 120 settle mark click 528 332 settle
check "Delete takes it out of the file" eventually sh -c "! grep -q Smoke '$file'"
tabs_then=$(count tabs)
x mark key Escape settle key ctrl+shift+t sleep 1.2
check "after deleting a profile, Escape still closes the settings window" is "$(count tabs)" $((tabs_then + 1))
x key ctrl+shift+w sleep 1
x mark key ctrl+comma settle mark click 388 52 settle click 596 401
check "Duplicate copies a found profile with its command line" eventually grep -qE '"name": "Bash \(copy\)", "guid": "\{[-0-9a-f]{36}\}", "commandline": "[^"]*bash"' "$file"
x mark key Escape settle mark key ctrl+comma settle mark click 388 52 settle click 667 263
check "Show puts a hidden profile back in the new-tab menu" eventually sh -c "! grep -q '\"Python\", \"hidden\"' '$file' && '$bin/stctl' list-profiles | grep -qx '.*Python.*'"
x mark key Escape settle
settings

# ---- rename a tab through the command palette ----
x key ctrl+shift+p sleep 0.5 type "rename" sleep 0.3 key Return sleep 0.8 type "smoke-tab" key Return sleep 0.8
check "a tab can be renamed" sh -c "'$bin/stctl' --json list-tabs | grep -q smoke-tab"

# ---- a task for the agent from the palette: its own program, in a tab behind this one ----
cat > "$home/.config/smarterterm/settings.json" <<JSON
{ "defaultProfile": "Bash", "acpAgent": "claude",
  "profiles": { "list": [ { "name": "Python", "hidden": true }, { "name": "IPython", "hidden": true } ] } }
JSON
sleep 1.5
tabs_then=$(count tabs)
x key ctrl+shift+p sleep 0.5 type "?say hi from smoke" sleep 0.3 key Return sleep 1.5
check "?task in the palette starts the agent's program in a new tab" is "$(count tabs)" $((tabs_then + 1))
last_pane=$(st --json list-panes | python3 -I -c "import sys,json; print(json.load(sys.stdin)['panes'][-1]['session_id'])")
check "and hands it the task" screen_has "FAKE-AGENT: say hi from smoke" "$last_pane"
sleep 3.5
x type "echo back-in-the-shell" key Return sleep 0.4
check "when that tab closes by itself, the keyboard is still in the shell" screen_has "back-in-the-shell"
# What the pane shows goes along with a task, without what looks like a secret.
x type "echo API_TOKEN=abc123secret and-then-it-failed" key Return sleep 0.4
x key ctrl+shift+p sleep 0.5 type "?why did that fail" sleep 0.3 key Return sleep 1.5
last_pane=$(st --json list-panes | python3 -I -c "import sys,json; print(json.load(sys.stdin)['panes'][-1]['session_id'])")
st capture-pane -t "$last_pane" -l 400 > "$work/task-context"
check "a task takes along what the pane shows" sh -c "grep -q 'FAKE-AGENT: why did that fail' '$work/task-context' && grep -q 'Context added by smarterterm' '$work/task-context' && grep -q 'and-then-it-failed' '$work/task-context'"
check "with what looks like a secret hidden" sh -c "grep -qF 'API_TOKEN=[hidden]' '$work/task-context' && ! grep -q abc123secret '$work/task-context'"
sleep 3.5
cat > "$home/.config/smarterterm/settings.json" <<JSON
{ "defaultProfile": "Bash", "acpAgent": "claude", "taskContextEnabled": false,
  "profiles": { "list": [ { "name": "Python", "hidden": true }, { "name": "IPython", "hidden": true } ] } }
JSON
sleep 1.5
x key ctrl+shift+p sleep 0.5 type "?only the words" sleep 0.3 key Return sleep 1.5
last_pane=$(st --json list-panes | python3 -I -c "import sys,json; print(json.load(sys.stdin)['panes'][-1]['session_id'])")
st capture-pane -t "$last_pane" -l 400 > "$work/task-context"
check "with taskContextEnabled off, only the words go" sh -c "grep -q 'FAKE-AGENT: only the words' '$work/task-context' && ! grep -q 'Context added' '$work/task-context'"
sleep 3.5
settings
sleep 1.0

# ---- looking at a running terminal from outside: what was asked of it, and a picture ----
check "an action is reported as an event (user_action)" events_have '"action":"Terminal.OpenTabRenamer"'
check "stctl screenshot writes a picture of the window" sh -c "'$bin/stctl' screenshot -o '$work/own.png' && head -c 4 '$work/own.png' | grep -q PNG"

# ---- the agent pane, with the mock agent ----
mkdir -p "$home/proj"
x type "cd proj" key Return sleep 0.4 type "ls /nonexistent-again" key Return sleep 0.6
x key ctrl+shift+period sleep 5
check "Ctrl+Shift+. opens the agent pane" sh -c "'$bin/stctl' --json list-panes | grep -q '\"is_agent_pane\": *true'"
check "the app was started holding the marker file (for the checks of what it passes on)" holds_marker "$app"
check "the agent helper and the shells get none of the app's other open files" none_hold_marker $(pgrep -f "wta --master smarterterm-$app") $(pgrep -P "$app" -x bash)
agent=$(pane_id agent 2>/dev/null)
x type "hello" key Return sleep 3
check "the agent answers in the pane" screen_has "MOCK-REPLY" "$agent"
# Agents decide by the session's folder what they trust (Gemini ignores the helper's tools elsewhere).
check "the agent's session starts in the pane's folder" screen_has "session folder: $home/proj" "$agent"
# The first message starts with the user's words (agents title a session by it), then our instructions.
check "the first message starts with what was typed" screen_has "prompt began: hello --- # Working in smarterterm" "$agent"
# A picture on the clipboard goes into the chat with Alt+V: the helper has no clipboard of its
# own and asks the terminal for it.
convert -size 40x30 xc:green "$work/clip.png"
DISPLAY=":$n" xclip -selection clipboard -t image/png -i "$work/clip.png"
check "stctl clipboard-image hands over a picture on the clipboard as a PNG file" \
    sh -c "f=\$('$bin/stctl' clipboard-image) && [ \"\$(identify -format '%wx%h' \"\$f\")\" = 40x30 ]"
x key alt+v sleep 2 type "what is this" key Return sleep 3
check "Alt+V in the agent pane attaches it, and the agent gets it with the prompt" screen_has "images: 1 (image/png" "$agent"
# With several panes in the tab, the one the agent looks at says so in its corner.
badges() { st --json list-panes | python3 -I -c "import sys,json; p=json.load(sys.stdin)['panes']; print(sum(1 for q in p if q['badge']=='Agent'), sum(1 for q in p if q['badge']=='Agent' and q['session_id']=='$(focused_pane)'))"; }
x key ctrl+shift+i sleep 0.5
check "a tab's only pane needs no mark" is "$(badges)" "0 0"
x key alt+shift+plus sleep 1.5
check "of two panes, the one with the keyboard is marked Agent" is "$(badges)" "1 1"
shot agent-badge
x key alt+Left sleep 0.6
check "and the mark follows the keyboard" is "$(badges)" "1 1"
x key alt+Right sleep 0.5 key ctrl+shift+w sleep 1 key ctrl+shift+i sleep 0.5
x key ctrl+shift+i sleep 0.5 type "ls /nonexistent-third" key Return sleep 1.5
check "the helper reports the failure (autofix_state detected)" events_have '"state":"detected"'
x key ctrl+alt+period sleep 4
check "Ctrl+Alt+. has the agent look at it (pending)" events_have '"state":"pending"'
shot agent-pane
# The sidebar lists the agent's sessions (asked of the helper), and one chosen there is gone to.
active_tab() { st --json list-tabs | python3 -I -c "import sys,json; d=json.load(sys.stdin); d=d['tabs'] if isinstance(d,dict) else d; print([t['tab_id'] for t in d if t['is_active']][0])"; }
agent_tab=$(active_tab)
x key ctrl+shift+s sleep 3
check "the sidebar lists the agent's recent sessions" sh -c "'$bin/stctl' --json sidebar | grep -q '\"agent_sessions\": *\[\"mock-session-1\"'"
x key ctrl+shift+t sleep 1.2
other_tab=$(focused_pane)
st sidebar --open-session mock-session-1 >/dev/null; sleep 3
check "one chosen there is gone to: the tab that shows it comes to the front" is "$(active_tab)" "$agent_tab"
st kill-pane -t "$other_tab" >/dev/null; sleep 1
x key ctrl+shift+s sleep 0.6
x key ctrl+shift+period sleep 0.8
check "hiding the pane keeps the helper" sh -c "pgrep -f 'wta --connect-master smarterterm-$app' >/dev/null"
# Choosing an earlier session in the helper's list of sessions: the helper asks for a new tab
# whose agent pane loads it (the mock agent replays one line naming it).
tabs_before=$(count tabs)
mkdir -p "$home/resumed"
win=$(st --json list-windows | python3 -I -c "import sys,json; d=json.load(sys.stdin); d=d['windows'] if isinstance(d,dict) else d; print(d[0]['window_id'])")
st publish "{\"type\":\"event\",\"method\":\"resume_in_new_agent_tab\",\"params\":{\"session_id\":\"mock-old-1\",\"window_id\":\"$win\",\"agent_id\":\"custom:mock\",\"cwd\":\"$home/resumed\"}}" >/dev/null
sleep 5
check "a session chosen in the agent's list opens in a new tab (resume)" is "$(count tabs)" $((tabs_before + 1))
check "and its agent pane loads that session" screen_has "MOCK-HISTORY of mock-old-1" "$(pane_id agent 1 2>/dev/null)"
check "in the session's folder" is "$(st --json list-panes | python3 -I -c "import sys,json; p=json.load(sys.stdin)['panes']; print([q['cwd'] for q in p if not q['is_agent_pane']][-1])")" "$home/resumed"
st kill-pane -t "$(st --json list-panes | python3 -I -c "import sys,json; p=json.load(sys.stdin)['panes']; print([q['session_id'] for q in p if not q['is_agent_pane']][-1])")" >/dev/null; sleep 1.0
# A session that ran in a terminal is resumed by the agent's own program in a new tab; the helper
# asks through stctl and reads the receipt (the stand-in `claude` prints what it was given).
receipt=$(st --json native-profile-resume --window-id "$win" '{"type":"event","method":"resume_in_new_agent_tab","params":{"request_id":"smoke-1","agent_id":"claude","session_id":"abc-123","resume_target":"native"}}')
check "a session that ran in a terminal is resumed by the agent's program (native-profile-resume)" sh -c "echo '$receipt' | grep -q '\"success\":true'"
sleep 1.0
check "which is given the session's id" screen_has "FAKE-AGENT: --resume abc-123" "$(echo "$receipt" | python3 -I -c "import sys,json; print(json.load(sys.stdin)['result']['session_id'])")"
sleep 4
check "the helper is told which custom agent is in use (get-settings)" sh -c "'$bin/stctl' get-settings --custom-acp-commands | grep -qF '\"custom:mock\"'"

# ---- the Python prompt, if there is a Python ----
if [ -x /usr/bin/python3 ]; then
    cat > "$home/.config/smarterterm/settings.json" <<JSON
{ "defaultProfile": "Bash",
  "profiles": { "list": [ { "name": "Py", "commandline": "/usr/bin/python3", "closeOnExit": "always" },
                          { "name": "Python", "hidden": true }, { "name": "IPython", "hidden": true } ] } }
JSON
    sleep 1.5
    x key ctrl+shift+p sleep 0.5 type "new tab: py" sleep 0.4 key Return sleep 2.0
    x type "1/0" key Return sleep 1.0
    check "an exception at the Python prompt is a failed command" events_have '"osc:133;D;1"'
    x type "exit()" key Return sleep 1.0
fi

# ---- fish, if there is one: a fish older than 4 marks nothing by itself and gets our script ----
if command -v fish >/dev/null; then
    st new-tab -p fish >/dev/null; sleep 2.5
    x type "sh -c 'exit 9'" key Return sleep 1.0
    check "a failed command in fish is reported with its exit code" events_have '"osc:133;D;9"'
    # `exit` alone would end fish with that 9, and a pane whose program failed stays open.
    x type "exit 0" key Return sleep 1.0
fi

# ---- a tmux session as tabs and panes, if there is a tmux; on a server of our own ----
if command -v tmux >/dev/null; then
    tm() { tmux -S "$work/tmux.sock" "$@"; }
    tabs_before=$(count tabs)
    x key ctrl+shift+p sleep 0.5 type "attach to tmux" sleep 0.4 key Return sleep 3
    check "attaching to tmux opens its window as a tab" is "$(count tabs)" $((tabs_before + 1))
    check "nor does the tmux server, which outlives the window" none_hold_marker "$(tm display-message -p '#{pid}')"
    x type "echo typed-into-tmux" key Return sleep 0.8
    check "typing reaches the tmux pane" sh -c "tmux -S '$work/tmux.sock' capture-pane -p -t %0 | grep -q typed-into-tmux"
    check "and its output is shown" screen_has "typed-into-tmux"
    x key alt+shift+plus sleep 1.5
    check "a split is made by tmux" is "$(tm list-panes -a | wc -l)" 2
    x type "echo in-the-new-pane" key Return sleep 0.8
    check "the keyboard follows tmux to the new pane" sh -c "tmux -S '$work/tmux.sock' capture-pane -p -t %1 | grep -q in-the-new-pane"
    # The divider between the two panes is where the left one ends (the window is 900 pixels wide).
    left=$(tm list-panes -F '#{pane_width}' | head -1); whole=$(tm list-windows -F '#{window_width}' | head -1)
    at=$((left * 900 / whole + 4))
    x move $at 300 sleep 0.2 down 1 sleep 0.2 move $((at - 60)) 300 sleep 0.1 move $((at - 150)) 300 sleep 0.3 up 1 sleep 1.5
    check "dragging the divider resizes the panes in tmux" sh -c "[ \$(tmux -S '$work/tmux.sock' list-panes -F '#{pane_width}' | head -1) -lt $((left - 5)) ]"
    shot tmux
    # Flow control: tmux pauses a pane this client has fallen behind on. Paused from outside here.
    client=$(tm list-clients -F '#{client_name} #{client_control_mode}' | awk '$2 == 1 { print $1 }' | head -1)
    tm refresh-client -t "$client" -A "$(tm display -p -t "$client" '#{pane_id}'):pause"; sleep 0.3
    x type "echo after-a-pause" key Return sleep 1.2
    check "a pane tmux paused is resumed and shows output again" screen_has "after-a-pause"
    tm new-window -d; sleep 1.5
    check "a window made elsewhere appears as a tab" is "$(count tabs)" $((tabs_before + 2))
    x key ctrl+shift+w sleep 1.5
    check "closing a pane ends it in tmux" is "$(tm list-panes -a | wc -l)" 2
    x key ctrl+shift+t sleep 1.5
    check "a new tab from a tmux tab is a new tmux window" is "$(tm list-windows | wc -l)/$(count tabs)" "3/$((tabs_before + 3))"
    x type "echo in-the-new-window" key Return sleep 0.8
    check "and the keyboard is in it" sh -c "tmux -S '$work/tmux.sock' capture-pane -p -t \$(tmux -S '$work/tmux.sock' list-panes -a -F '#{pane_id}' | tail -1) | grep -q in-the-new-window"
    tm kill-server; sleep 1.5
    check "the tabs go when the session ends" is "$(count tabs)" "$tabs_before"
    x click 300 200 sleep 0.3

    # `tmux -CC` typed in a pane, behind a second terminal as at the end of `ssh -t` (script
    # stands in for ssh). The pane is the gateway: Escape in it detaches.
    gateway=$(focused_pane)
    x type "script -qfc 'tmux -S $work/tmux.sock -CC new -A -s typed' /dev/null" key Return sleep 4
    check "tmux -CC typed in a pane opens the session as a tab" is "$(count tabs)" $((tabs_before + 1))
    check "and the pane says so instead of showing the protocol" sh -c "'$bin/stctl' capture-pane -t '$gateway' | grep -q 'shown in its own tabs' && ! '$bin/stctl' capture-pane -t '$gateway' | grep -q '%begin'"
    x type "echo typed-via-cc" key Return sleep 1
    check "typing reaches that session" sh -c "tmux -S '$work/tmux.sock' capture-pane -p -t typed | grep -q '^typed-via-cc'"
    # A second session at the same time, from a pane split off beside the first one's.
    x key ctrl+Page_Up sleep 0.6 key alt+shift+minus sleep 1.2
    x type "script -qfc 'tmux -S $work/tmux.sock -CC new -A -s second' /dev/null" key Return sleep 4
    check "a second tmux -CC opens its session as well" is "$(count tabs)/$(tm list-clients | wc -l)" "$((tabs_before + 2))/2"
    # Back in the first tab, the lower pane is the second session's.
    x key ctrl+Page_Up sleep 0.4 key ctrl+Page_Up sleep 0.6 key alt+Down sleep 0.4 key Escape sleep 2.5
    check "Escape in its pane leaves only that session" is "$(count tabs)/$(tm list-clients -F '#{session_name}')" "$((tabs_before + 1))/typed"
    x key ctrl+shift+w sleep 1 key ctrl+Page_Down sleep 0.6
    x key ctrl+Page_Up sleep 0.6 key Escape sleep 2.5
    check "Escape in the pane detaches: the tab goes, the session stays" is "$(count tabs)/$(tm list-clients | wc -l)/$(tm ls | grep -c typed)" "$tabs_before/0/1"
    x type "echo shell-is-back" key Return sleep 0.6
    check "and the pane is the shell's again" screen_has "shell-is-back" "$gateway"
    tm kill-server; sleep 0.5
    # Turned off, `tmux -CC` is left alone, as in a terminal that knows nothing of it.
    settings '"tmuxControlMode": false,'
    sleep 1.5
    notices=$("$bin/stctl" capture-pane -t "$gateway" -l 400 | grep -c 'shown in its own tabs')
    x type "script -qfc 'tmux -S $work/tmux.sock -CC new -A -s off' /dev/null" key Return sleep 3
    check "with tmuxControlMode off, tmux -CC opens no tab" is "$(count tabs)" "$tabs_before"
    check "and the pane does not take it over" is "$("$bin/stctl" capture-pane -t "$gateway" -l 400 | grep -c 'shown in its own tabs')" "$notices"
    tm kill-server; sleep 1
fi

# ---- a GNU screen session opened in a tab (screen's sockets are in a directory of this run's own) ----
if command -v screen >/dev/null; then
    # It keeps printing: screen starts a detached session 24 rows high and, attached to a
    # shorter terminal, drops its top lines, so a line printed once might not be there.
    SCREENDIR="$work/screens" screen -dmS smokescreen sh -c 'i=0; while [ $i -lt 600 ]; do echo in-the-screen; sleep 0.5; i=$((i+1)); done'
    sleep 0.5
    tabs_before=$(count tabs)
    x key ctrl+shift+p sleep 0.5 type "attach to screen" sleep 0.4 key Return sleep 2
    check "Attach to screen opens the session in a new tab" is "$(count tabs)" $((tabs_before + 1))
    check "showing what it shows" screen_has "in-the-screen"
    x key ctrl+shift+w sleep 1
    SCREENDIR="$work/screens" screen -S smokescreen -X quit 2>/dev/null
fi

# ---- SSH hosts as profiles (with the stand-in for ssh; the hosts are read with the settings) ----
mkdir -p "$home/.ssh/conf.d"
cat > "$home/.ssh/config" <<'CONF'
# a fixture: these machines do not exist
Include conf.d/*.conf
Host smokebox
    HostName 192.0.2.1
Host *.example.org !bastion.example.org
    User nobody
Host ownbox
    ControlPath ~/.ssh/cm-%C
CONF
printf 'Host included\n' > "$home/.ssh/conf.d/10-more.conf"
# What another program adds (a fragment), read with the settings.
mkdir -p "$home/.local/share/smarterterm/fragments/smoketool"
cat > "$home/.local/share/smarterterm/fragments/smoketool/it.json" <<'JSON'
{ "profiles": [ { "name": "Smoke Tool", "commandline": "/bin/sh -c 'echo from-the-fragment; exec sh'" } ],
  "actions": [ { "command": { "action": "sendInput", "input": "echo fragment-typed\r" }, "name": "Fragment says", "keys": "ctrl+alt+g" } ] }
JSON
settings '' ', { "name": "Hand box", "commandline": "ssh -p 2222 me@handbox" }, { "name": "Mux box", "commandline": "ssh me@muxbox", "tmuxSession": "work" }, { "name": "Kept box", "commandline": "ssh me@keptbox", "hostSessions": true }, { "name": "Arm box", "commandline": "ssh me@armbox", "hostSessions": true }, { "name": "Odd box", "commandline": "ssh me@oddbox", "hostSessions": true }'
sleep 1.5
tabs_before=$(count tabs)
st list-profiles > "$work/profiles"
check "hosts named in ~/.ssh/config are offered as profiles, patterns are not (ssh)" \
    sh -c "grep -q 'SSH - smokebox' '$work/profiles' && grep -q 'SSH - included' '$work/profiles' && grep -q 'SSH - ownbox' '$work/profiles' && ! grep -q example.org '$work/profiles'"
check "what another program adds is offered after the user's own profiles and before the hosts (fragment)" \
    awk '/Odd box/ { own = NR } /Smoke Tool/ { added = NR } /SSH - / { if (!host) host = NR } END { exit !(own && own < added && added < host) }' "$work/profiles"
palette "fragment says"
check "its action is in the command palette" is "$(lines_of "$(focused_pane)" fragment-typed)" 1
x key ctrl+shift+p sleep 0.5 type "ssh - smokebox" sleep 0.4 key Return sleep 1.5
check "a host chosen in the palette opens in a new tab" is "$(count tabs)" $((tabs_before + 1))
sharing="<-o><ControlMaster=auto><-o><ControlPath=$runtime/smarterterm/ssh/%C><-o><ControlPersist=30>"
check "ssh is told to share one connection per host" is "$(sed -n 1p "$work/ssh.log")" "$sharing<smokebox>"
check "through a directory only the user can enter" is "$(stat -c %a "$runtime/smarterterm/ssh")" 700
check "the host's tab is named by the host" sh -c "'$bin/stctl' --json list-tabs | grep -q '\"title\": *\"smokebox\"'"
x type "echo on-the-host" key Return sleep 0.5
check "typing reaches the program ssh runs" screen_has "on-the-host"
panes_before=$(count panes)
x key alt+shift+plus sleep 1.2
check "a split from a host's pane opens on the same host, with the same options" is "$(count panes)/$(sed -n 2p "$work/ssh.log")" "$((panes_before + 1))/$sharing<smokebox>"
# The shell there says where it is, as a shell on another machine does (OSC 7 with its name).
printf '\033]7;file://smokebox/srv/smoke%%20dir\007' > "$work/osc7"
x type "cat $work/osc7" key Return sleep 0.5 key ctrl+shift+t sleep 1.5
check "a new tab from a host's pane is on that host, in the folder its shell reported" \
    is "$(count tabs)/$(sed -n 3p "$work/ssh.log")" "$((tabs_before + 2))/$sharing<-t><smokebox><cd '/srv/smoke dir'; exec \"\$SHELL\" -l>"
check "and it is a pane of the host's profile" is "$(st --json list-panes | python3 -I -c "import sys,json; print([p['profile'] for p in json.load(sys.stdin)['panes'] if p['session_id']=='$(focused_pane)'][0])")" "SSH - smokebox"
st new-tab -p "SSH - ownbox" >/dev/null; sleep 1.5
check "a host with its own ControlPath in the configuration gets no options of ours" is "$(sed -n 4p "$work/ssh.log")" "<ownbox>"
# stctl's split beside a host's pane stays on the host, unless it names a profile.
own=$(focused_pane)
st split-pane -t "$own" >/dev/null; sleep 1.2
by_ctl=$(focused_pane)
check "stctl split-pane beside a host's pane opens on that host" is "$(sed -n 5p "$work/ssh.log")/$(profile_of "$by_ctl")" "<ownbox>/SSH - ownbox"
st split-pane -t "$own" -p Bash >/dev/null; sleep 1.2
check "and the profile it names, when it names one" is "$(wc -l < "$work/ssh.log")/$(profile_of "$(focused_pane)")" "5/Bash"
st kill-pane -t "$(focused_pane)" >/dev/null; st kill-pane -t "$by_ctl" >/dev/null; sleep 0.8
# A profile whose own command line is ssh to a host is a host too, with the options it gives.
panes_before_hand=$(pane_ids)
st new-tab -p "Hand box" >/dev/null; sleep 1.5
check "a profile written by hand as ssh to a host shares one connection too" is "$(sed -n 6p "$work/ssh.log")" "$sharing<-p><2222><me@handbox>"
x key alt+shift+plus sleep 1.2
check "and a split from its pane opens there, with the options it was given" is "$(sed -n 7p "$work/ssh.log")" "$sharing<-p><2222><me@handbox>"
ssh_runs=7
if command -v tmux >/dev/null; then
    # The session on the host: tmux there, as a control-mode client at the end of ssh -t.
    rt() { tmux -S "$work/remote.sock" "$@"; }
    tabs_now=$(count tabs)
    x key ctrl+shift+p sleep 0.5 type "attach to tmux on this host" sleep 0.4 key Return sleep 4
    check "Attach to tmux on this host runs tmux there, over the host's connection" \
        is "$(sed -n 8p "$work/ssh.log")" "$sharing<-p><2222><-t><me@handbox><tmux -CC new-session -A -s smarterterm>"
    check "and its session is a tab; the tab that held the connection has gone out of view" is "$(count tabs)/$(rt list-clients | wc -l)" "$((tabs_now + 1))/1"
    x type "echo on-remote-tmux" key Return sleep 1
    check "typing reaches the session on the host" sh -c "tmux -S '$work/remote.sock' capture-pane -p -t smarterterm | grep -q '^on-remote-tmux'"
    # Asked for again from a pane on the host, the session already shown is gone to.
    x key ctrl+Page_Up sleep 0.6
    x key ctrl+shift+p sleep 0.5 type "attach to tmux on this host" sleep 0.4 key Return sleep 1.5
    check "a session already shown is not attached to twice" is "$(count tabs)/$(wc -l < "$work/ssh.log")/$(rt list-clients | wc -l)" "$((tabs_now + 1))/8/1"
    # The connection breaks: the client there dies without a word. The session stays on the host.
    kill -9 "$(rt list-clients -F '#{client_pid}')"; sleep 2.5
    check "when the connection breaks, the session's tab goes and the session stays on the host" \
        is "$(count tabs)/$(rt list-clients | wc -l)/$(rt ls | grep -c '^smarterterm:')" "$tabs_now/0/1"
    check "and the window says so, with a way back" sh -c "grep -F 'The connection to me@handbox was lost' '$work/events.jsonl' | grep -q 'Attach Again'"
    x key ctrl+shift+p sleep 0.5 type "attach to tmux on this host" sleep 0.4 key Return sleep 4
    check "attaching again runs tmux there once more and brings the session's tab back" \
        is "$(count tabs)/$(wc -l < "$work/ssh.log")/$(rt list-clients | wc -l)" "$((tabs_now + 1))/9/1"
    check "with what it showed" screen_has "on-remote-tmux"
    # Left on purpose (the session's tab is closed): it runs on there, and that is no news.
    toasts=$(grep -c '"toast"' "$work/events.jsonl")
    x key ctrl+shift+p sleep 0.5 type "close tab" sleep 0.4 key Return sleep 4.5
    check "closing the session's tab leaves it running on the host, and nothing is said" \
        is "$(count tabs)/$(rt list-clients | wc -l)/$(rt ls | grep -c '^smarterterm:')/$(grep -c '"toast"' "$work/events.jsonl")" "$tabs_now/0/1/$toasts"
    rt kill-server; sleep 2
    # A profile told to open in its tmux session ("tmuxSession") does so from the start.
    port=$((21000 + n)); echo "$port" > "$work/ssh-port"
    x key ctrl+shift+p sleep 0.5 type "mux box" sleep 0.4 key Return sleep 4
    check "a profile with tmuxSession opens in that session on its host, on a connection that notices silence" \
        is "$(sed -n 10p "$work/ssh.log")/$(count tabs)/$(rt list-clients | wc -l)" \
        "$sharing<-o><ServerAliveInterval=15><-o><ServerAliveCountMax=4><-t><me@muxbox><tmux -CC new-session -A -s work>/$((tabs_now + 1))/1"
    x key ctrl+shift+p sleep 0.5 type "mux box" sleep 0.4 key Return sleep 2
    check "chosen again, it is one more window of the session, over the same connection" \
        is "$(count tabs)/$(wc -l < "$work/ssh.log")/$(rt list-windows -t work | wc -l)" "$((tabs_now + 2))/10/2"
    x type "echo back-by-itself" key Return sleep 16
    # The connection breaks while nothing answers at the host's address: it is looked for.
    kill -9 "$(rt list-clients -F '#{client_pid}')"; sleep 2.5
    check "its lost connection is said, with the promise to come back" \
        sh -c "[ $(count tabs) = $tabs_now ] && grep -F 'The connection to me@muxbox was lost' '$work/events.jsonl' | grep -q 'shown again when me@muxbox answers'"
    sleep 3
    check "while the host does not answer, nothing is attached to" is "$(count tabs)/$(wc -l < "$work/ssh.log")" "$tabs_now/10"
    python3 -I -c "
import socket, time
s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind(('127.0.0.1', $port)); s.listen(4); time.sleep(40)" &
    listener=$!
    for _ in $(seq 40); do [ "$(wc -l < "$work/ssh.log")" = 11 ] && break; sleep 0.5; done
    sleep 4
    kill "$listener" 2>/dev/null
    check "once the host answers, the session is attached to again by itself, with its windows" \
        is "$(count tabs)/$(wc -l < "$work/ssh.log")/$(rt list-clients | wc -l)" "$((tabs_now + 2))/11/1"
    check "and with what it showed" screen_has "back-by-itself"
    x key ctrl+shift+p sleep 0.5 type "close tab" sleep 0.4 key Return sleep 4.5
    check "closing a tab of it leaves the session, which runs on" is "$(count tabs)/$(rt ls | grep -c '^work:')" "$tabs_now/1"
    rt kill-server; sleep 2
    ssh_runs=11
fi
# What was opened for "Hand box" is closed by name, wherever the keyboard is by now.
for pane in $(pane_ids); do
    case " $panes_before_hand " in *" $pane "*) ;; *) st kill-pane -t "$pane" >/dev/null 2>&1 ;; esac
done
sleep 1
st focus-pane -t "$own" >/dev/null; sleep 0.6
# The four panes on "hosts" are closed from the keyboard, the last tab first.
x key ctrl+shift+w sleep 0.8 key ctrl+shift+w sleep 0.8 key ctrl+shift+w sleep 0.8 key ctrl+shift+w sleep 0.8
check "closing them leaves the tabs there were" is "$(count tabs)/$(wc -l < "$work/ssh.log")" "$tabs_before/$ssh_runs"
# Shells kept on a host by smarterterm's own helper ("hostSessions"), for hosts without tmux.
tabs_now=$(count tabs)
x key ctrl+shift+p sleep 0.5 type "kept box" sleep 0.4 key Return sleep 1
check "a host that lacks the session helper is said to, and nothing is copied there unasked" \
    eventually sh -c "grep -F 'me@keptbox has no session helper' '$work/events.jsonl' | grep -q 'Install It' && [ ! -e '$work/rh/.local/share/smarterterm' ] && [ $(count tabs) = $tabs_now ]"
st press-button "has no session helper" >/dev/null; sleep 5
check "Install It copies the helper to the host, and a shell it keeps there opens in a tab" \
    is "$(count tabs)/$(ls "$work/rh/.local/share/smarterterm" 2>/dev/null | grep -c '^sthost-[0-9a-f]*$')/$(kept list | wc -l)" "$((tabs_now + 1))/1/1"
x type "echo kept-on-the-host" key Return sleep 0.6
check "typing reaches the shell there" screen_has "kept-on-the-host"
check "which runs under the helper there" sh -c "HOME='$work/rh' SMARTERTERM_SESSIONS_DIR='$work/rs' '$bin/sthost' on-host list | grep -q 'attached.*bash'"
x key ctrl+shift+p sleep 0.5 type "kept box" sleep 0.4 key Return sleep 3
check "the profile chosen again starts one more kept shell" is "$(count tabs)/$(kept list | wc -l)" "$((tabs_now + 2))/2"
panes_kept=$(count panes)
x key alt+shift+plus sleep 2.5
check "and so does a split beside one" is "$(count panes)/$(kept list | wc -l)" "$((panes_kept + 1))/3"
# The connection breaks: what carried the sessions dies without a word. They stay on the host.
toasts=$(grep -c '"toast"' "$work/events.jsonl")
for pid in $(ps -eo pid=,args= | awk -v dir="$work/rh/" 'index($0, dir) && /on-host attach/ { print $1 }'); do kill -9 "$pid"; done
sleep 2.5
check "when the connection breaks, the tabs go and the shells stay on the host, which is said once" \
    is "$(count tabs)/$(kept list | grep -c detached)/$(($(grep -c '"toast"' "$work/events.jsonl") - toasts))" "$tabs_now/3/1"
check "with a way back, and the promise to come back when the host answers" \
    sh -c "grep -F 'The connection to me@keptbox was lost. Its 3 sessions keep running there, and shown again when me@keptbox answers.' '$work/events.jsonl' | grep -q 'Attach Again'"
st press-button "The connection to me@keptbox was lost" >/dev/null; sleep 5
check "Attach Again shows each kept shell in a tab, as it is" sh -c "[ $(count tabs) = $((tabs_now + 3)) ] && [ $(kept list | grep -c attached) = 3 ]"
check "with what it showed" some_pane_has "kept-on-the-host"
x key ctrl+shift+w sleep 1.5
check "closing a kept shell's pane ends it on the host" is "$(count tabs)/$(kept list | wc -l)" "$((tabs_now + 2))/2"
x key ctrl+shift+w sleep 1.2 key ctrl+shift+w sleep 1.5
check "and so the others" is "$(count tabs)/$(kept list | wc -l)" "$tabs_now/0"
# Hosts that are another kind of machine: the helper built for the kind is the one copied.
x key ctrl+shift+p sleep 0.5 type "arm box" sleep 0.4 key Return sleep 3
st press-button "me@armbox has no session helper" >/dev/null; sleep 5
check "a host of another kind gets the helper built for its kind, and a shell it keeps there opens in a tab" \
    sh -c "[ $(count tabs) = $((tabs_now + 1)) ] && cmp -s '$work/hosts/sthost-linux-smokearch' '$work/rh-arm/.local/share/smarterterm/'sthost-*"
x key ctrl+shift+w sleep 1.5
x key ctrl+shift+p sleep 0.5 type "odd box" sleep 0.4 key Return sleep 3
st press-button "me@oddbox has no session helper" >/dev/null; sleep 3
check "a host of a kind there is no helper for is told so, and nothing is copied there" \
    sh -c "grep -qF 'me@oddbox is a kind of machine (Plan9 mips) this smarterterm has no session helper for' '$work/events.jsonl' && [ ! -e '$work/rh-odd/.local/share/smarterterm' ] && [ $(count tabs) = $tabs_now ]"
settings '"disabledProfileSources": ["Windows.Terminal.SSH"],'
sleep 1.5
check "disabledProfileSources turns the SSH profiles off" sh -c "'$bin/stctl' list-profiles > '$work/profiles' && grep -q Bash '$work/profiles' && ! grep -q 'SSH - ' '$work/profiles'"
rm -rf "$home/.ssh" "$home/.local/share/smarterterm/fragments"
settings
sleep 1.5

# ---- a tab kept running in the background: closed, it goes to the sidebar, and comes back ----
tabs_before=$(count tabs)
x type "KEEPVAR=still-here" key Return sleep 0.3
x key ctrl+shift+p sleep 0.5 type "keep this tab" sleep 0.4 key Return sleep 1
x key ctrl+shift+t sleep 1 key ctrl+Page_Up sleep 0.5 key ctrl+shift+p sleep 0.5 type "close tab" sleep 0.4 key Return sleep 1
check "a kept tab that is closed leaves the window" is "$(count tabs)" "$tabs_before"
check "and is put aside, not ended" events_have '"tab_kept"'
x key ctrl+shift+s sleep 1.5 click 60 480 sleep 1.5
check "the sidebar brings it back" is "$(count tabs)" $((tabs_before + 1))
x key ctrl+shift+s sleep 0.5 type "echo got-\$KEEPVAR" key Return sleep 0.5
check "with the same shell running in it" screen_has "got-still-here"
# The last window asks before the tabs kept aside end with it.
x key ctrl+shift+p sleep 0.5 type "close tab" sleep 0.4 key Return sleep 1
x key alt+F4 sleep 1.5 key Escape sleep 1
check "the last window asks before closing while a tab is kept aside" sh -c "kill -0 $app"
x key ctrl+shift+p sleep 0.5 type "close background tabs" sleep 0.4 key Return sleep 1
check "Close background tabs ends it" events_have '"Terminal.CloseBackgroundTabs"'

# ---- the layout comes back ----
settings '"firstWindowPreference": "persistedWindowLayout",'
sleep 1.5
x type "printf '\\033[31mshown-before-closing\\033[0m\\n'" key Return sleep 0.3
x type "cd /tmp" key Return sleep 0.3 key alt+shift+minus sleep 1.2
before="$(count tabs)/$(shell_panes)"
kill "$listener" 2>/dev/null; listener=
x key alt+F4 sleep 2
check "Alt+F4 closes the window and the app ends" sh -c "! kill -0 $app 2>/dev/null"
check "no agent helper is left behind" sh -c "! pgrep -f 'wta --(master|connect-master) smarterterm-$app' >/dev/null"
launch
check "the next window has the same tabs and panes" is "$(count tabs)/$(shell_panes)" "$before"
check "and a pane is in the directory it was left in" sh -c "'$bin/stctl' --json list-panes | grep -q '\"cwd\": *\"/tmp\"'"
check "what the panes showed is back, under a line that says so" sh -c "for p in $(pane_ids); do '$bin/stctl' capture-pane -t \$p -l 400; done | grep -A400 '^shown-before-closing' | grep -q 'restored: what this pane showed'"
check "and the new shell's prompt comes after it" sh -c "for p in $(pane_ids); do '$bin/stctl' capture-pane -t \$p -l 400; done | grep -A8 'restored: what this pane showed' | grep -q '^smoke\\$'"
check "the kept text is the user's alone to read" is "$(stat -c %a "$home/.local/state/smarterterm/scrollback" "$home/.local/state/smarterterm/scrollback/pane-1" | tr '\n' ' ')" "700 600 "

# ---- a model on this machine: smarterterm's own agent (stlocal), with a stand-in for Ollama ----
# (In this run of the app no agent helper has started yet, so the agent chosen here is the one used.)
echo marker-content > "$work/marker.txt"
python3 -I "$repo/tools/fake-ollama.py" "$ollama_port" "$work/ollama.log" "$work" & fake_ollama=$!
cat > "$home/.config/smarterterm/settings.json" <<JSON
{ "defaultProfile": "Bash", "acpAgent": "ollama", "acpModel": "smoke-model",
  "profiles": { "list": [ { "name": "Python", "hidden": true }, { "name": "IPython", "hidden": true } ] } }
JSON
sleep 1.5
x key ctrl+shift+period sleep 4 type "print a number" key Return sleep 4
check "the local model's command is offered in the agent pane (stlocal)" screen_has "echo local-\$((6*7))" "$(pane_id agent)"
check "the model was offered the agent helper's tools" grep -q '"run_command_in_current_shell"' "$work/ollama.log"
x key Return sleep 1.5
check "and chosen, it runs in the shell" screen_has "local-42" "$(focused_pane)"
# stlocal's own tools: a file is read freely; a command waits for the permission card. (The keyboard
# went to the shell with the command; Ctrl+Shift+. twice hides the pane and brings it back to it.)
x key ctrl+shift+period sleep 0.5 key ctrl+shift+period sleep 1 type "look around" key Return sleep 3
check "the local model reads a file with its own tool" sh -c "tail -1 '$work/ollama.log' | grep -q marker-content"
check "a command it wants to run waits for the permission card" sh -c "for i in \$(seq 16); do '$bin/stctl' capture-pane -t '$(pane_id agent)' | grep -q 'Y/N to answer' && break; sleep 0.5; done; '$bin/stctl' capture-pane -t '$(pane_id agent)' | grep -q 'echo ran > ' && [ ! -e '$work/ran.txt' ]"
x type "y" sleep 2.5
check "allowed there, it runs and its output goes back to the model" sh -c "[ -e '$work/ran.txt' ] && tail -1 '$work/ollama.log' | grep -q ran-it"
check "and the model's answer is shown" screen_has "It printed ran-it." "$(pane_id agent)"
# Its conversations are kept, listed (Ctrl+Shift+/), and after a restart resumed in a new tab.
check "the local model's conversation is kept, titled by its first words" sh -c "grep -l '\"title\":\"print a number\"' '$home/.local/state/smarterterm/stlocal/sessions/'*.json"
kill "$listener" 2>/dev/null; listener=
x key alt+F4 sleep 2
launch
tabs_before=$(count tabs)
x key ctrl+shift+period sleep 8 key ctrl+shift+slash sleep 3
check "after a restart the agent's session list still shows it" screen_has "print a number" "$(pane_id agent)"
x key Down sleep 0.3 key Return sleep 6
check "chosen there, it opens in a new tab" is "$(count tabs)" $((tabs_before + 1))
check "with the conversation shown again" screen_has "It printed ran-it." "$(pane_id agent 1)"
x type "say hello" key Return sleep 3
check "and the model carries on from it" screen_has "Hello again" "$(pane_id agent 1)"
x key ctrl+shift+period sleep 0.5
# The settings window offers the models Ollama has (its Model row, found with the window's own
# search: a click on the result goes to the row and gives it the keyboard, wherever it scrolls to).
x mark key ctrl+comma settle
check "the settings window asks Ollama for its models" eventually grep -qF '"/api/tags"' "$work/ollama.log"
sleep 0.5   # for its answer to fill the row
x key ctrl+f sleep 0.3 mark type "model" settle mark click 450 132 settle mark key space settle 3 key Down sleep 0.3 key Return
check "and one chosen there is written to the file" eventually grep -qF '"acpModel": "other-model"' "$home/.config/smarterterm/settings.json"
x mark key Escape settle

# ---- programs that outlive the window (experimental) ----
settings '"keepSessionsRunning": true,'
sleep 1.5
x key ctrl+shift+t sleep 2.0 type "MARK=kept; echo hosted-pane" key Return sleep 0.6
check "with sessions kept running, a new pane runs under a session host" sh -c "'$bin/sthost' list | grep -q attached"
check "nor does the session host" none_hold_marker $(pgrep -f "^$bin/sthost --id")
# An image in the hosted pane, to see it again after the window is gone (a pure colour no scheme has).
convert -size 60x60 xc:lime "$work/lime.png"
printf '#!/bin/sh\nprintf "\\033]1337;File=inline=1:%%s\\007\\n" "$(base64 -w0 %s)"\n' "$work/lime.png" > "$work/lime.sh"
chmod +x "$work/lime.sh"
x type "$work/lime.sh" key Return sleep 0.8
x key alt+F4 sleep 2.5
check "closing the window leaves its program running" sh -c "'$bin/sthost' list | grep -q detached"
launch
x type "echo mark-is-\$MARK" key Return sleep 0.8
check "the next window is attached to the same shell" screen_has "mark-is-kept"
check "and shows what it had printed" screen_has "hosted-pane"
DISPLAY=":$n" import -window root -crop 900x560+0+0 +repage "$shots/hosted-image.png" 2>/dev/null
check "and the image it showed" sh -c "[ \$(convert '$shots/hosted-image.png' -depth 8 txt:- | grep -c '(0,255,0)') -gt 1000 ]"
attached() { "$bin/sthost" list | grep -c attached; }
before=$(attached)
x key ctrl+shift+w sleep 1.5
check "closing the pane ends its program" is "$(attached)" $((before - 1))
# Another client takes a session over (built with `cargo build -p st-session --example take`).
if [ -x "$repo/target/${PROFILE:-debug}/examples/take" ]; then
    x key ctrl+shift+t sleep 2.0
    taken=$(focused_pane)
    "$repo/target/${PROFILE:-debug}/examples/take" "$taken" 1 >/dev/null; sleep 0.8
    check "a pane whose session another window took says so and stays" sh -c "'$bin/stctl' capture-pane | grep -q 'shown in another window' && '$bin/sthost' list | grep '$taken' | grep -q detached"
    x key Return sleep 1
fi
# A session no window shows is listed in the sidebar, and opens in a new tab from there.
XDG_RUNTIME_DIR="$runtime" setsid "$bin/sthost" --id bgtest -- /bin/sh -c 'printf "\033]0;background job\007"; sleep 300' </dev/null >/dev/null 2>&1 &
sleep 1
tabs_before=$(count tabs)
x key ctrl+shift+s sleep 1.5 click 60 486 sleep 1.5
check "a background session is listed in the sidebar and opens in a new tab" is "$(count tabs)" $((tabs_before + 1))
check "attached to that session" sh -c "XDG_RUNTIME_DIR='$runtime' '$bin/sthost' list | grep bgtest | grep -q attached"
x key ctrl+shift+s sleep 0.5 key ctrl+shift+w sleep 1
if command -v tmux >/dev/null; then
    # `tmux -CC` in a pane a session host keeps: found in the output the host relays.
    tabs_before=$(count tabs)
    x type "script -qfc 'tmux -S $work/tmux.sock -CC new -A -s hosted' /dev/null" key Return sleep 4
    check "tmux -CC in a hosted pane opens the session as a tab" is "$(count tabs)" $((tabs_before + 1))
    x key ctrl+Page_Up sleep 0.6 key Escape sleep 2.5
    check "and Escape in that pane detaches it" is "$(count tabs)/$(tmux -S "$work/tmux.sock" list-clients | wc -l)" "$tabs_before/0"
    tmux -S "$work/tmux.sock" kill-server 2>/dev/null; sleep 0.5
fi

# ---- the quake window: a terminal across the top of the screen, shown and hidden by one command ----
check "stctl quake opens the quake window" is "$(st quake)" opened
sleep 2.5
check "across the screen and half as high, in front, beside the window there was" is "$(windows)" "2 True True across"
x type "echo in-the-quake-window" key Return sleep 0.6
check "typing goes to it" screen_has "in-the-quake-window"
check "asked again while it is in front, it hides" is "$(st quake)" hidden
sleep 1
check "and its window is out of view, not closed" is "$(windows | cut -d' ' -f1-2)" "2 False"
check "asked once more, it comes back" is "$(st quake)" shown
sleep 1.5
check "with what it showed" sh -c "'$bin/stctl' capture-pane -l 50 | grep -q '^in-the-quake-window'"
x key ctrl+shift+w sleep 1.2
check "closing its last pane closes it" is "$(windows)" "1"
# Its height is a setting, and so is going out of view when another window gets the keyboard
# (which `x focus` gives it, as a window manager would on a click: this display has none).
settings '"quakeHeightPercent": 25, "quakeHideOnFocusLoss": true,'
sleep 1.5
quake_is() { st --json list-windows | python3 -I -c "import sys,json; d=json.load(sys.stdin); d=d['windows'] if isinstance(d,dict) else d; q=[w for w in d if w.get('is_quake')][0]; print(q['is_visible'], 185 <= q['height'] <= 200)"; }
st quake >/dev/null; sleep 2.5
x move 300 100 sleep 0.8
check "quakeHeightPercent sets how much of the screen the quake window takes" is "$(quake_is)" "True True"
x focus 300 450 sleep 1
check "with quakeHideOnFocusLoss it goes out of view when another window gets the keyboard" is "$(quake_is | cut -d' ' -f1)" False
check "and comes back when asked for" is "$(st quake)" shown
sleep 1
x move 300 100 sleep 0.8 key ctrl+shift+w sleep 1.2 move 300 300 sleep 0.3
check "closed, it is gone" is "$(windows)" "1"
settings
sleep 1.5

# ---- a colour of a scheme chosen in the settings window (last: GTK's own chooser, there being no
# portal here, leaves the display's keyboard focus on a stray window when it closes) ----
settings
sleep 1.5
x mark key ctrl+comma settle mark click 510 52 settle mark click 474 222 settle mark key Return settle
# The chooser opens at the top left: its first yellow, then Select.
x mark click 680 465 settle click 138 25 sleep 0.3 click 440 287
check "a colour chosen for a scheme is written to it" eventually grep -qF '"foreground": "#f9f06b"' "$home/.config/smarterterm/settings.json"

# ---- how a window opens: its size in cells and its mode (asked through stctl only: the
# colour chooser above has left the display's keyboard focus astray) ----
kill "$app" 2>/dev/null; sleep 1; kill -9 "$app" 2>/dev/null
settings '"launchMode": "focus", "initialCols": 100, "initialRows": 30,'
launch
check "a window opens at the size asked for in cells (initialCols, initialRows)" \
    is "$(st --json list-panes | python3 -I -c "import sys,json; p=json.load(sys.stdin)['panes'][0]; print(p['columns'], p['rows'])")" "100 30"
check "and in the mode asked for (launchMode)" \
    is "$(st --json list-windows | python3 -I -c "import sys,json; d=json.load(sys.stdin); d=d['windows'] if isinstance(d,dict) else d; print(d[0]['focus_mode'])")" True
# What the first window opens with, written as Windows Terminal's command line writes it; and a
# font with a weight, an axis and features, which must still give a terminal that draws text.
kill "$app" 2>/dev/null; sleep 1; kill -9 "$app" 2>/dev/null
settings '"startupActions": "new-tab ; split-pane -H -d /tmp ; new-tab --title logs sleep 60 ; focus-tab -t 0",' \
    ', { "name": "Bash", "font": { "weight": "semi-bold", "axes": { "wght": 600 }, "features": { "liga": 0, "calt": 0 } } }'
launch
check "startupActions opens the tabs and panes it describes, and goes to the tab it names" \
    is "$(st --json list-tabs | python3 -I -c "import sys,json; d=json.load(sys.stdin); d=d['tabs'] if isinstance(d,dict) else d; print([(t['pane_count'], t['is_active']) for t in d], d[1]['title'])")" "[(2, True), (1, False)] logs"
check "with a pane in the directory it was given" sh -c "'$bin/stctl' --json list-panes | grep -q '\"cwd\": *\"/tmp\"'"
x type "echo drawn-in-semi-bold" key Return sleep 0.6
check "a font with a weight, an axis and features draws text as any other" \
    sh -c "'$bin/stctl' capture-pane -l 20 | grep -q '^drawn-in-semi-bold' && '$bin/stctl' screenshot -o '$work/font.png' >/dev/null && [ \$(convert '$work/font.png' -colorspace Gray -threshold 60% -format '%[fx:mean>0.0005]' info:) = 1 ]"

echo
# (dconf: GTK's colour chooser keeps custom colours there, and there is no session bus.)
grep -v "libEGL\|session bus\|dconf" "$work/app.log" | head -5
echo "$passed passed, $failed failed"
[ "$failed" = 0 ]
