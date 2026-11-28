# Spike D: a session host (detach and attach)

Date: 2026-11-24. Spike for section 8.1 of `initial-research.md` ("the daemon").
Machine: Ubuntu 24.04, x86_64, 12 hardware threads, Rust 1.100.0. Other builds were running the
whole time (load average about 4), so **timings are approximate**.

## 1. Answer

It works, headless and tested: a program started in a host keeps running and printing with no
window, and a client that attaches later gets a picture its own emulator rebuilds exactly (text,
colours, attributes, cursor, wrapped rows, history, modes), then live output.

- **Cost while running: small.** `cat` of 64 MB goes through host and client at 12 to 23 MB/s,
  against 12 to 23 MB/s for the PTY read straight into one emulator (today's path) and 15 to 26
  MB/s for the emulator fed from memory. The host parses everything a second time, but on another
  core. An idle host is 5 MB of memory and five threads; with a full 10,000-row history 9 to 11 MB.
- **Cost of attaching: 8 ms to 150 ms** for a 10,000-row history of ordinary output (62 KB to
  1.4 MB of snapshot), 550 ms for a pathological one (every word its own 24-bit colour, 9.7 MB).
- **The snapshot is escape sequences**, written by a new `Emulator::snapshot` in `st-core`.
  What it loses is listed in section 4.3; the items that matter are **images** and one **guess**
  (whether the cursor is waiting to wrap at the right edge).
- **Shape taken for the spike: one host process per session**, no central daemon. That differs
  from section 8.1 of the research document, which draws one `smartertermd`. It is the first
  open question in section 8.

Nothing in the application was changed. Section 6 says what `st-gtk` has to do to use this.

## 2. What was built

| Where | What |
|---|---|
| `crates/st-core/src/snapshot.rs` | `Emulator::snapshot(max_history) -> Snapshot`: the terminal's state as escape sequences. 13 tests, one of them 150 random screens. |
| `crates/st-session/src/protocol.rs` | The frames and messages, encoding and decoding. |
| `crates/st-session/src/host.rs` | `Host`: PTY, emulator, socket, the loop. |
| `crates/st-session/src/client.rs` | `attach`, `Session`, `list`, `kill`, `launch`. |
| `crates/st-session/src/main.rs` | The `sthost` program: `sthost [options] -- PROGRAM ARGS`, `sthost list`, `sthost kill ID`. |
| `crates/st-session/tests/sessions.rs` | 17 tests with real `sthost` processes, shells and PTYs. |
| `crates/st-session/examples/session_bench.rs` | The measurements of section 5. |

New dependencies: none from outside. `st-session` uses `nix` (already in the workspace, for
`setsid`); `st-core` now names `termwiz` directly (same WezTerm commit as `wezterm-term`, which
already builds it) because the engine returns the keyboard encoding as a `termwiz` type it does not
re-export. No code was copied from any other project, so `NOTICE.md` has no new code entry.

### Public interface of `st-session`

```rust
// Where sessions live
fn sessions_dir() -> Option<PathBuf>;                  // $XDG_RUNTIME_DIR/smarterterm/sessions
fn sessions_dir_in(runtime_dir: &Path) -> PathBuf;
fn socket_path(id: &str) -> Result<PathBuf>;           // .../sessions/<id>.sock
fn socket_in(sessions_dir: &Path, id: &str) -> Result<PathBuf>;

// Host
struct HostConfig { id, command: st_pty::Command, size: PtyGeometry, scrollback: usize, linger: Duration }
impl HostConfig { fn new(id, command) -> Self }        // 24 x 80, 10,000 rows, 10 s
impl Host {
    fn start(config) -> Result<Host>;                  // binds the socket, starts the program
    fn start_at(config, socket: PathBuf) -> Result<Host>;
    fn socket(&self) -> &Path;
    fn run(self) -> Result<u32>;                       // serves until the program ended; exit code
}
fn launch(sthost: &Path, config: &HostConfig) -> Result<std::process::Child>;  // a host as its own process

// Client
fn attach(id: &str, size: Option<PtyGeometry>) -> Result<Session>;
fn attach_at(socket: &Path, size: Option<PtyGeometry>) -> Result<Session>;
impl Session {
    fn next_event(&mut self) -> Result<Option<Event>>; // blocks
    fn input(&self, bytes: &[u8]) -> Result<()>;
    fn resize(&self, size: PtyGeometry) -> Result<()>;
    fn kill(&self) -> Result<()>;
    fn detach(self) -> Result<()>;                     // waits for the host to confirm
    fn control(&self) -> Control;
    fn split(self) -> (Events, Control);               // read on one thread, write from another
}
enum Event { Snapshot(st_core::Snapshot), Output(Vec<u8>), Exited(u32), Detached(DetachReason) }
enum DetachReason { Requested, TakenOver }
impl Events { fn next_event(&mut self) -> Result<Option<Event>> }   // also an Iterator
impl Control { input, resize, kill, detach }           // Clone, Send, and std::io::Write (= input)

// Without attaching
fn list() -> Result<Vec<SessionInfo>>;   fn list_in(sessions_dir: &Path) -> Result<Vec<SessionInfo>>;
fn info_at(socket: &Path) -> Result<SessionInfo>;
fn kill(id: &str) -> Result<()>;         fn kill_at(socket: &Path) -> Result<()>;
struct SessionInfo { id, host_pid, program_pid, rows, cols, cursor_x, cursor_y, alt_screen,
                     attached, exit_code, command, title, working_directory }

pub mod protocol;                        // ClientMessage, HostMessage, VERSION, MAX_PAYLOAD
```

And in `st-core`: `Emulator::snapshot(&self, max_history: usize) -> Snapshot` with
`Snapshot { rows, cols, history_rows, alt_screen, cursor, bytes }`.

## 3. Design

### 3.1 One process per session

`sthost` runs one program. Starting a session is starting a process; the live sessions are the
sockets in `$XDG_RUNTIME_DIR/smarterterm/sessions/` that answer. There is no daemon that has to be
running first, nothing to restart when it crashes, and a fault in one session cannot take the
others down. The price is a process and 5 MB per pane, and no place for shared state.

The host calls `setsid` when it starts, so it is not in the session of the terminal its starter
runs in and does not get that terminal's hang-up. Started from a `std::process::Command` (as
`launch` does) this succeeds; started as a job from an interactive shell it fails harmlessly and the
host stays in the shell's session.

