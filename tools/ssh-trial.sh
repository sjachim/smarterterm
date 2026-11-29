#!/bin/bash
# A trial of sessions on a host over real OpenSSH: tmux on the host (`tmuxSession`) and our own
# session helper there (`hostSessions`), with the connection lost and found again.
#
# The "host" is this machine: a private sshd on 127.0.0.1, started for the trial as you (not
# root), with keys made for it and a scratch home directory. smarterterm runs on a private X
# display. Nothing of yours is used or changed: no agent, no known_hosts, no key of yours, no
# file under your home; your ~/.ssh/config is read by ssh, as always, and nothing in it is used
# for 127.0.0.1 unless you wrote such an entry. Everything is removed afterwards.
#
# usage: tools/ssh-trial.sh [display-number [port]]        (defaults 98 and 42398)
# env:   KEEP=1 keeps the scratch directory
# needs: sshd (openssh-server installed; it need not be enabled), tmux, Xvfb, python3; build first:
#        cargo build --workspace
# It takes about four minutes: it waits for connections to be noticed as lost.
set -u
repo="$(cd "$(dirname "$0")/.." && pwd)"
bin="$repo/target/${PROFILE:-debug}"
n=${1:-98}; port=${2:-42398}
sshd=$(command -v sshd || echo /usr/sbin/sshd)
for program in smarterterm stctl sthost; do
    [ -x "$bin/$program" ] || { echo "not built: $bin/$program (cargo build --workspace)" >&2; exit 2; }
done
for tool in "$sshd" tmux Xvfb python3 ssh-keygen; do
    command -v "$tool" >/dev/null || { echo "missing: $tool" >&2; exit 2; }
done
# A short path: a Unix socket path holds about 107 bytes, and ssh and tmux both make sockets here.
T=$(mktemp -d /tmp/st-ssh.XXXXXX)
mkdir -p "$T/home" "$T/run" "$T/t" "$T/apphome/.config/smarterterm"; chmod 700 "$T/run" "$T"
ssh-keygen -q -t ed25519 -N '' -f "$T/hostkey"; ssh-keygen -q -t ed25519 -N '' -f "$T/key"
cp "$T/key.pub" "$T/authorized_keys"
printf 'PS1="host$ "\n' > "$T/home/.bashrc"; printf '. ~/.bashrc\n' > "$T/home/.bash_profile"
cat > "$T/sshd_config" <<CONF
Port $port
ListenAddress 127.0.0.1
HostKey $T/hostkey
PidFile $T/sshd.pid
AuthorizedKeysFile $T/authorized_keys
StrictModes no
UsePAM no
PasswordAuthentication no
KbdInteractiveAuthentication no
SetEnv HOME=$T/home TMUX_TMPDIR=$T/t HISTFILE=/dev/null
CONF
# The "host's" kept shells, its tmux, the connections smarterterm shares, and the sshd's listener.
kept() { HOME="$T/home" "$bin/sthost" on-host "$@"; }
rt() { TMUX_TMPDIR="$T/t" tmux "$@"; }
masters() { ps -eo pid=,args= | awk -v dir="$T/run/smarterterm/ssh" 'index($0, dir) && /\[mux\]/ { print $1 }'; }
stop_listening() { kill "$(cat "$T/sshd.pid")" 2>/dev/null; sleep 0.5; }
# Whatever happens, only what this run started is ended, and its scratch directory removed.
cleanup() {
    rt kill-server 2>/dev/null
    for id in $(kept list 2>/dev/null | cut -f1); do kept kill "$id"; done
    kill "${listen:-}" "${app:-}" 2>/dev/null; sleep 0.7
    for pid in $(masters); do kill "$pid"; done
    stop_listening
    # Connections the private sshd still serves are its own children, named by its configuration.
    for pid in $(ps -eo pid=,args= | awk -v conf="$T/sshd_config" 'index($0, conf) { print $1 }'); do kill "$pid" 2>/dev/null; done
    kill "${xvfb:-}" 2>/dev/null; wait 2>/dev/null
    if [ "${KEEP:-0}" = 1 ]; then echo "kept: $T"; else rm -rf "$T"; fi
}
trap cleanup EXIT
start_sshd() { "$sshd" -f "$T/sshd_config" -E "$T/sshd.log"; sleep 0.7; }
start_sshd
opts="-p $port -i $T/key -o IdentitiesOnly=yes -o UserKnownHostsFile=$T/kh -o GlobalKnownHostsFile=/dev/null -o StrictHostKeyChecking=accept-new"
cat > "$T/apphome/.config/smarterterm/settings.json" <<JSON
{ "defaultProfile": "Bash",
  "profiles": { "list": [ { "name": "Python", "hidden": true }, { "name": "IPython", "hidden": true },
    { "name": "Kept real", "commandline": "ssh $opts $USER@127.0.0.1", "hostSessions": true },
    { "name": "Mux real", "commandline": "ssh $opts $USER@127.0.0.1", "tmuxSession": "trial" } ] } }
