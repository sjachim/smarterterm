# tmux control mode: what was learned writing `st-tmux`

Date: 2026-11-24. tmux 3.6a (`/home/linuxbrew/.linuxbrew/bin/tmux`), Ubuntu 24.04.

`crates/st-tmux` is the protocol and session layer for showing a tmux session as native tabs and
splits (section 8.2 of `initial-research.md`). This note records how tmux actually behaves, where
that differs from what its wiki page [Control Mode](https://github.com/tmux/tmux/wiki/Control-Mode)
leads one to expect, and what the user interface built on the crate will have to do.

Everything below was observed on a private tmux server (`tmux -S <socket in a scratch directory>
-f /dev/null`, scratch `HOME`) unless it says otherwise. Most of it is pinned by a test in
`crates/st-tmux`; the test's name is given where it is.

## 1. Transport: `-C` on pipes

`tmux -CC` refuses to start without a terminal (`tcgetattr failed: Inappropriate ioctl for device`).
All it adds to `-C` is terminal handling: echo and line editing off, `ESC P 1000 p` in front of
the first line, `ESC \` after `%exit`, and (through the terminal) `\r\n` line ends.

`Session::spawn` therefore runs `tmux -C` with pipes. No pseudo-terminal to own, no echo, no
4,096-byte limit on a line of input, no dependency: the crate uses the standard library only.
The parser accepts the `-CC` framing as well (`the_terminal_form_of_control_mode_reads_the_same`,
from a real `-CC` session recorded through `script`), and `Session::from_streams` takes any reader
and writer, so `ssh -t host tmux -CC attach` on a PTY from `st-pty` can be added without touching
the protocol code. Over `ssh host tmux -C attach` without `-t`, pipes work as they do locally.

tmux needs neither `TERM` nor a locale in the client's environment for this (tried with both
unset, as a program started from the desktop has it). Programs in the panes get
`TERM=tmux-256color` from tmux, not ours.

## 2. Replies

- Every command is answered by `%begin TIME NUMBER FLAGS`, its output, then `%end` or `%error`
  with the same time and number. **One block per command, not per line**: `list-windows ; list-panes`
  on one line gives two blocks. If a command on the line fails, the rest of the line is not run
  and gets no block.
- `FLAGS` is 1 for a command typed into this client and 0 otherwise. Blocks with 0 seen: the one
  tmux prints on attaching (the outcome of `new-session` or `attach-session`), and the commands
  of a hook (`set-hook -g after-split-window 'display-message -p x'` prints a block of its own
  right after the reply to `split-window`). So replies are paired with commands by order, counting
  only blocks with the flag set (`replies_stay_paired_when_a_hook_of_the_user_runs_commands`).
- That pairing is all there is, so the crate refuses lines that would be answered more or less
  than once (`check_single_command`): an empty line (tmux **detaches** on it), a blank or
  comment-only line (no reply at all), a line break, an unquoted `;`.
- Not catchable: commands that run commands. `if-shell true { a ; b }` produced three blocks, all
  with flag 1. The same must be expected of `source-file`, `run-shell -C`, `confirm-before` and
  `command-prompt`. Sending one of these shifts every later reply by the extra blocks. The user
  interface must not pass free-form user commands through the same client; if a "tmux command"
  prompt is wanted, give it a second control client, or accept only single commands.
- An unquoted `#` at the start of a word begins a comment: `list-windows -F #{window_id}` is
  `list-windows -F` to tmux. Formats must be quoted.
- `--` ends option parsing only before the first positional argument (`set-option -g @x -- v` is
  "too many arguments"; `rename-window -t @0 -- -n` works).
- tmux's command parser overflows ("yacc stack overflow") somewhere between 9,990 and 12,000
  arguments. One very long argument is fine (300,000 bytes tried). `commands::send_keys` splits
  input into commands of 1,024 bytes.
- `rename-window` expands formats in the new name, including `#(shell command)`.
  `commands::rename_window` doubles every `#`. tmux stores window names with backslashes doubled,
  so a name with a backslash does not read back unchanged.

## 3. Notifications

The wiki says tmux never mixes notifications into a reply. Mostly true; the exceptions found:

- `refresh-client -A '%0:pause'` and `'%0:continue'` print `%pause %0` / `%continue %0` **inside**
  their own reply. A pause decided by tmux itself comes as a proper notification
  (`a_reader_that_falls_behind_gets_the_pane_paused_not_the_client_dropped`).
- `display-message` without `-p` prints `%message TEXT` inside its reply.
- Lines without `%` can appear outside any reply: the output of `run-shell 'echo x'` arrived
  bare, after the (empty) reply to `run-shell`, and so did the output of a hook that fired from
  a notification. The parser reports such lines as `Notification::Other` with an empty name.

Inside a reply the parser keeps every line as data, whatever it looks like, and ends the reply
only at an `%end`/`%error` whose time and number match the `%begin`. A pane whose text contains a
forged `%end` with the right numbers could still cut short the `capture-pane` reply that carries
it; the number is predictable to a program that watches. Not defended against.

Other things worth knowing:

- The reply to a command comes before the notifications the command causes (`split-window`: the
  reply with the new pane id, then `%window-pane-changed`, then `%layout-change`).
- `%session-window-changed $0 @1` arrived before `%window-add @1`: a window can be referred to
  before it is announced.
- Closing a window of the attached session (`kill-window`) is reported as
  `%unlinked-window-close @1`, not `%window-close`. Treat both as "this window is gone".
- A pane that exits is not announced. The window's next `%layout-change` no longer lists it; the
  interface finds closed (and new) panes by comparing layouts. When the last pane goes, the window
  closes; when the last window goes: `%sessions-changed`, then `%exit`.
- Attaching to an existing session sends `%session-changed` only: no `%window-add`, no layouts.
  Everything has to be asked for (section 6).
- `%layout-change @W LAYOUT VISIBLE FLAGS`: `FLAGS` are the window's flags as in the status line
  (`*` current, `-` last, `Z` zoomed). While a pane is zoomed, `LAYOUT` is unchanged and `VISIBLE`
  is that pane alone.
- tmux renames a window after the program running in it unless told otherwise, so
  `%window-renamed` is frequent (`tmux`, `sh`, `sleep`...).
- `%output` data: bytes below 32 and the backslash as `\ooo`, everything else raw, bytes above
  127 included. tmux cuts output where it likes, so a multi-byte character can be split between
  two `%output` lines: feed the bytes to the emulator as they come, do not decode them per line.
- `%exit` may carry a reason: `%exit server exited unexpectedly` (socket in a directory that does
  not exist). Failures to attach are told in the protocol too, as a first block closed by `%error`
  (`can't find session: absent`, `no sessions`), followed by `%exit`. stderr is used only when
  tmux cannot start as a client at all (socket path too long).
  (`a_session_that_does_not_exist_is_refused_in_words`,
  `a_server_that_cannot_be_reached_is_reported_not_waited_for`)

## 4. Sizes

- A control client has no size until it sends `refresh-client -C COLSxROWS`, and until then does
  not take part in sizing windows. A session created by it is 80x24 (`default-size`) unless
  `new-session -x -y` says otherwise; `Config::size` does that.
- After `refresh-client -C` the client counts like any other. With tmux's default
  `window-size latest`, a window has the size of the client that was used last. When someone
  attaches from a smaller terminal and types, our window shrinks, and we are told by
  `%layout-change` with the new sizes; when they detach it grows back
  (`a_second_client_changes_the_window_size_and_gives_it_back`). The same `%layout-change` also
  follows our own `refresh-client -C`.
- So **tmux decides the size of every pane, not our widgets**. The interface has to draw each pane
  at the size in the layout: leave the surplus empty when the tmux window is smaller than ours,
  and on a resize of our window send the new size and wait for the layout rather than resize the
  emulators itself.
- `refresh-client -C @1:COLSxROWS` gives one window its own size for this client, and `-C @1:`
  takes it back (`a_window_can_have_a_size_of_its_own`). Needed once tabs of one session can sit
  in places of different sizes.
- In a layout, neighbouring panes are one cell apart: the column or row tmux would draw its border
  in. Our dividers have to stand for exactly one cell, or be drawn inside that cell.
- Layout strings: `CHECKSUM,WxH,X,Y,PANE` for a pane, `WxH,X,Y{...}` for panes side by side,
  `WxH,X,Y[...]` for stacked ones. `Layout::parse` checks the checksum and `to_string` writes the
  identical string back, which is what `select-layout` takes.

## 5. Flow control

- Without `pause-after`, a client that does not read is eventually dropped by tmux with
  `%exit too far behind` (this from tmux's source as remembered, five minutes; not tried).
- `refresh-client -f pause-after=N`: output then arrives as `%extended-output %P AGE : DATA`, `AGE`
  being how many milliseconds tmux held it. When a pane's output is more than `N` seconds old,
  tmux sends `%pause %P`, throws away what it had buffered for that pane and sends nothing more
  for it. `refresh-client -A '%P:continue'` resumes it. **What the pane printed in between is
  never sent**: after continuing, fetch the pane's state again (`Session::pane_state`) and reset
  the emulator from it.
- `Session` hands events over through a queue of 1,024. When the owner stops taking them, the
  reader thread stops reading and tmux sees a slow client, as it should; an unbounded queue would
  hide a stalled interface behind growing memory. Recommended: set `pause-after` (a few seconds)
  on attaching, and handle `%pause` as above.
- The user interface should keep taking events while it is busy drawing, or move the session to a
  worker thread that forwards them, as `st-gtk` does for PTY output.

## 6. Getting what is already on screen

Notifications only describe changes. On attaching (and for a pane that appears later, or was
paused) the state has to be fetched. `Session::snapshot` does this:

1. `display-message -p '#{session_id} #{session_name}'` and `list-windows -F ...`: windows with
   id, index, active flag, active pane, zoom flag, both layouts, name.
2. For every pane named in the layouts, four commands in one write
   (`PaneState::commands`):
   - `display-message -p -t %P '...'`: size, cursor, history size, alternate-screen flag and saved
     cursor, cursor visibility, application cursor keys and keypad, the five mouse modes, title;
   - `capture-pane -p -e -J -t %P -S -N -E -1`: up to `N` lines of history;
   - `capture-pane -p -e -J -a -q -t %P`: the normal screen underneath, if the pane is on the
     alternate screen;
   - `capture-pane -p -e -J -t %P`: the screen.
3. `PaneState::replay` turns that into bytes for a new emulator of the pane's size: history, normal
   screen, `CSI ? 1049 h` and the alternate screen if there is one, cursor position, modes.

Facts behind it:

- **Order is reliable.** Everything a pane printed before `capture-pane` ran has been sent as
  `%output` before the reply to it; everything after comes after. So of a pane's queued output,
  what precedes the capture reply must be dropped and what follows applied. `Session` does the
  dropping. `output_carries_on_exactly_where_a_captured_screen_ends` checks it against a program
  printing 300,000 numbered lines without pause: the screen captured mid-way plus the output
  delivered afterwards is the unbroken sequence, in every run made while writing this (several
  dozen). With the dropping taken out, the test fails at once.
- The four commands are separate commands, so in principle output could slip in between the cursor
  position and the capture. They are written at once and tmux runs what it has read back to back,
  which makes that unlikely, not impossible. The symptom would be a cursor that is off until the
  program next positions it.
- `capture-pane -S -N -E -1` on a pane with **no history returns the first row of the screen**.
  `PaneState` ignores the history reply when `#{history_size}` is 0.
- `capture-pane -a -q` on a pane that is not on the alternate screen returns one empty line.
- On the alternate screen the history of the normal screen is still there and is captured.
- `-J` joins wrapped rows into one line (and keeps trailing spaces, without which cells that only
  carry a background colour are lost). Replayed into an emulator of the same width the lines wrap
  again, so they still reflow on a later resize. A line that crosses the boundary between history
  and screen is cut there.
- `-e` output carries colours over from one line to the next and does not reset them at the end;
  `replay` adds the reset.
- Replay was checked against tmux itself: the bytes are printed into a fresh pane and the two
  panes compared (text with attributes, history, cursor, alternate screen, modes), for a shell
  with colours, wide characters and wrapped lines, and for a full-screen program
  (`a_replayed_pane_looks_like_the_original`,
  `a_full_screen_program_is_captured_over_the_screen_it_covers`). It has **not** been fed to
  `st-core`'s emulator yet.
- Not restored: bracketed paste (tmux 3.6a has no format for it; shells switch it on again at
  every prompt), scroll region, insert and origin mode, tab stops, the current colours, the
  title. A partly received escape sequence at the moment of capture (`capture-pane -P` exists for
  that) is not fetched.
- Typing reaches a pane before its shell has printed a prompt; the terminal echoes it at once, so
  the screen then shows the typed line above the prompt. Harmless, but it surprised the tests.

## 7. Input

- `send-keys -t %P -H 6c 73 0d` writes bytes to the pane as they are. All 256 byte values arrive
  unchanged (`any_byte_can_be_typed_into_a_pane`), so the emulator's own key encoding, pastes and
  mouse reports can all go this way, with no key names and no quoting.
- This bypasses tmux's key tables: the prefix key, copy mode bindings and tmux's own mouse handling
  do not apply to what we send. That is what a native interface wants; copy mode becomes our own
  scrollback.
- Each `send-keys` is a command with an (empty) reply: a keystroke is about 20 bytes out and 50
  back, before the pane's own echo.

## 8. What the user interface will need to do

- One `Session` per attached tmux session, on a worker thread: `snapshot`, then forward events to
  the main loop; a `Handle` on the main loop for input and commands.
- Tabs from windows (`%window-add`, `%window-close`, `%unlinked-window-close`, `%window-renamed`,
  `%session-window-changed`), splits from `Layout` (`%layout-change`), one emulator per pane fed
  by `%output`, sized by the layout.
- New panes: appear in a layout first; create the emulator and call `pane_state` for it (a new
  pane is usually empty, but a `%layout-change` can also be the first sign of a pane moved in from
  elsewhere by `join-pane`).
- Our window resized: `commands::client_size`, then follow the `%layout-change`.
- Splitting and closing from our own shortcuts: `commands::split_window`, `kill_pane`,
  `new_window`, `kill_window`, `select_pane`, `select_window`; the result comes back as
  notifications like any other change.
- `%exit` and `Event::Closed`: close the tabs or offer to reattach. Dropping the `Session`
  detaches; the tmux session lives on.

## 9. The recorded transcripts

`crates/st-tmux/tests/fixtures/*.bin` are the bytes one control-mode client printed, start to
exit. The time in every `%begin` is this machine's clock.

- `new-session-split-capture.bin`: `tmux -C new-session -s exp1 -x 100 -y 30`, then
  `list-windows -F '#{window_id} #{window_layout}'`, `list-windows ; list-panes`, `nosuchcommand`,
  `send-keys -t %0 'echo hi \\ there' Enter`, `split-window -h -P -F '#{pane_id}'`, two
  `display-message -p` around `refresh-client -C 120x40`, `capture-pane -p -e -J -t %0`,
  `detach-client`.
- `notifications.bin`: `tmux -C attach -t exp1`, then markers and failing commands, `rename-session`,
  `rename-window`, `new-window`, a second session created, its window renamed, the session killed,
  `select-window`, copy mode entered and left, `cat` fed "zażółć" with `send-keys -H`,
  `refresh-client -f pause-after=5`, pausing and continuing pane 0 by command, a `printf` with
  colours, `kill-window`, `list-panes -a`, end of input.
- `second-client.bin`: the first of two clients on one session: `refresh-client -C 120x40`; the
  other client attaches, sets 80x24, types and detaches; then zooming a pane and back.
- `cc-on-a-pty.bin`: `tmux -CC attach` under `script`, `display-message -p hi`, `detach-client`.

## 10. Not done

- Nothing above the protocol: no domain, no widgets, no key or mouse mapping.
- `ssh` transport of our own (`ssh host tmux -C`, pipes): not done. `tmux -CC` typed in a pane, also
  at the end of `ssh -t`, is done (2026-11-24): `st_core::control_mode::Gate` splits the pane's output
  at `ESC P 1000 p` / `ESC \\`, and the protocol half goes to `Session::from_streams` with the pane's
  PTY as tmux's input. tmux never prints a raw ESC inside the protocol, so the first `ESC \\` is the
  end. A client that dies without it (killed, broken connection) shows up as a line that does not
  start with `%`, which ends control mode on our side.
- Subscriptions (`refresh-client -B`), `%subscription-changed`, `%paste-buffer-*`, `%message`,
  `%config-error`: reported as `Notification::Other`.
- tmux older than 3.6a has not been run. The parser also accepts `%session-renamed NAME` without
  an id and `%layout-change` with the layout alone, which older versions are remembered to send
  (not verified). `pause-after` needs tmux 3.2; which version added per-window sizes was not
  checked.
- Only `sh` was used in the panes, and only short sessions.