### 3.2 Inside the host

Three kinds of threads feed one loop through one bounded channel (64 messages): a thread reading
the PTY, a thread accepting connections, one thread per connection reading frames. The loop owns
the emulator, the PTY and the write side of every connection, so there are no locks. One more
thread writes to the PTY, so that a program that is not reading cannot stall the loop. With the
engine's own writer thread that makes five in an idle host.

- **Flow control.** The bounded channel is the back-pressure: when the loop is busy the PTY reader
  waits, the kernel's PTY buffer fills, and the program's `write` blocks. With a client attached
  the loop writes to the client's socket, so a slow client slows the program, as a slow terminal
  always has.
- **A stuck client** is different from a slow one: the socket has a 5 s write timeout, after which
  the connection is dropped. Nothing is lost by that, because a client that comes back gets a
  snapshot. This is what allows the host to buffer nothing.
- **Output order.** For each piece of output the host writes to the client first and feeds its own
  emulator second, so both parse at the same time. A snapshot is taken on the loop, between two
  pieces, so nothing is missing or doubled between the snapshot and the live output that follows
  (a test checks every tick of a counting loop arrives once, in order, across a detach).
- **Who answers the program's questions** (device attributes, cursor position, colours). Both
  emulators see them. While a client is attached the host's answers are thrown away and the
  client's are used: it is the terminal the user sees and knows its real colours and pixel sizes.
  While nobody is attached the host answers, or a program started in the background would wait for
  ever. Both halves are tested.