JSON
( unset WAYLAND_DISPLAY; DISPLAY= exec Xvfb ":$n" -screen 0 1280x800x24 >/dev/null 2>&1 ) & xvfb=$!
sleep 1
x() { DISPLAY=":$n" python3 -I "$repo/tools/xtest.py" "$@"; }
st() { "$bin/stctl" "$@"; }
( unset WAYLAND_DISPLAY ZDOTDIR PYTHONSTARTUP SSH_AUTH_SOCK; cd "$T"
  export DISPLAY=":$n" HOME="$T/apphome" XDG_RUNTIME_DIR="$T/run" XDG_CONFIG_HOME="$T/apphome/.config" XDG_STATE_HOME="$T/apphome/.local/state"
  export DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent/bus GDK_BACKEND=x11 GSK_RENDERER=cairo SHELL=/bin/bash
  export SMARTERTERM_TMUX_SOCKET="$T/tmux.sock" SCREENDIR="$T/screens"
  exec "$bin/smarterterm" > "$T/app.log" 2>&1 ) &
app=$!
sleep 2.5
export SMARTERTERM_SOCKET="$T/run/smarterterm/$app.sock" XDG_RUNTIME_DIR="$T/run"
x click 300 200; sleep 0.3
st listen > "$T/events.jsonl" 2>/dev/null & listen=$!
count() { st --json "list-$1" | python3 -I -c "import sys,json; d=json.load(sys.stdin); print(len(d['$1'] if isinstance(d,dict) else d))"; }
pane_ids() { st --json list-panes | python3 -I -c "import sys,json; print(' '.join(p['session_id'] for p in json.load(sys.stdin)['panes'] if not p['is_agent_pane']))"; }
some_pane_has() { local pane; for pane in $(pane_ids); do st capture-pane -t "$pane" -l 200 | grep -qF -- "$1" && return 0; done; return 1; }
failed=0; passed=0
check() { local name=$1; shift; if "$@" >/dev/null 2>&1; then passed=$((passed+1)); echo "ok    $name"; else failed=$((failed+1)); echo "FAIL  $name"; [ "$1" = is ] && { echo "      found:    $2"; echo "      expected: $3"; }; fi; }
is() { [ "$1" = "$2" ]; }
tabs0=$(count tabs)