- **The end.** The host asks the program whether it has ended (the end of PTY output alone is not
  a sure sign: a background job keeps the PTY open). It then collects output for at most 200 ms,
  sends `Exited(code)` to the attached client and ends. With nobody attached it stays for
  `linger` (10 s by default); a client attaching in that time gets the last screen as a snapshot,
  then the exit code. The socket file is removed when the host ends. `sthost` itself exits with the
  program's code.
- **Kill** sends SIGHUP, as closing a terminal window does, and SIGKILL 200 ms later to a program
  that ignores it (`portable-pty`'s behaviour). Any connection may ask for it.
- **A second client takes the session over.** The first receives `Detached(TakenOver)` and its
  connection is closed; input still on its way from it is ignored. There are no read-only
  onlookers.

### 3.3 The socket

The rules of `crates/st-app/src/control.rs`: the directory is created `0700` and set to `0700`,
the socket is `0600`. A socket left by a dead host is replaced; a live one makes a second host with
the same name fail before it starts a program. Session names are 1 to 64 letters, digits, `-`, `_`,
and the whole path must fit the 107 bytes of a socket address (`socket_in` checks both).

The sessions directory is a subdirectory of the one the control sockets are in, so the terminal's
own clean-up of dead control sockets (which looks at `*.sock` in its directory only) leaves
session sockets alone.

`list` connects to every `*.sock`. One that refuses the connection is a dead host's: it is
skipped, and removed once it is two seconds old (younger, it may be a host that is just starting).

### 3.4 The protocol

A frame is one byte of kind, a 32-bit little-endian length, then the payload (at most 1 MiB).
Output and input travel raw: five bytes of overhead per frame.

| Kind | Direction | Payload |
|---|---|---|
| `0x01` Attach | client → host | version, rows, cols, pixel width, pixel height (rows 0 = keep the size) |
| `0x02` Input | client → host | bytes for the program |
| `0x03` Resize | client → host | rows, cols, pixel width, pixel height |
| `0x04` Detach | client → host | |
| `0x05` Kill | client → host | |
| `0x06` Info request | client → host | version |
| `0x81` Snapshot start | host → client | rows, cols, cursor x, cursor y, alternate screen, history rows, length |
| `0x82` Snapshot data | host → client | a piece of the snapshot (64 KiB at most) |
| `0x83` Snapshot end | host → client | |
| `0x84` Output | host → client | bytes from the program |
| `0x85` Exited | host → client | exit code |
| `0x86` Detached | host → client | reason: asked for, or taken over |
| `0x87` Info | host → client | the fields of `SessionInfo` |
| `0x88` Refused | host → client | why, as text (wrong version, or not the protocol) |

A connection that sends `Info request` or `Kill` first is not a client and pushes nobody aside.
With a size in `Attach` the host resizes the PTY and its emulator first, so the snapshot is already
at the client's width and the client does not rewrap what it just received.

A snapshot can come again later. The client is then to replace what it shows. Today that happens
in one case, the alternate screen (4.3).

## 4. The snapshot

### 4.1 The two candidates

**A bounded log of the raw output**, replayed into the client's emulator.
For: nothing to write on the host beyond a ring buffer, and no host emulator at all; everything
the program sent is in it, images and modes included, as long as the log reaches back to the start.
Against, and each of these is a real fault rather than a cost:

- Once the log has wrapped, replay starts in the middle: possibly inside an escape sequence, and
  without the state set before the cut (colours in force, alternate screen, scroll region, mouse
  and keyboard modes). The picture is then wrong in ways that depend on luck.
- Its size follows what was printed, not what is shown. A progress bar that redraws one row for
  an hour fills any bound and pushes out the screen above it.
- Replaying runs the past again: every question the program ever asked is answered again (the
  answers arrive as typed input), every bell rings, every notification pops up and every OSC 52
  write lands in the clipboard again.
- A log recorded at one width replays differently at another.

**The host emulator's contents written back as escape sequences** (text with SGR, then cursor and
modes). For: its size is what is shown (rows times width) however much was printed; it is always
whole; it contains no questions, bells or clipboard writes; and the client needs no code, since
any emulator reads it. Against: the host must run an emulator (double parsing), and whatever the
serialiser does not write is lost.

This is what tmux does from its own grid; zmx (through libghostty's formatter) and shpool (in its
default restore mode) do the same, and abduco and dtach do neither and rely on the program
redrawing after a resize (**unverified**: from memory of those projects' documentation, not read
again for this spike, and none of their code was looked at). **The second was implemented.** A log could still complement it later
for the one thing it does better (see images below).

### 4.2 How it is written

`Emulator::snapshot` starts with a full reset (`ESC c`), so the bytes can be fed to a new
emulator or to a used one. Then:

1. `CSI ?1049h` if the alternate screen is showing.
2. The rows, oldest first, as a program would print them: cells with an SGR sequence whenever the
   look changes, OSC 8 around hyperlinks, OSC 133 marks where the kind of cell changes (prompt,
   typed text, output), and a line break after each row. The history scrolls off the top of the
   client's screen into its own history.
3. A row the terminal had wrapped is written to its last column and the next row follows without a
   line break, so its first character wraps as the original did and the client's emulator marks the
   row as wrapped too (reflow on resize and copying across the wrap depend on that mark).
4. Scroll margins, origin mode, the cursor position, the colours and attributes in force, then the
   modes, the cursor's shape and visibility, the kitty keyboard flags (pushed, so the program's
   later pop returns to plain keys), title (OSC 2) and working directory (OSC 7).

Text that came from the program (titles, link addresses) has control characters removed before it
goes inside an OSC sequence, so a program cannot plant sequences in a snapshot.

### 4.3 What is kept and what is lost

| | Kept | Note |
|---|---|---|
| Text, wide and combined characters, emoji sequences | yes | |
| Colours (16, 256, 24-bit), bold, dim, italic, underline styles and colour, blink, reverse, invisible, strikethrough, overline | yes | |
| History | yes | bounded by the host's scrollback (10,000 rows by default) |
| Wrapped rows | yes | |
| Cursor position, shape, visibility | yes | |
| **Hyperlinks** (OSC 8) | yes | with their `id` |
| Prompt / typed text / output marks (OSC 133) | yes, per cell | command blocks and prompt jumping work after attaching; a test checks it. The mark *events* do not carry over: drain `take_shell_marks` after feeding a snapshot |
| **Mouse reporting** (1000/1002/1003) and its encoding (1005/1006/1016) | yes | |
| **Bracketed paste**, **application cursor keys**, application keypad, focus reports | yes | switching focus reports on makes the client's emulator report its focus once |
| **Kitty keyboard flags** | the flags in force | older entries of the stack are lost |
| **Title**, **working directory** | yes | |
| Scroll margins, origin, insert, auto-wrap and reverse-video modes, line-drawing character set | yes | |
| Alternate screen | the screen that is showing | see below |
| **Images** (iTerm2, kitty, sixel) | **no** | the cells come back empty |
| The normal screen and its history while a full-screen program shows | **no**, but repaired | the engine gives no access to the screen that is not showing. The host notes that it owes it and sends a second snapshot when the program leaves the alternate screen (tested) |
| Whether the cursor is waiting to wrap in the last column | **a guess** | see below |
| Position saved with DECSC, `modifyOtherKeys`, tab stops, colours changed with OSC 4/10/11/12, other character sets, sixel colour registers, progress state, user variables | no | not readable from the engine, or not done |