echo "== shells kept by our own helper =="
x key ctrl+shift+p sleep 0.5 type "kept real" sleep 0.4 key Return sleep 4
check "the host is said to lack the helper" sh -c "grep -F 'has no session helper' '$T/events.jsonl' | grep -q 'Install It'"
check "nothing was copied yet" sh -c "[ ! -e '$T/home/.local/share/smarterterm' ]"
st press-button "has no session helper" >/dev/null; sleep 7
check "Install It copies the helper and opens a kept shell" is "$(count tabs)/$(ls "$T/home/.local/share/smarterterm" 2>/dev/null | grep -c '^sthost-')/$(kept list | wc -l)" "$((tabs0+1))/1/1"
check "its sockets are under the host's home" sh -c "ls '$T/home/.local/state/smarterterm/sessions/' | grep -q '\.sock$'"
x type "echo kept-over-real-ssh; echo \$HOME" key Return sleep 1
check "typing reaches the shell on the host" some_pane_has "kept-over-real-ssh"
check "which is a shell of the host (its home)" some_pane_has "$T/home"
x key alt+shift+plus sleep 3
check "a split is one more kept shell" is "$(count panes)/$(kept list | wc -l)" "$((tabs0+2))/2"
x type "seq 1 3000 | tail -2" key Return sleep 1.5
check "output of some length comes through" some_pane_has "3000"
check "one connection carries them" is "$(masters | wc -l)" 1
echo "-- the connection is lost while the host still answers --"
kill -9 $(masters); sleep 3
check "the window says the connection was lost and the shells stay" grep -qF 'Its 2 sessions keep running there, and shown again when' "$T/events.jsonl"
sleep 9
check "and since the host answers, they come back by themselves" is "$(count tabs)/$(kept list | grep -c attached)" "$((tabs0+2))/2"
check "with what they showed" some_pane_has "kept-over-real-ssh"
echo "-- the connection is lost and the host is silent for a while --"
stop_listening
kill -9 $(masters); sleep 12
check "while the host is silent nothing comes back" is "$(count tabs)/$(kept list | grep -c detached)" "$tabs0/2"
start_sshd; sleep 33
check "once it answers again, the kept shells are back by themselves" is "$(count tabs)/$(kept list | grep -c attached)" "$((tabs0+2))/2"
x key ctrl+shift+w sleep 1.5 key ctrl+shift+w sleep 1.5
check "closing their panes ends them on the host" is "$(count tabs)/$(kept list | wc -l)" "$tabs0/0"

echo "== a profile that opens in its tmux session =="
x key ctrl+shift+p sleep 0.5 type "mux real" sleep 0.4 key Return sleep 5
check "the profile opens the session, its connection out of view" is "$(count tabs)/$(rt list-clients | wc -l)/$(rt ls | grep -c '^trial:')" "$((tabs0+1))/1/1"
x type "echo mux-over-real-ssh" key Return sleep 1
x key ctrl+shift+p sleep 0.5 type "mux real" sleep 0.4 key Return sleep 2.5
check "chosen again it is one more window of it" is "$(count tabs)/$(rt list-windows -t trial | wc -l)" "$((tabs0+2))/2"
sleep 18
stop_listening
kill -9 $(masters); sleep 12
check "connection lost and host silent: tabs gone, session stays" is "$(count tabs)/$(rt list-clients | wc -l)/$(rt ls | grep -c '^trial:')" "$tabs0/0/1"
check "said with the promise to come back" grep -qF "is shown again when $USER@127.0.0.1 answers" "$T/events.jsonl"
start_sshd; sleep 36
check "once the host answers, the session is back by itself with both windows" is "$(count tabs)/$(rt list-clients | wc -l)" "$((tabs0+2))/1"
check "with what it showed" some_pane_has "mux-over-real-ssh"
x key ctrl+shift+p sleep 0.5 type "close tab" sleep 0.4 key Return sleep 4.5
check "closing a tab leaves the session and nothing is attached again" is "$(count tabs)/$(rt ls | grep -c '^trial:')/$(rt list-clients | wc -l)" "$tabs0/1/0"
sleep 6
check "and it stays left" is "$(count tabs)" "$tabs0"

echo; echo "$passed passed, $failed failed"
grep -v "libEGL\|session bus\|dconf" "$T/app.log" | tail -15
[ "$failed" = 0 ]