**The guess.** After a character lands in the last column the cursor stays on it and the *next*
character starts a new row. The engine keeps that as a private flag. The snapshot assumes the wait
whenever the cursor is on a character that reaches the last column. That is right for output
printed line after line (the case that matters when attaching in the middle of `cat`). It is wrong
when the cursor got there another way; the next character then goes to the next row instead of
over the old one. Full-screen programs place the cursor before they print and do not notice.
Getting it exactly right needs a one-line accessor in `wezterm-term` (which would mean carrying a
patch, or asking upstream), or `st-core` tracking the flag itself.

**Images** could be carried later: the engine keeps the image data, and a snapshot could re-send
each image with the kitty protocol and place it. Not attempted.

### 4.4 What the tests found in the engine

The random-screen test compares the engine's rows of host and copy cell by cell, and again after
feeding both the same further output. It found these corners of `wezterm-term` at the pinned commit:

- `Screen::with_phys_lines` panics once the row buffer has wrapped around (it indexes the second
  half of the ring with absolute positions). `st-core` does not use it; the snapshot uses
  `for_each_phys_line`.
- A wide character printed in the last column is not wrapped but stored half beyond the edge.
  Such a row is one cell longer than the screen, and when the wrap mark lands on the hidden half it
  cannot be read back.
- A new row that scrolls in is filled with the colours in force, so a snapshot must reset colours
  before every line break (this was a real bug in the first version: rows of the copy had invisible
  coloured blanks).
- Whether an erased row keeps its wrap mark, and whether deleting characters pulls coloured blanks
  in from the right edge, depend on how the row is stored (as a run-length list or as cells), which
  cannot be reproduced from outside. The copy can differ from the host there *after later output*,
  in cells that show nothing. The test leaves these out and says so.

Also found, not about snapshots: **`st-core`'s `key_down` does not produce kitty keyboard
encodings** even with the flags set (Ctrl+I still sends a tab; Shift+Enter a plain return). WezTerm
encodes those in its GUI layer, not in `wezterm-term`. The flags themselves are carried by the
snapshot (the copy answers `CSI ? u` with them), but the keys are not told apart today, attached or
not. This is the "kitty keyboard check" still open under M3.

## 5. Measurements

`cargo run --release -p st-session --example session_bench`, terminal 50 x 200, the host on threads
of the same process, programs `cat` and `sh` on real PTYs. One run; load average about 4.

### 5.1 Attaching to a session with 10,000 rows of history

Median of 7 attaches. "Arrives" is from `connect` to the last byte of the snapshot (the host
writes it out and sends it). "Replayed" is the client's emulator reading it.

| History | Snapshot | Arrives | Replayed | Attach in all | `Emulator::snapshot` alone |
|---|---|---|---|---|---|
| short lines (`seq`) | 62 KB | 2.7 ms | 4.3 ms | 7.9 ms | 1.8 ms |
| a build log: 100 columns, a few colours a line | 1,260 KB | 53 ms | 61 ms | 114 ms | 37 ms |
| lines that fill the width and wrap | 1,382 KB | 79 ms | 71 ms | 151 ms | 64 ms |
| every word its own 24-bit colour, full width | 9,723 KB | 210 ms | 343 ms | 553 ms | 156 ms |

Writing the snapshot runs at 20 to 60 MB/s and replaying it at 15 to 30 MB/s, the emulator's usual
speed; the two are about equal parts of an attach. Each attach in this table was also checked: the text of
the rebuilt emulator, history included, equals what a client that watched from the start holds.

### 5.2 Throughput

`cat` of a 64 MB file, MB/s of program output (after the PTY turned every LF into CR LF).

| Output | `st-core` example | Emulator alone | PTY + emulator (today) | Host, detached | Host + client that only reads | Host + client with an emulator |
|---|---|---|---|---|---|---|
| short ASCII lines | 14.8 | 14.6 | 12.1 | 11.9 | 11.9 | 11.9 |
| long ASCII lines | 19.1 | 19.8 | 18.3 | 18.3 | 17.6 | 17.2 |
| 24-bit colour changes | 26.2 | 26.1 | 22.9 | 22.9 | 22.7 | 22.8 |
| Unicode text | 24.9 | 24.0 | 22.2 | 23.1 | 22.7 | 21.8 |

The first column is `cargo run --release -p st-core --example throughput` on the same machine a
minute earlier; the second is the bench's own run of the same data and agrees with it. The PTY
costs 8 to 17 %. The host and the socket cost between nothing and 6 % on top of that: the second
parse runs on another core, so the pipeline is as fast as its slowest stage, which is an emulator
either way. What the table does not show is that it now takes two cores to do it.

### 5.3 Memory

Release `sthost` (7.6 MB on disk, not stripped), resident memory after 2 s: 5.0 MB idle with five
threads, 8.7 MB holding 10,000 rows of `seq` output, 10.9 MB holding 10,000 rows of coloured build
log. The client holds the same history again.

## 6. What a window has to do

`st-gtk`'s `TerminalView::spawn` today calls `st_pty::spawn`, gives the PTY's writer to its
`Emulator`, reads the PTY on a thread into a bounded channel and keeps the `Pty` for resizing,
killing and the exit code. Attaching instead of spawning touches exactly those points:

1. **Start.** Use the pane id the view already makes (`st_proto::new_session_id()`, a GUID of 36
   characters, which is a valid session name and leaves the socket path at 77 bytes under
   `/run/user/1000`); it is already in the program's environment as `PANE_ENV`, and it then stays
   valid when another window attaches. Call
   `st_session::launch(sthost, &HostConfig { id, command, size, scrollback, linger })` with the
   `sthost` that is installed beside `smarterterm`, and `wait` on the returned child from a thread
   (or it stays a zombie).
2. **Attach.** `attach(id, Some(pty_geometry(rows, cols, m)))`, then `split()`.
3. **Emulator.** `Emulator::with_options(grid, Box::new(control.clone()), options)`: the `Control`
   is a `Write`, so encoded keys, pastes, mouse reports and the emulator's answers go to the host
   as input with no other change. (A test does exactly this.)
4. **Reading.** The reader thread loops on `events.next_event()` and sends what it gets down the
   same bounded channel, as an enum instead of bare bytes:
   - `Output(bytes)`: today's `feed` path, unchanged.
   - `Snapshot(s)`: if `s.rows`/`s.cols` differ from the grid (a resize crossed the attach), resize
     the emulator to the snapshot's size first; feed `s.bytes` (they begin with a reset, so the same
     emulator can take them); throw away `take_shell_marks()` and `take_requests()` (they are the
     snapshot's own marks, not news); resize back to the grid and send `control.resize` if needed;
     clear the selection, the scroll position and the row cache; redraw.
   - `Exited(code)`: what `program_exited` gets from `pty.wait()` today.
   - `Detached(TakenOver)`: show that the session is open in another window.
   - an error: the host went away, or dropped this client for being stuck for 5 s. Attach again
     once; if that fails the session is gone.
5. **Resize.** `fit_grid` calls `control.resize(...)` where it calls `pty.resize(...)`.
6. **Kill and close.** `kill()` becomes `control.kill()`. Closing a tab should probably still end
   the program (kill), and closing the window, quitting or crashing should leave sessions running
   (drop the connection); that is a product decision (section 8).
7. **Process id.** `pty.process_id()` (used for the working directory and process name) comes from
   `info_at(socket)?.program_pid`, once at attach.
8. **Restore.** On start, `st_session::list()` gives the sessions that are alive, with command,
   title, working directory, size and whether a client is attached: enough for "reopen what was
   running" and for a list of background sessions in the sidebar.

A small `enum` in `st-gtk` over "local PTY" and "hosted session" (or the `Domain` trait of the
research document) keeps both paths; tmux control mode would be a third.

Clipboard writes, notifications, the bell and shell-integration events keep working as today,
because the client's emulator sees the live output. While nobody is attached they are dropped
(open question 6). `stctl` talks to the window's emulator as before, so a detached session is not
reachable through it.

## 7. Not done, not verified

- No GTK integration, by design. Section 6 is a plan, not tested code.
- Images in snapshots.
- Not tried by a person: `sthost` was only driven by tests and the benchmark. There is no
  `sthost attach` that turns an ordinary terminal into a client (it would make hand-testing
  possible from any terminal; about a hundred lines with raw mode from `nix`).
- The host does not handle signals. Killed with SIGTERM or SIGKILL it leaves its socket behind
  (`list` and the next host of that name clear it) and the program gets the PTY's hang-up.
  *(2026-11-27: SIGTERM, SIGINT and SIGHUP now end the program and remove the socket; only SIGKILL
  leaves it.)*
- Not tested: a client stuck for longer than the write timeout; very large pastes while the
  program is not reading (the queue to the PTY writer is unbounded); logging out of the desktop
  (whether the systemd user session kills the hosts depends on `KillUserProcesses`; off by default
  on Ubuntu as far as I know, **unverified** and not checked on this machine); two hosts started with the same name in the same instant
  (there is no lock; one of them would lose its socket).
- The host does not check who connects (`SO_PEERCRED`); it relies on the directory and socket modes.
  *(2026-11-27: it now drops a connection from another user, checked with `SO_PEERCRED`.)*
- The exit code of a program killed by a signal arrives as 1 (`portable-pty` reports no more).
- Throughput and attach figures are from one run on a loaded machine.
- The pending-wrap guess (4.3) is a known inexactness, not a verified-harmless one.

## 8. Open questions for Szymon

1. **One host per session, or one daemon for all?** The spike took one process per session (3.1):
   simplest, isolated, nothing to keep alive. The research document's `smartertermd` would give a
   single place for shared state (the agent pool, a session list without probing sockets, one
   socket for `stctl`) at the price of a single point of failure and a daemon lifecycle. The
   protocol and the snapshot are the same either way; `Host` would become one of many inside it.
2. **Closing a tab: end the program or leave it running?** Suggested: tab close ends it as today,
   window close and quit leave sessions running, and a "keep running in the background" action
   detaches on purpose (upstream's headless mode).
3. **How long should an ended session wait to be seen?** 10 s now. A build that finished while
   detached is exactly what one wants to see hours later, which argues for "until someone has seen
   it" with a cap on how many are kept.
4. **History is held twice** (host and window). Acceptable at 4 to 6 MB per full history; the
   alternative is the window asking the host for rows as it scrolls (WezTerm's mux does that),
   which is a different and much larger design.
5. **Parsing twice** costs a second core under heavy output and nothing measurable in throughput.
   Is that acceptable, or should the question in `STATE.md` about a faster engine weigh more now?
6. **Bell, notifications and clipboard writes while detached** are dropped. Should the host keep
   the last notification, or a "something happened" flag in `SessionInfo`, for the sidebar?
7. **Images** after attaching: worth the work (kitty-protocol re-send), or acceptable to lose?
   *Done 2026-11-28, without the kitty protocol:* it places whole images at the cursor in the reader's
   cell size and cannot reach the history, so the snapshot ends with a private APC string carrying
   each cell's exact image part (`st-core/src/snapshot_images.rs`).
8. **The wrap guess**: carry a small patch to `wezterm-term` for an accessor, track it in
   `st-core`, or live with it?
9. **`termwiz` is now a direct dependency of `st-core`** (for one type name). The rule says only
   `st-core` may depend on the engine, which this keeps, but it is one more engine crate named.
10. **Stuck-client timeout** of 5 s: a window that blocks its main loop that long loses its
    connection and must attach again (cheap). Too short, too long?
11. **Protocol stability.** A host outlives the terminal that started it, so after an update a new
    window meets an old host. The protocol has a version byte and a refusal message; what should a
    new window do with an old session: speak the old version, or show it as "restart to attach"?
