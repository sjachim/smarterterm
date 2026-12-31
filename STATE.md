# STATE — smarterterm (Intelligent Terminal for Ubuntu, GTK4 + Rust)
Updated: 2026-12-31 · by Claude Code (Opus 5.5)

## Goal
A Linux (Ubuntu first) terminal emulator in Rust + GTK4 that matches Microsoft's Intelligent Terminal
in features and look (agent pane, sidebar, error detection, agent management), plus modern terminal
features (24-bit colour, Unicode, inline images, clipboard, drag and drop), session persistence
(built-in, tmux, screen), LaTeX/Markdown rendering, first-class bash/zsh/fish/nushell/Python support
and good integration with Gemini, OpenAI, Claude and Grok. MIT-licensed.

## Status
M1 (one working terminal) is functionally complete and M2 is well under way: `smarterterm` has tabs in
a Windows-Terminal-style title bar, split panes, a command palette, and profiles, colour schemes and
key bindings read from a Windows-Terminal-format `settings.json`, and a control socket with the
`stctl` command-line tool, including an event stream, shell integration for bash, zsh and fish (nushell and
fish 4 need none), and a status bar that shows failed commands.
The agent pane works (start of M5): upstream's chat helper docked under each tab, talking to a real agent
(Claude, Codex, Gemini and Grok checked) and offering to look at failed commands; with Claude and with
Gemini the whole loop was run, down to the suggested command executing in the shell (Gemini needed two
fixes on 2026-11-24: the session now starts in the pane's folder, and the helper recognises Gemini's
permission request for its own tool). Search, prompt jumping, a right-click
menu, drag and drop, `closeOnExit`, live settings reload, OSC 52/9/777/8, a sidebar, Python and IPython
prompt integration, LaTeX formulas (`stex`), Markdown (`stmd`), program status (OSC 7501), layout restore
and tmux sessions as native tabs and panes (`st-tmux`, tmux control mode; also from `tmux -CC` typed in a
pane, locally or over `ssh -t`) were added in the night of
2026-11-24, and so were programs that outlive the window (`st-session`'s `sthost`; experimental, behind
`"keepSessionsRunning"`). A settings window (Ctrl+,) edits the settings file in place.
In the night of 2026-11-29: a host's profile can open in tmux there every time and come back by
itself, hosts without tmux can keep shells through our own helper, `?task` takes the pane along,
there is a quake window, and a round of parity features went in (image paste, the sidebar's agent
filter and recent sessions, scrollback restore, focus mode, pane zoom, broadcast input, snippets,
mark mode, pane and tab moves, launch size, HTML copy, background images, tab colours).
531 unit tests, the 298 checks of `tools/gui-smoke.sh`, the 23 of `tools/ssh-trial.sh`, the 20 of `tools/a11y-check.sh` and the 18 of `tools/wayland-check.sh` pass, lints and `cargo deny` clean (counts of 2026-12-24).
Szymon has 0.1.11 installed (with `stspark`, sparklines in the terminal, added 2026-12-13). Szymon ran the
builds on the real desktop (GNOME 46, Wayland) on 2026-11-23 and 24: tabs (including dragging them into a
new order), panes, profiles, the palette, `stctl`, the event stream and shell integration with his own
bash all worked for him, and on 2026-11-24 so did the agent pane with Claude (a suggested command ran in his shell); the status bar has only been verified on Xvfb. Upstream's agent orchestrator
(WTA) is vendored in `vendor/intelligent-terminal/` and builds and runs on Linux (3,025 of its 3,121
tests passed at the import; 3,028 of 3,124 on 2026-11-30, with 7 ignored and 89 failing in
Windows-only areas: hook installers, Windows paths, the coordinator, session discovery). Branch `main` (made from `m5-wta-vendor`, which contained every
other branch, on 2026-12-31), the default branch of the GitHub repository; pushed only when Szymon asks. Unattended runs are logged in `docs/NIGHT-REPORT.md`,
with the choices made for Szymon in `docs/OPEN-QUESTIONS.md`.

## In progress
- Nothing half-done; no background branch is out.

## Next
What is left after the night of 2026-11-29 (done items are under "Done (recent)"):
1. Szymon: try on the real desktop what the night added (list in `docs/NIGHT-REPORT.md`, newest
   entry): a `tmuxSession` profile for a real host coming back by itself, quake mode with a key bound
   to `stctl quake`, Alt+V in the agent pane with a real agent, the sidebar's agent sessions,
   mark mode, a restored window's scrollback. Still open from before: the scrollbar and its ticks,
   box drawing, two `tmux -CC` sessions, "Attach to screen", the local model's Model row, Orca.
   Answer the OPEN-QUESTIONS rows (six new ones on 2026-11-29).
2. Szymon: press "Install It" for a 64-bit ARM host (a Raspberry Pi) with the package that
   carries the helper for it. The helper was built and the choice by `uname -sm` is tested with a
   stand-in, but the ARM program itself has not run anywhere yet (no ARM machine or emulator was
   used from here).
3. The README's "Still missing" list: always on top, the blur of `useAcrylic`, pixel shaders of
   one's own (custom GLSL is the one that can be done fully; the other two depend on the compositor).
3a. Look into: with a real model (Qwen4 through `stlocal`, 2026-12-31, scripted keys on Xvfb) the
   failed-command loop's proposed command came back "Terminal action request unavailable: proposal
   transport is unavailable" (the helper's, tool `run_command_in_current_shell`). The smoke test's
   stand-in passes the same step; the difference may be Ctrl+Alt+. pressed while the pane was hidden.
4. Copilot signed in (no Copilot account here; the sign-in screen and its device code work).
5. M10: text extents for screen readers once the baseline is GTK 4.16; a maintainer for the package.
6. M7: a built-in agent's cloud back ends (needs API keys: not for an unattended run).
7. Agent pane: `stctl agent-hook` (only for `agentSessionManagement`, off by default; waits for the
   answer to the 2026-11-24 question on hooks in the agents' own configuration).

## Blockers & open questions
- Should the Linux layer of the WTA port be offered upstream?
- Baseline Ubuntu 24.04 (GTK 4.14, libadwaita 1.5) or newer? Assumed 24.04 until told otherwise.
- Name and icon; the application id `dev.smarterterm.Smarterterm` is a placeholder.
- Is 15-25 MB/s parsing acceptable long-term, or should a faster engine be evaluated behind `st_core::Emulator`?

## Decisions
- 2026-11-24 The settings window never rewrites `settings.json` from parsed data: it edits the one value in the
  text (`st_settings::edit`), refuses to write a result that does not parse, and replaces the file atomically.
- 2026-11-24 `TerminalView` talks to a `Backend` (resize, process id, wait, kill) instead of owning a PTY, and
  can be attached to a pushed byte stream with a grid size fixed from outside: what tmux panes use and what
  hosted sessions will use.
- 2026-11-24 tmux integration is control mode over pipes (`tmux -C`), a tab per window, panes sized by tmux;
  closing a tab or the window detaches, it never kills. Defaults taken for Szymon are in `docs/OPEN-QUESTIONS.md`.
- 2026-11-24 Agent pane: one `wta --master` per terminal process (dies with it, `PR_SET_PDEATHSIG`), one helper
  per tab in a `TerminalView` under the tab's panes; only the chosen agent is started (`--allowed-agent-ids`).
- 2026-11-24 The helper does not touch the agents' own configuration unless `agentSessionManagement` is set
  (default off, `--no-session-management`); the agent is asked about failures only on request unless
  `autoFixEnabled` is set. Both are defaults taken for Szymon (`docs/OPEN-QUESTIONS.md`).
- 2026-11-24 The helper shows our name through a build-time option (`WTA_PRODUCT_NAME`, `tools/build-wta.sh`)
  rather than edits to upstream's 90 locale files; its state goes to `~/.local/state/smarterterm/`.
- 2026-11-23 Licence is MIT; no code from MIT-incompatible sources — Szymon's instruction. Rule in `CLAUDE.md`,
  enforced by `deny.toml`.
- 2026-11-23 Language Rust, toolkit GTK4, target Ubuntu — Szymon's instruction.
- 2026-11-23 Emulator core: `wezterm-term`, pinned to WezTerm commit `89e01990` — accepted by Szymon on
  condition of MIT compatibility; every resolved package is permissively licensed (research doc 13.1).
  (rejected: `libghostty-vt`, kitty images only and needs Zig; VTE widget, no iTerm2/kitty images on 24.04)
- 2026-11-23 Agent pane: a ratatui TUI inside a pane, as upstream — same condition, both crates MIT.
  (rejected: native GTK chat widgets)
- 2026-11-23 Only `st-core` depends on `wezterm-term`; only `st-gtk`/`st-app` depend on GTK.
- 2026-11-23 PTY via `portable-pty` 0.9 (MIT, from WezTerm).
- 2026-11-23 Renderer: a `gtk::Widget` subclass painting GSK nodes with Pango text; runs of plain ASCII
  share one layout and get a letter-spacing correction so they stay on the cell grid; any other cell is
  laid out alone at its column. (rejected for now: own GL renderer in a `GtkGLArea`)
- 2026-11-23 PTY output: reader thread → bounded `async-channel` → main loop, feeding for at most 8 ms
  before a repaint. The bound gives back-pressure through the kernel's PTY buffer.
- 2026-11-23 Selection positions are session-wide row numbers (`st_core::Point`), not window rows, so a
  selection survives scrolling. Words for double click include path/URL punctuation `_-./~:@%+#?=&`.
- 2026-11-23 Images: one GDK texture per image, cached by content hash and dropped when off screen; each
  row clips its slice out of the whole image.
- 2026-11-23 Mouse: while the program has asked for mouse events they go to it; Shift gives them back to
  the terminal (the convention of xterm, kitty, WezTerm). All buttons go through one `GestureDrag`.
- 2026-11-23 Keyboard text comes from `GtkIMMulticontext` "commit"; `key-pressed` only handles what the
  input method leaves (editing/function keys, Ctrl/Alt combinations).
- 2026-11-23 Row cache: one GSK render node per row, keyed by `RenderRow::fingerprint()`, dropped when the
  row leaves the screen; cleared on zoom. Selection and cursor are drawn on top, outside the cache.
- 2026-11-23 `st-core` also depends on `wezterm-surface` (same repository and commit) for the cursor types.
- 2026-11-23 Chrome: libadwaita (`AdwTabView`/`AdwTabBar`, `AdwToolbarView`) restyled with CSS, with our own
  title-bar strip instead of `AdwHeaderBar` (which centres tabs). Panes are nested `GtkPaned`.
- 2026-11-23 Key bindings follow Windows Terminal's defaults (list in README). Window shortcuts are read in
  the capture phase, before the terminal's own key handling.
- 2026-11-23 Settings file: Windows Terminal's `settings.json` format at `~/.config/smarterterm/settings.json`,
  read by the headless `st-settings` crate. No file is written by the app; without one, profiles are
  generated from the machine's shells. Mistakes fall back to defaults and are shown as toasts.
- 2026-11-23 Windows Terminal's 16 colour schemes are bundled (copied from its MIT `defaults.json`; `NOTICE.md`).
- 2026-11-23 One key-binding table (`st_settings::KeyBindings`, Windows Terminal's ids and defaults) drives all
  shortcuts; `TerminalView` has no shortcuts of its own. Keys are matched by the physical key's first-level
  symbol, so bindings are layout-independent.
- 2026-11-23 Each tab's last-focused pane carries the CSS class `active`; actions run while the focus is
  elsewhere (palette, menus) use it.
- 2026-11-23 Agent orchestrator: fork and port upstream `tools/wta` (pin `0fe42594d656`), Linux work as a thin
  platform layer — taken under the working agreement on spike B's evidence (about 600 changed lines build
  and run it; 3,025 of 3,121 tests pass; a chat turn worked against a mock agent). Szymon can overrule.
  (rejected: rewriting to the same design, estimated 20,000-27,000 lines and no test suite)
- 2026-11-23 The WTA fork is vendored in this repository — Szymon's choice. It sits in upstream's layout under
  `vendor/intelligent-terminal/`, outside the Cargo workspace, imported unmodified in one commit with local
  changes as later commits.
- 2026-11-23 LaTeX engine: RaTeX (`ratex-*` 0.1.16, MIT), per spike C; system LaTeX as an opt-in back end.
  (rejected: `mitex`+`typst`, broken as published and with two GPL traps; `mathjax_svg`, embeds V8 and
  downloads 151 MB at build time). In `st-rich` since 2026-11-24, with the KaTeX fonts (SIL OFL 1.1)
  bundled, as Szymon allowed.
- 2026-11-24 Control plane: a JSON-lines Unix socket per process (`st-proto`), served from the app for now
  (the daemon comes later), with `stctl` mirroring `wtcli`'s commands and JSON so the vendored WTA needs
  only its helper path changed. (alternative kept open: a native `SocketChannel` inside WTA, one
  connection instead of a process per request)
- 2026-11-24 Shell integration is injected through the shell's start-up options (`bash --rcfile`, zsh `ZDOTDIR`),
  never by editing dotfiles; on by default, `"shellIntegration": false` per profile. (rejected: an installer
  that writes a block into `~/.bashrc`, as upstream does on Windows)
- 2026-11-23 Szymon's working agreement: progress without asking, subagents welcome, commit locally at
  checkpoints, no pushing (in `CLAUDE.md`).
- 2026-11-23 Rust installed with rustup (stable 1.100) at Szymon's approval; apt's newest is 1.89.

## Gotchas
- `cargo fmt` reformats the existing code (there is no rustfmt.toml and the code is not in rustfmt's
  default style): format only new files, or not at all. Checked out again after it rewrote
  four files of st-rich on 2026-12-13.
- The GUI smoke test's settings-window steps wait for what they open (`xtest.py mark … settle`:
  much of the screen changed, then still for 0.5 s; a blinking cursor or a row lit up under the
  pointer does not count) and its file checks poll (`eventually`), since 2026-12-14. Elsewhere it
  still pauses for fixed times: under a heavy load (a load average over 10 from other programs) a
  check there can fail. Look at `uptime` before reading anything into such failures.
- A build from an empty `target/` runs the `*-sys` build scripts, which ask `pkg-config` for GTK,
  cairo and Pango: a Homebrew/Linuxbrew `pkg-config` first in `PATH` finds none of Ubuntu's `.pc`
  files. Build with `PKG_CONFIG=/usr/bin/pkg-config` then (incremental builds do not notice).
- After a clean, rebuild the vendored helper too (`tools/build-wta.sh --release`) before the smoke
  test: without any build of it the agent pane never opens, and about fifteen agent checks fail
  together (the first being "Ctrl+Shift+. opens the agent pane").
- Stop a background test by its task or exact PID, never `pkill -f` with a pattern: the pattern is
  also in the stopping shell's own command line, which it kills.
- The smoke test's `settings` turns Windows Terminal's questions (close several tabs, risky
  pastes) off unless the extra members name a `"warning.…"` key; a part that opens tabs must close
  exactly those (by pane id), or later parts run in another tab than they expect.
- After a command, the emulator's semantic zones end with an "output" zone (the blank rows below
  the prompt), so "the last zone is input" does not mean "at the prompt": the OSC 133 marks do
  (`typing_command`, between B and the next mark).
- The smoke test finds rows of the settings window by scrolling to the end of a page and clicking
  where a row then is. A group added to that page moves them, and one step of the wheel is not a
  fixed number of pixels (it follows the height of what scrolls, which a row of tabs changes): find
  the new place from a picture taken in the same state. Better, as the Model row is now found: the
  window's own search (Ctrl+F, type, click the one result at 450,132), which goes to the row and
  gives it the keyboard (Space opens a combo row's list). After a row with the focus is removed,
  Escape goes nowhere: close with the button.
- On Xvfb there is no window manager to give the keyboard back to a window when another closes:
  after a test closes a second window, `x focus X Y` gives it to the first, or keys go nowhere
  useful (here they went to the agent pane, and two agent checks much later failed for it).
- A tab dragged with synthetic X input on Xvfb (no window manager) leaves its row and never
  lands. Real drags are done in `tools/wayland-check.sh`: the headless shell's remote-desktop
  session moves its pointer (`NotifyPointerMotionRelative`, not accelerated) and presses buttons.
  Put the pointer in a known place from the bottom right corner: pushed into the top left corner,
  or into the left edge, it opens the overview.
- Where a dragged tab lands is decided by libadwaita (its tab rows, and a drop target on every
  `TabView` that takes a tab on a window's terminal) and by GTK's report of the end: on Wayland a
  drop refused by another program's window comes as `cancel(Error)`, the same as Escape, and only a
  drop on no surface (the shell's bar) gives the tab a window. A window that takes no drops at all
  (a bare GTK 3 or 4 window) counts as such a drop; one that takes only files, as the desktop's
  icons do, refuses it. `watch_tab_drags` turns that refusal into a new window.
- Every callback a pane has is wired by `wire_terminal` with the window's `TabView`, and the
  widget's `connect_*` replace the one before: a pane or tab that moves to another window must be
  wired again there (`move_pane_to`, `connect_page_attached`, `restore_kept`).
- A settings-written action's default palette title must not start with the title of a list
  action plus a colon: the palette ranks what stands before a colon as a whole title, so
  "Colour scheme of the pane: Campbell" beat "Colour scheme of the pane…" for the same words.
- A window that leaves its own background out (`window.smarterterm.translucent`, for a profile
  with `opacity` under 100) takes the header bar's and the tab row's background with it: they
  have none of their own and show the window's. They get `@window_bg_color` back in the style.
  A picture of the whole screen did not show this (another window's bar was behind); the
  window's own picture laid over magenta did.
- GNOME Shell 46 takes screenshots over D-Bus only for callers that own one of a few names
  (`org.gnome.Screenshot` among them) and has no `--unsafe-mode` switch. On a private session bus
  a test can take that name itself and then call `org.gnome.Shell.Screenshot.Screenshot`.
- Run `tools/gui-smoke.sh` with nothing else heavy going: a run on the release build that shared
  the machine with `cargo test` and `cargo clippy` failed one check ("a failed command gets a red
  mark beside it") that passed six times out of six alone and in the next whole run.
- A shell script is read as it runs: editing `tools/gui-smoke.sh` while a run of it is going makes
  that run read lines from the wrong place (it failed with "to: command not found" halfway). Leave
  the script and the binaries alone until the run has ended, or copy the script first.
- A display number may be taken by another program on the machine (an Xephyr or Xvfb of some other
  work): look in `/tmp/.X11-unix` before choosing one for a test run, and never send keys to a
  display this run did not start.
- `stctl screenshot` writes a picture with an alpha channel: ImageMagick's text form of a pixel is
  `(r,g,b,a)`, not `(r,g,b)` as for a picture taken with `import`.
- A menu opened from its button has its first entry selected already: Return takes it, Down
  moves on to the second.
- "Show the profile menu" (`Terminal.OpenNewTabDropdown`) is not in the command palette on
  purpose; its key is Ctrl+Shift+Space.
- On Wayland a program cannot bring its own window to the front: `present()` without an activation
  token from the desktop does nothing visible under GNOME Shell (the window stays behind, and GTK's
  own token, asked for with no recent input, is refused). A window newly shown is put in front, so
  the quake window is hidden and shown anew when it is asked for from behind without a token.
- A GTK 4.14 window hidden and shown again within a few hundredths of a second can end the program:
  GTK keeps the Wayland surface, GNOME Shell may still hold its last picture, and the new
  `xdg_surface` is refused ("already has a buffer committed", shown only with `G_MESSAGES_DEBUG=Gdk`;
  otherwise just "Error 71 (Protocol error)"). Unrealizing the hidden window (`WidgetExt::unrealize`)
  drops the surface and rules it out; a pause only makes it rarer. `hide_quake` does this.
- GTK's `is_active` comes from the keyboard entering the window, not from the compositor's
  "activated" state: under a headless GNOME Shell no window is ever active until the seat has a
  keyboard (a remote-desktop session of mutter's gives it one; `tools/wayland-check.sh`).
- The command palette offers, among actions that answer the typed words equally well, the one listed
  first in `Action::palette()`: a new action whose title contains the words of an old one's
  ("close", "tab") must be listed after it, and tests that pick actions by typing depend on it.
- `XDG_RUNTIME_DIR` on an SSH host goes away with the user's last login there, so anything that
  must be found again after a disconnect (the kept sessions' sockets) lives under the home
  directory instead. tmux uses `/tmp/tmux-UID` for the same reason.
- A remote command line for `ssh` runs in the user's login shell there, which may be fish or csh:
  keep to `"$HOME/..."`, `&&`, `>` and `exec`, and never rely on a pattern that may match nothing
  (`rm -f dir/x-*` is an error in fish and csh): run that as a command of its own.
- A Rust raw string `r#"..."#` ends at the first `"#`, which a JSON colour (`"#ff8800"`) contains:
  use `r##"..."##` in tests with colours.
- Without a window manager (Xvfb) GTK takes a few pixels of a window's default size for its own
  border, and `maximize()` does nothing. The keyboard follows the pointer only until a window is
  presented: GTK then sets the X focus on it, and it stays there wherever the pointer goes
  (`stctl focus-pane` does not move it either). `tools/xtest.py focus X Y` gives the keyboard to
  the window at a place, as a window manager would on a click.
- Tests with private directories deep under a scratch folder hit socket-path limits (about 107
  bytes): the control socket ("path must be shorter than SUN_LEN"), ssh's `ControlPath`, and tmux,
  which resolves a symlinked `TMUX_TMPDIR` to its long real path. Use a short real directory.
- `pgrep -f PATTERN` in a clean-up line matches the shell running that line (the pattern is in its
  own command line) and `kill` then ends the script. List with `ps` and filter, or kill by PID.
- OpenSSH's client reads `~/.ssh` of the account (passwd), not of `$HOME`: a test with a private
  `HOME` still reads the real `~/.ssh/config`. Give test hosts everything as options
  (`-i`, `-o UserKnownHostsFile=…`, `-o IdentityAgent=none`), never `-F` (a `-F` profile gets no
  sharing and no command of ours).
- **A line added inside a multi-line command in `tools/gui-smoke.sh`** (2026-11-28): `exec 9<file`
  put between the continued `VAR=… \` lines of `launch` ended the assignments there, so the app
  started with the session's own `DISPLAY`, `HOME` and D-Bus: one window on the real desktop for a
  quarter of an hour. `launch` now exports the isolating variables on lines of their own. After
  editing that function, check the first check passes before leaving a run alone.
- **The smoke test under load** (2026-11-28): with two cold `cargo build`s running beside it (load
  average 14) two settings-window checks failed, and passed again once the machine was quiet. Do
  not run it next to subagents that are compiling.
- Speed is only meaningful in the release build: `seq 1 3000000` takes 86 s in a debug build and 1.7 s in
  release (the emulator is some 50 times slower unoptimised). The scratch harness and `gui-smoke.sh` use
  debug by default; `PROFILE=release tools/gui-smoke.sh` for anything about speed.
- The engine keeps the kitty keyboard flags a program sets but does not encode keys for them: `Emulator::key_event`
  does, with `wezterm_input_types::KeyEvent::encode_kitty` for keys other than printable ones, and with our own
  `kitty_char_sequence` (written from the spec) for printable keys, because `encode_kitty` sends letters as text even
  with flag 8 and reports releases of text keys without it. The widget keeps keys held by hardware keycode (a
  release's keyval depends on the modifiers still held) and forgets them when the focus leaves.
- A hosted pane's backend must go inert once its session has ended or been taken over (`ours` flag in
  `hosted.rs`): the pane's normal close path calls `kill`, which would otherwise end a session that another
  window now shows. Window close calls `release`, not `kill`.
- After a test with hosted sessions, `sthost list` (with the test's `XDG_RUNTIME_DIR`) must be empty; hosts
  linger 10 s after their program ends.
- Tests that start the app must set `SMARTERTERM_TMUX_SOCKET` (private path): on 2026-11-24 a test run without
  it created a session on the user's default tmux server (cleaned up; night report). `tmux ls` on the default
  server afterwards is the check.
- tmux starts login shells: a scratch home for tests needs a `.bash_profile` that reads `.bashrc`.
- tmux decides pane sizes: a tmux pane's `TerminalView` has a fixed grid (`set_fixed_grid`) and the window only
  tells tmux the client size (`refresh-client -C`); `Backend::kill` is a no-op for such panes on purpose.
- `%window-pane-changed` can arrive before the `%layout-change` that brings the pane: remember it per window.
- Gemini CLI reads its login from the keyring over D-Bus: in a test that cuts the session bus, give the
  agent alone the bus back (`env DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus gemini --acp`), or
  it fails with "API key not valid".
- The helper offers its action tools (`run_command_in_current_shell`, …) through an MCP HTTP server on
  127.0.0.1 named in `session/new`; an agent that does not advertise `mcpCapabilities.http` is not offered it.
- Gemini CLI connects to that server only when the **session's** folder (the `cwd` in `session/new`, not
  the process's own directory) is one it trusts, and says nothing when it skips it. The app passes the
  pane's folder (`--agent-source-cwd`); a pane's shell starts in `$HOME`, so a test with a scratch home must
  `cd` into a trusted folder before opening the agent pane. `gemini --acp --debug` prints what it does
  with the server on stderr, but only when it exits. Opening the agent pane with Gemini in a folder it
  does not trust shows a notice (`ResolvedAgent::folder_warning` in `st-settings`, which reads Gemini's
  own trust file by Gemini's rule: the longest matching path decides). A test whose app has a scratch
  home needs `GEMINI_CLI_TRUSTED_FOLDERS_PATH` pointing at the real file, or the notice always shows.
- Test real agents through their **built-in** ids (`"acpAgent": "claude"`), not as custom commands: a custom
  agent skips the helper's install check, which is how a Windows-only lookup (`claude.exe`) got past the night
  run. With a scratch home, put wrappers named `npx` and `gemini` first on `PATH` that restore `HOME` and the
  session bus for the agent only.
- `st-tmux`'s real-tmux test `a_replayed_pane_looks_like_the_original` failed once on 2026-11-24 with the
  machine busy and passed three times straight after: it depends on timing. Re-run before believing it.
- `stctl screenshot` has nothing to save while the window is hidden (covered, minimised, other workspace):
  on Wayland GTK does not draw such a window. Ask for the window to be in front.
- The app runs `target/release/wta` when it exists, before `target/debug/wta`: a helper change is not
  tested through the app until `tools/build-wta.sh --release` has run.
- To see what an agent does with the helper's tools without the GUI: drive `gemini --acp` by hand over
  stdio with a logging stand-in for the MCP server (the scripts were scratch; the method is in the night
  report of 2026-11-24, follow-up).
- `stctl listen --event` takes one event name; a second replaces the first.
- An agent upstream's registry does not know (Grok) must be given to the helper as `custom:<id>`.
- Python reads `PYTHONSTARTUP` without setting `__file__`; the script's directory comes in
  `SMARTERTERM_PYTHON_DIR`. IPython turns formatters on only when `active_types` is assigned, not appended to.
- The engine reports how much of an image's last row and column is covered as per-cell padding
  (`ImageCell::padding`); ignoring it stretches the remainder over the whole cell.
- GUI tests must not reach the real desktop through D-Bus either: the harness sets
  `DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent/bus` (the app then warns once and runs without it).
  Never test notifications or link opening against the real session bus.
- `cargo test` does not rebuild `target/debug/smarterterm`; run `cargo build --workspace` before a GUI check.
- The synthetic-mouse helper's `click X Y N` is N left clicks, not button N; a right click is
  `move X Y down 3 up 3`.
- A popover parented to `TerminalView` must be presented from its `size_allocate`, and a context menu is
  opened on button release, not press (GTK otherwise warns about broken active-state accounting).
- The settings in force are `window::current_settings()`; never capture an `Rc<Settings>` in a closure
  that outlives the call, or it misses reloads.
- Always build the helper with `tools/build-wta.sh`: a plain `cargo build` there shows upstream's product name.
- Vendored sources differ in line endings (`build.rs` is CRLF, most are LF): edit them without changing that,
  or the diff becomes the whole file.
- The helper publishes events by running the tool in `WT_WTCLI_PATH` (`stctl publish --stdin --existing-only`),
  one process per event; its log (`~/.local/state/smarterterm/IntelligentTerminal/logs/`, `WTA_LOG=debug`)
  says so when that fails.
- Testing a real agent with a scratch `HOME`: make it a custom agent whose command restores the real one,
  `"acpCustomCommand": "env HOME=<the real home> gemini --acp"`, so only the agent sees the real credentials.
- The helper is the authority on a tab's fix state (`autofix_state` events, by tab id); the status bar only
  falls back to the pane's own last exit code when the helper has said nothing.
- `wezterm-term` delivers replies (to DA1 etc.) and encoded keys on its own writer thread, after the call
  returns. Tests must wait on a channel, not read a buffer straight after.
- `Screen::visible_lines()` in `wezterm-term` is test-only; use `phys_range` + `lines_in_phys_range`.
- `ColorAttribute` lives in `wezterm_term::color`; `CursorVisibility` and `CursorShape` come from `wezterm_surface`.
- wezterm key codes have no Enter/Tab/Backspace/Escape/Delete variants: they are `Char('\r')`, `'\t'`,
  `'\u{8}'`, `'\u{1b}'`, `'\u{7f}'`.
- For printable keys GDK's keyval is already the shifted character: drop the shift modifier before encoding.
- Writing text over cells that show an image removes the image from those cells (correct terminal
  behaviour; it looked like a kitty placement bug in a test that printed beside the image with `C=1`).
- GTK's click gesture is cancelled once the pointer moves, so drag selection uses `GestureDrag` and the
  click gesture only counts presses.
- `KeyCode::Composed` is not encoded by `wezterm-term`'s `key_down`; typed text is sent one `Char` at a time.
- bash highlights pasted text in reverse video (readline's active region): that is bracketed paste working.
- Xvfb's keymap has no compose key; `xmodmap -e "keycode 135 = Multi_key"` adds one for tests. The window
  seems to have focus from the start under Xvfb, so the unfocused cursor could not be captured.
- `wezterm-term` starts with the title "wezterm"; `Emulator::title()` reports that as empty.
- A `GtkPaned` logs "Error finding last focus widget" if a focused child is removed while the window's
  focus points elsewhere; `panes::drop_focus` clears the window focus first. Calling
  `paned.set_focus_child(None)` yourself triggers the same warning.
- `adw::Bin::set_child` needs `adw::prelude::*` (it is `BinExt`), not just the GTK prelude.
- For GUI tests, set `XDG_CONFIG_HOME` to a scratch directory with a `smarterterm/settings.json` whose default
  profile runs `bash --norc --noprofile` and which hides the generated profiles; otherwise the app reads the
  real `~/.config` and runs the real shell start-up files.
- `#[serde(untagged)]` loses the line number of an error inside the value; `RawProfiles` has a hand-written
  `Deserialize` for that reason.
- WTA's tests must run with a scratch `HOME` and no `XDG_CONFIG_HOME`/`XDG_*` overrides: its hook-installer
  tests expect the default locations under the home directory (19 extra failures otherwise).
- The vendored crate's `target/` grows to about 7 GB after a test build; it is git-ignored.
- Upstream WTA on Linux: its `rust-toolchain.toml` pinned a Microsoft-internal channel (use `cargo +stable`);
  `build.rs` reads `dep/telemetry/ProjectTelemetry.h` outside the crate; and it launches any program
  without `.exe` through `cmd /c`, a Windows assumption only visible at run time.
- Unix socket paths are limited to about 107 bytes: tests must use a short `XDG_RUNTIME_DIR` (the session
  scratch directory is too long; `/tmp/claude-1000/strt` works).
- `TerminalView` must store a new title before calling the title callback, which reads `title()`.
- `stctl listen` must flush after every line: its output is a pipe, not a terminal.
- A program started with `cargo run` passes cargo's variables on; `st-pty` strips them (`RUSTUP_TOOLCHAIN*`,
  `CARGO_PKG_*`, …) and removes cargo's entries (the `target` directory, rustup's toolchains) from
  `LD_LIBRARY_PATH`, so neither reaches the user's shells. `CARGO_HOME` and `RUSTUP_HOME` are left alone.
- With two smarterterms running, `stctl` outside a pane needs `SMARTERTERM_SOCKET`; inside a pane it is set.
- `cargo install --path crates/stctl` copies the binary: after changing `stctl`, reinstall with `--force`.
- bash: an array subscript in `PS0` (`${x[$((ran=1,0))]}`) is evaluated in the shell itself, which records
  "a command ran" without a DEBUG trap. `PS0` and `PS1` understand `\033` and `\007`.
- Test harness: never truncate a file another process is appending to with its own offset (the listener's
  output); count lines instead. And a shell function called inside `$( )` cannot update the caller's variables.
- Tab ids are creation-order identifiers and stay with a tab when it is dragged; they are not positions.
- Clipboard checks on Xvfb: `xclip -o -selection primary|clipboard` with `DISPLAY=:<n>` while the app runs.
- Image protocols need the pixel size of the grid in `TerminalSize`, or images get no cells.
- On Linux, reading a PTY master returns EIO (not EOF) once the child has exited: treat it as end of output.
- Xvfb has no GPU: run with `GSK_RENDERER=cairo`; the `libEGL warning: DRI3` lines are harmless.
- Under Xvfb with no window manager, click the window once (XTest) before typing so it has focus.
- The first build clones the whole WezTerm repository (about 1.5 minutes); a release build of the app takes ~80 s.
- `wezterm-term` pulls a second git source: `wez/finl_unicode` (branch `no_std`, permissive). Both git
  sources are listed in `deny.toml`; any other git source fails `cargo deny check`.
- cargo-deny counts a git dependency without `version` as a wildcard: keep `version = "0.1.0"` on `wezterm-term`.
- WezTerm's own licence allow-list includes LGPL-2.1 and MPL-2.0 for parts we don't use; ours rejects both.
- Upstream's agent pane is a ratatui TUI in a terminal pane, not native widgets; the C++ side does not speak ACP.
- Pan-Maciek/LaTeRm has no licence file: idea only, no code.
- Microsoft/agent-vendor names and logos are trademarks: own artwork only.
- Shells started before the rustup install need `. ~/.cargo/env` to find `cargo`.

## Key paths & commands
- `crates/st-core/src/lib.rs` — `Emulator` (feed, `frame()` with image slices and cursor shape, `key_down`, `type_text`,
  `paste`, `mouse`, `text_between`, `word_at`, scrollback, zones, `Options`/`Palette`); 28 tests.
- `crates/st-pty/src/lib.rs` — `spawn`, `Pty`, `Command`; 5 tests running real programs through a PTY.
- `crates/st-gtk/src/lib.rs` — `TerminalView` widget: PTY reading, keys and input method, mouse (selection and
  reporting), copy/paste, scroll, zoom, resize. `crates/st-gtk/src/render.rs` — painting: row cache, text, images,
  selection, cursor, preedit. No automated tests yet; checked by screenshots.
- `crates/st-settings/src/` — `Settings::load()`/`parse()`, `Profile`, `ColorScheme`, generated profiles, `jsonc.rs`,
  `default-schemes.json`, `actions.rs` (`Action`, `KeyChord`, `KeyBindings`); 16 tests.
- `crates/st-proto/src/lib.rs` — the control protocol: `Request`/`Response`, socket location, blocking `call()`.
- `crates/stctl/src/main.rs` — the `stctl` command (wtcli-compatible).
- `crates/st-app/shell-integration/` — `bash.sh`, `zsh/.zshenv`; `crates/st-app/src/shell_integration.rs` writes them
  to the runtime directory and decides when to inject them (4 tests).
- `crates/st-app/src/control.rs` — the socket server: 14 request handlers, `subscribe`/`send_event`, `emit()`.
- `crates/st-app/src/` — the `smarterterm` binary: `main.rs` (arguments, settings), `window.rs` (window, title bar,
  tabs, profile menu, `run()` for actions, key lookup), `palette.rs` (command palette), `panes.rs` (pane tree). `cargo run -p st-app [-- -e PROGRAM ARGS]`.
- `tools/xvfb-shot.sh <display> <seconds> <out.png> [program]` — run on a private Xvfb display and screenshot
  (verified 2026-11-23). Synthetic keys: `python3 -I ~/src/waypointz/tools/xdo.py` with `DISPLAY=:<n>` (XTest; xdotool is not installed).
- `crates/st-app/src/agent.rs` — finding and starting `wta` (master and helpers) and their environment;
  `crates/st-settings/src/agent.rs` — the agent settings and the known agents.
- `tools/build-wta.sh [--release]` — builds the vendored helper with our product name.
- `tools/gui-smoke.sh [display]` — the whole app on Xvfb, 298 checks; `tools/xtest.py` — its synthetic keyboard
  and mouse (use it for new GUI checks instead of ad-hoc scripts).
- `crates/st-tmux/` — tmux control mode: `Parser`, `Layout`, `Session`, `Snapshot`/`PaneState::replay`;
  `crates/st-app/src/tmux.rs` — the session as tabs and panes (worker thread, layouts to `GtkPaned`s).
- `crates/st-session/` — `sthost`, `attach`, snapshots (`st_core::Emulator::snapshot`);
  `docs/research/spike-d-session-host.md`; `crates/st-app/src/hosted.rs` — panes on hosted sessions.
- `data/` (icon, desktop entry), `tools/install-local.sh` (per-user install, not run for Szymon).
- `crates/st-rich/` (`render_math`, `render_markdown`), `crates/stex`, `crates/stmd`.
- `crates/st-app/src/`: `sidebar.rs`, `search.rs`, `layout.rs` (saved window), `shell-integration/python/`.
- `crates/st-settings/src/edit.rs` — `edit::set(text, path, value)`: one value changed in the settings text,
  the rest untouched; `crates/st-app/src/prefs.rs` — the settings window built on it.
- `cargo test --workspace` (361 pass) · `cargo clippy --workspace --all-targets` (clean) · `cargo deny check` (all ok)
  · `cargo run --release -p st-core --example throughput` — all verified 2026-11-23.
- `vendor/intelligent-terminal/` — upstream's WTA: `VENDORED.md` (source, local changes, how to build and test),
  `linux-failing-tests.txt` (the 90 tests still failing on Linux), `tools/wta/` (the crate).
- `docs/research/spike-b-wta-on-linux.md` (+ `spike-b/`: the port patch, a mock ACP agent for tests, the TUI
  capture, the failing-test list) — reuse of upstream's agent orchestrator.
- `docs/research/spike-c-latex-engines.md` (+ `spike-c/` sample images) — the LaTeX engine comparison.
- `docs/research/initial-research.md` — research, licences, milestones, decisions; section 18 has the spike results.
- `docs/screenshots/` — test pattern, bash session, inline images, selection; all from Xvfb runs.
- Upstream: https://github.com/microsoft/intelligent-terminal (MIT, v0.3.3213 on 2026-11-19).

## Done (recent)
- 2026-12-31: the local model can be a model another program already has loaded, on another
  Ollama: `"acpOllamaHost"` (and an "Ollama address" row in the settings window, which lists that
  Ollama's models; `stlocal --host`). Without `--num-ctx`, `stlocal` asks `/api/ps` and uses the
  loaded context and never shortens `keep_alive`, so Ollama does not load the model a second time;
  `think` is sent as false unless `--think`. Tried with Qwen4 35B-A3B (3-bit) on a second Ollama
  service: 1.4 s for a question that lists a folder, the same copy kept loaded. 535 unit tests,
  298/298 GUI smoke checks, clippy clean.
- 2026-12-14 The smoke test's settings-window checks no longer depend on timing: `tools/xtest.py`
  has `mark` and `settle` (wait for a dialog or page to open or close and be drawn), the file
  checks poll, the Model row is found through the window's search instead of by scrolling, and the
  check for a host without the session helper waits for its notice. Runs under a load average of
  17 to 23: 296 and 297 of 298 (the failures outside the settings window, the second one fixed);
  then 298 of 298. This also confirms the 2026-12-13 tests and tidying round.
- 2026-12-13 Tests and tidying: unit tests for how a profile becomes its terminals' options
  (`options_for`, every cursor shape, the unfocused look), web-address encoding, the sidebar's words
  for a program's state, the settings window's shortcut rule, free names, scheme copies and preview
  markup, the agent helper's options, the control socket's parameters, and st-gtk's text slices,
  window sizes and block selections. `options_for` builds the emulator options in one place for
  both looks; `free_name` lost an unused parameter; 18 redundant clones and 3 redundant field
  names went. Unit tests, clippy (no warnings) and `cargo deny` pass. The GUI smoke test was run
  twice under a load average of 14 to 18 from other work on the machine: 288 and 290 of 298, the
  failures mostly the settings window's fixed-coordinate clicks, a different set each run, no
  panic in the log. To be rerun on a quiet machine.
- 2026-12-13 `stspark`, sparklines: a row of numbers as a chart the size of a word, an inline image
  as `stex` prints formulas (`st_rich::sparkline`, drawn with tiny-skia): a line with a light area
  and a dot on the last value, or `--bars`; `--rows`, `--width`, `--min/--max`, `--color`; `--text`
  writes block characters for any terminal; `--follow` redraws in place as numbers come (clears its
  cells with ECH first: images with transparent backgrounds pile up in a cell otherwise). Checked by
  unit tests and a screenshot on a private Xvfb display (`docs/screenshots/sparklines.png`). In the
  package and `install-local.sh`. Not yet in `stmd` or the Python prompt. Also: the open questions of
  2026-11-29/30 that Szymon answered are in `DECISIONS.md`; "Search the web" defaults to Google
  (the smoke test's check was changed to match but the smoke test was not rerun); `serde_json`
  1.0.157 and `pin-project-lite` 0.2.19 for new advisories.
- 2026-11-30 (late morning, unattended) About thirty more Windows Terminal settings read (global:
  copyOnSelect, wordDelimiters, trimPaste, warning.multiLinePaste/largePaste/confirmCloseAllTabs,
  newTabPosition, rowsToScroll, focusFollowMouse, experimental.detectURLs, alwaysShowTabs,
  disableAnimations, showTerminalTitleInTitlebar, tabWidthMode, useTabSwitcher; per profile:
  tabTitle, suppressApplicationTitle, bellStyle, intenseTextStyle, snapOnInput, dragDropDelimiter,
  answerbackMessage, experimental.repositionCursorWithMouse). `st_gtk::Behaviour` carries the
  pane-level ones; `st_settings::Interaction` the global ones. Defaults that differ from Windows
  Terminal's are in OPEN-QUESTIONS.
- 2026-11-30 (morning, with Szymon) 0.1.8: a tab let go on the desktop or on another program's
  window gets a window of its own (Szymon found on 0.1.7 that only the shell's bar and other
  windows' tab rows took one; the desktop's icons refuse the drop, see Gotchas), and an About box
  (`Terminal.OpenAboutDialog`, `openAbout`, in the menu and the palette), and Windows Terminal's
  `experimental.retroTerminalEffect` (scan lines and a glow, plain GSK nodes, any renderer). Three real drags in
  `tools/wayland-check.sh` (18 checks), the About box in `tools/a11y-check.sh` (20 checks).
- 2026-11-30 (early morning, unattended) A window's name (0.1.7): `Terminal.OpenWindowRenamer` and
  `renameWindow` with a name (a launch); shown as the header bar's subtitle (not with the tabs in
  the title bar), in `stctl list-windows` (`name`) and in the pane-move list.
  Package `target/deb/smarterterm_0.1.7_amd64.deb` (smoke 289/289 on debug and release, Wayland
  15/15, screen reader 18/18); not installed, Szymon is on 0.1.1.
- 2026-11-30 (night, unattended) Endpoints of one's own end to end (0.1.6). The helper reads a
  provider's key from the Secret Service (vendored local change 12); smarterterm passes a model
  `custom:PROVIDER:MODEL` as the helper's `--custom-model-selection` (it was not passed at all
  before, so a provider in the settings was never used) and keeps it off the agent's own command
  line; the settings window's "Endpoints of your own" lists, adds (key into the keyring through
  `st-app/src/secrets.rs`, plain gio D-Bus) and removes them, and "Use" sets `acpModel`.
  `tools/secret-service-check.sh`: smarterterm stores, the helper reads, `secret-tool` agrees, in a
  private GNOME Keyring. Not tried: a locked keyring (GNOME's password question), and a real
  Copilot or OpenCode session on such an endpoint (neither is installed here).
- 2026-11-30 (night, unattended) Windows Terminal's remaining actions that fit, and windows.
  `adjustOpacity` (palette, Ctrl+Shift+wheel; Ctrl+wheel is the font size now), `closeOtherPanes`,
  `quit`, `tabSearch`, `setFocusMode`/`setFullScreen`/`setMaximized`, `toggleReadOnlyMode` (a
  "Read-only" pill, input turned away with a notice), `restartConnection`, `restoreLastClosed`
  (the last ten closed tabs and panes, a pane in a tab of its own), `searchWeb` (with
  `searchWebDefaultQueryUrl`, DuckDuckGo by default), `openCWD`, `exportBuffer` (dialog, or a
  `path`), `setColorScheme` and a scheme list for the pane (kept over settings reloads), `wt` and
  `newTab`/`splitPane` with words of their own (`KeyBindings::launches`, `Action::Launch`), and the
  newer settings format with user ids (`"actions"` with ids, `"keybindings"` binding them).
  Windows: a pane to another window's tab or a new window, a tab to a new window, tabs dragged
  between windows or out of them (wiring on arrival). `stctl list-panes` reports `read_only` and
  `opacity`. Version 0.1.5.
- 2026-11-30 (night) Translucency. A profile's `"opacity"` (0 to 100, also in
  `unfocusedAppearance`) draws the pane's background colour that much; text, coloured cells and
  the bars stay solid. The terminal widget fills its background with that alpha, and a window
  gets the style class `translucent` (its own background left out) only while some profile has
  an opacity under 100, so every other window is as before. `useAcrylic` is read and ignored.
  Checked under the private headless GNOME Shell: a red window seen half as bright through a
  black pane of opacity 50, and hidden again when the setting goes back to 100 without a restart
  (`tools/wayland-check.sh`, now 15 checks). Version 0.1.4 and its package
  (`target/deb/smarterterm_0.1.4_amd64.deb`, built, not installed; 0.1.2 and 0.1.3 were never
  installed). Checked: 501 unit tests, lints, `cargo deny`; the smoke test 256 of 256 on the
  release build (the debug build ran only the new part of it); the Wayland check 15 of 15 on
  both builds; the screen-reader check 18 of 18. Not seen on the real desktop, and not tried on
  X11 with a compositor.
- 2026-11-29 (late evening) A pane moves into another existing tab. "Move the pane to another tab"
  in the palette (`Terminal.MovePaneToAnotherTab`) lists the other tabs (the palette as a list
  again, like the suggestions and the tab list), and Windows Terminal's
  `{ "action": "movePane", "index": N }` names the tab outright (`Action::MovePaneToTab`; a place
  past the last tab is a tab of its own). The pane joins the tab beside the pane that was active
  there, halving that pane's longer side; a tab left empty closes; tabs of a tmux session are
  neither source nor target. `panes::split` now places the divider once the split has a size
  when the pane it halves was never laid out (a tab not yet in view). Version 0.1.3 and its
  package (`target/deb/smarterterm_0.1.3_amd64.deb`, built, not installed; it takes the place of
  0.1.2, which was never installed). Checked: 501 unit tests, lints, `cargo deny`, the smoke test
  254 of 254 on the debug and on the release build. Not tried on the real desktop.
- 2026-11-29 (evening) Six items off the README's "Still missing" list.
  Copying as Rich Text Format: `"copyFormatting"` takes `true`/`"all"`, `"html"`, `"rtf"` or a list;
  `Emulator::rtf_between` beside `html_between`, both over one walk of the styled runs; offered as
  `text/rtf` and `application/rtf`.
  Fragments: `smarterterm/fragments/PROGRAM/*.json` under `$XDG_DATA_HOME` and `$XDG_DATA_DIRS`
  add profiles (after the user's own, before the SSH hosts), change existing ones (`updates`), and
  add colour schemes and palette actions (without keys); the user's file goes over all of it and
  `disabledProfileSources` turns a program off. They are read with the settings, not watched.
  A tab's own colour: "Tab colour" in the palette (`Terminal.OpenTabColorPicker`) and "Colour…" in
  the tab's menu, twelve on offer or any `#RRGGBB`; kept with the window's layout.
  `"tabSwitcherMode"`: `"mru"` and `"inOrder"` open the command palette as a list of tabs that
  Ctrl+Tab walks while Ctrl is held; the default stays `"disabled"` (see OPEN-QUESTIONS).
  `"newTabMenu"`: `profile`, `separator`, `folder`, `matchProfiles` (regular expressions that cover
  the whole text), `remainingProfiles`, `action`; in `st-settings/src/newtab.rs`.
  `unfocusedAppearance`, with `foreground`, `background` and `cursorColor` for a profile too: the
  terminal widget keeps both looks and shows the one that goes with having the keyboard.
  Also: the README no longer lists session helpers for other kinds of machine as missing (they
  were built on the afternoon). Not done: translucency, always on top, moving a pane into another
  existing tab. None of this has been tried on the real desktop. The RTF was read back by
  LibreOffice (headless, private profile) with its font, size, colours, styles and an emoji
  intact, and by pandoc; a paste into a word processor on the desktop has not been seen.
  Version 0.1.2 and its package (`target/deb/smarterterm_0.1.2_amd64.deb`) carry all of it.
  Checked: 501 unit tests, lints, `cargo deny`; the smoke test 252 of 252 on the debug build and
  on the 0.1.2 release build (after the one flaky run above); `tools/a11y-check.sh` 18 of 18;
  `tools/wayland-check.sh` 12 of 12 on the release build. `tools/ssh-trial.sh` was not run (none
  of what it covers changed).
- 2026-11-29 (afternoon) The quake window comes forward when asked for from another program.
  Szymon ran `stctl quake` from another program's terminal and got "shown" each time with nothing
  coming to the front. Reproduced under a private headless GNOME Shell 46; `toggle_quake` now hides
  the window and shows it anew when it is on view, not in front, and no activation token came with
  the request. The first way of doing that ended the program about one time in two (see Gotchas);
  the quake window's surface is now dropped on every hide, also for the hide that the next key press
  undoes. `stctl list-windows` no longer calls a hidden window focused. New: `tools/wayland-check.sh`
  (12 checks, with twelve toggles in a row). Not yet tried: the same from a GNOME custom shortcut on
  the real desktop (the path with a token is unchanged). Version 0.1.1 and its package
  (`target/deb/smarterterm_0.1.1_amd64.deb`) carry it; the installed 0.1.0 does not.
- 2026-11-29 (afternoon) Version 0.1.0 (Szymon: "Yes, 0.1.0"), after 0.0.1 since the first commit.
  It is the workspace version in `Cargo.toml`: `smarterterm --version`, `sthost version`,
  `TERM_PROGRAM_VERSION`, XTVERSION and the package's name all follow it. Agreed way on: a small
  bump for each package handed to him, so that `apt install ./…deb` is an upgrade and needs no
  `--reinstall`. Packages of older versions in `target/deb` are not removed by the script.
- 2026-11-29 (midday) The session helper for hosts of other kinds (Szymon: "Yes, build it").
  `tools/build-host-helpers.sh` builds `sthost` static (musl) for every such target rustup has,
  linked by Rust's own `rust-lld` (no cross compiler, no system package), into
  `target/host-helpers/sthost-linux-MACHINE`; `rustup target add aarch64-unknown-linux-musl` was
  run here at his word. `remote.rs`: `Helper.others`, `for_kind` (the host's `uname -sm` chooses;
  a static helper goes before this machine's own), `host_helpers()` (`SMARTERTERM_HOST_HELPERS`,
  `/usr/libexec/smarterterm/hosts`, `target/host-helpers`); the name on the host is a mark of
  all the helpers of the build. `tools/build-deb.sh` packs them. Two smoke checks with stand-in
  hosts (another kind gets its helper; an unknown kind is told so and gets nothing). Not run: the
  ARM program itself (no ARM machine or emulator here). Also his rule of the day: nothing of his
  own setup in what may be shared (`DECISIONS.md`); host names and paths were taken out of the
  notes. Commits before this one still have them, and one commit message names a host: to be
  cleaned (history rewritten) before the repository is first shared, if he wants.
- 2026-11-29 (night, unattended) Hosts, quake mode and a round of parity features. Details and how
  each was checked: `docs/NIGHT-REPORT.md`; defaults taken: six rows in `docs/OPEN-QUESTIONS.md`.
  - `tmuxSession` (profile; `true` or a session name): a host's profile opens in its tmux session,
    chosen again it adds a window; a lost connection is taken up again when the host answers
    (`tmux::await_host`: a thread opens a TCP connection to the address `ssh -G` names, 2 to 30 s
    apart, for a day; `KEEPALIVE` options make `ssh` notice silence). `HostGateway` is keyed by
    host and session.
  - `hostSessions` and "Attach to kept sessions on this host" (`st-app/src/remote.rs`): `sthost`
    on the host (`sthost on-host attach|list|kill|version`, sockets in
    `~/.local/state/smarterterm/sessions`, `SMARTERTERM_SESSIONS_DIR` for tests), reached through
    `ssh -T -o BatchMode=yes`; the client protocol runs over a `UnixStream::pair` bridged to ssh's
    pipes (`st_session::attach_over`). Installed only by the "Install It" button, to
    `~/.local/share/smarterterm/sthost-<FNV hash of the binary>`, same `uname -sm` only.
  - `?task` sends the pane's folder, last exit code and last 30 lines, secrets hidden
    (`st_settings::hide_secrets`, `secrets.rs`); `taskContextEnabled` turns it off.
  - Quake mode: `stctl quake`, `smarterterm --quake`, `Terminal.QuakeMode`; one quake window per
    process (`window::toggle_quake`), found by asking every live socket (`st_proto::live_sockets`).
  - Agent side: Alt+V image paste (vendored change 11: the helper asks `stctl clipboard-image`),
    sidebar "Agents" filter and "Recent agent sessions" (`wta sessions list|activate` through
    `agent::master_query`), the "Agent" badge (`TerminalView::set_badge`), scrollback restored with
    a layout (`layout::save_text`, `TerminalView::text_snapshot`/`show_restored`,
    `restoreScrollback`).
  - Windows Terminal's own: focus mode (`AdwToolbarView::reveal-top-bars`), pane zoom
    (`panes::zoom`), broadcast input (`TerminalView::connect_typed`/`type_input`), `sendInput`
    snippets (`KeyBindings::snippets`, `Action::SendInput(index)`), mark mode
    (`TerminalView::toggle_mark_mode`, Ctrl+Shift+M), pane swap, split turning, pane to its own
    tab, tab moving, closing other tabs, `launchMode`, `initialCols`/`initialRows`,
    `copyFormatting` (`Emulator::html_between`), `backgroundImage`, `tabColor`.
  - Second batch the same night: `startupActions` and the command line's `new-tab ; split-pane ;
    focus-tab` (`st_settings::startup`, `window::run_startup`), block selection with Alt+drag
    (`imp.block`, `block_of`), `font.weight`/`axes`/`features` (`Font::description`,
    `feature_settings`; features go into every layout as a Pango attribute).
  - Quake settings: `quakeHeightPercent`, `quakeHideOnFocusLoss` (`is-active` of the window).
  - Third batch: "Suggestions" (`Terminal.Suggestions`: `TerminalView::recent_commands`, shown in
    the palette's box through `CommandPalette::open_with`; a suggested command is
    `Action::SendInput` from `SUGGESTED_FROM` up), a sessions button in the status bar.
  - The command palette ranks what was typed (exact, leading, in one piece, then words): with
    "Close the other tabs" in the list, "close tab" had started to mean it.
  - `stctl`: `quake`, `press-button`, `sidebar`, `clipboard-image`; more fields in `list-windows`,
    `list-tabs`, `list-panes`. `tools/ssh-trial.sh`: both kinds of host sessions over real OpenSSH
    against a private sshd.
- 2026-11-28 (night) The connection's tab of a tmux session on a host is hidden (Szymon, on seeing
  it on a host of his: yes to hiding it). It is a tab while `ssh` logs in; when the session's tabs show
  it is taken out of its tab with its program running (`window::take_out`, `HostGateway` in
  `tmux.rs`, which holds the pane then). How it ends is said once both tmux's side and `ssh`'s exit
  code are known: 255 is a lost connection (a notice that stays, with "Attach Again"), anything
  else is tmux's own reason, and a session the user left by closing its tabs says nothing (its
  `ssh` is ended after 3 s if it hangs). 9 smoke checks for tmux on a host in all (156); run again
  over real OpenSSH against the private sshd: attach, break, notice, attach again, leave by
  "Close tab", no `ssh` left behind. Szymon's own first try on a Raspberry Pi of his (tmux installed there by
  him) showed the session; the hidden-tab build was installed on 2026-11-29 and he found it working there.
- 2026-11-28 (late evening) "Attach to tmux on this host" (`Terminal.AttachTmuxOnHost`; palette and
  main menu): Szymon chose tmux on the host over a remote helper of ours for sessions that outlive
  the connection. From a pane on an SSH host a new tab runs `ssh -t HOST tmux -CC new-session -A -s
  smarterterm` over the host's shared connection (`ssh::arguments_running`) and becomes the
  session's gateway, as a typed `tmux -CC` does (`tmux::attach_on_host`). A session already shown is
  only gone to; after the connection has broken, asking again attaches anew and closes the tab
  whose `ssh` ended. Refused with a message: a pane not on a host, a tab that already shows tmux, a
  host with a `RemoteCommand`, `tmuxControlMode` off. 7 smoke checks with a stand-in `ssh` that
  runs a private tmux (154), 1 unit test (471). Also run over real OpenSSH against a private sshd
  on 127.0.0.1 (scratch keys, `SetEnv HOME=… TMUX_TMPDIR=…` so nothing of the user's is touched):
  one login for the pane and tmux, typing and a split reach tmux there, the master killed with
  -9 leaves the session on the host, and attaching again brings back both panes and their text.
  `check` in the smoke test now prints what a failed comparison found.
- 2026-11-28 (evening) Hand-written `ssh` profiles are hosts, and `stctl split-pane` stays on the host.
  A profile whose `commandline` is `ssh`, options and one destination (`ssh -p 2222 me@box`) gets
  `Profile.ssh` like a generated one, with its options kept for every pane (`SshHost.options`,
  `SshConfig::host_of_command`, `Written::read` in `st-settings/src/ssh.rs`); a remote command, port
  forwarding, `-N`/`-T`/`-f`/`-W`, options after the destination or an unknown option leave it an
  ordinary profile; `-F` or own sharing options mean none of ours. `split_pane` on the control socket
  uses the host's profile when the request names neither a profile nor a command. 4 unit tests (470),
  4 smoke checks (147), all passing; clippy clean. Not tried against a real host.
- 2026-11-28 SSH hosts as profiles (M8; subagent, branch merged). Each concrete `Host` of
  `~/.ssh/config` (and its `Include`s) is a generated profile "SSH - host" (source
  `Windows.Terminal.SSH`, as Windows Terminal's generator; `disabledProfileSources` turns any
  generator off). Its panes and tabs share one connection (`ControlMaster=auto`, sockets in
  `$XDG_RUNTIME_DIR/smarterterm/ssh`, mode 0700, `ControlPersist=30`) unless the user's own
  configuration sets `Control*` for the host. A split, Ctrl+Shift+T or Duplicate Tab from such a pane
  stays on the host, in the folder its shell reported by OSC 7 when that can be quoted safely. Code:
  `st-settings/src/ssh.rs`, `st-app/src/ssh.rs`, `window.rs` (`command_beside`). Verified with a
  stand-in `ssh` (12 smoke checks) and against a private sshd on 127.0.0.1 with scratch keys: three
  sessions over one login. Defaults taken are in OPEN-QUESTIONS.
- 2026-11-28 Screen readers: selection and text attributes (M10; subagent, branch merged).
  `GtkAccessibleText` now answers `get_selection` (the part of the selection on the screen) and
  `get_attributes`/`get_default_attributes` (weight, style, underline, strikethrough, fg and bg
  colour, in GTK's attribute names), from new plain types in `st-core` (`TextRun`, `TextAttributes`,
  `Emulator::text_run_at`, `screen_selection`). `tools/a11y-check.sh` has 18 checks. Extents need
  GTK 4.16 (gtk4-rs gates them), so they wait. Not tried with Orca itself.
- 2026-11-28 Programs smarterterm starts get only stdin, stdout and stderr
  (`st_pty::inherit_only_stdio`: `close_range` with `CLOSE_RANGE_CLOEXEC` in `pre_exec`): the tmux
  client (which forks the server), `sthost` and the agent helper. Found on Szymon's desktop: a tmux
  server holding the terminal's GVfs and PulseAudio files. PTY children were already clean
  (portable-pty). 4 smoke checks, with a marker file the app is started holding.
- 2026-11-28 A pane closed in a tab that is not in view (through `stctl kill-pane`, or its program
  ending) no longer takes the keyboard: focus went to the hidden neighbour and typing reached no
  pane. `close_pane` now only notes the neighbour as that tab's active pane. 2 smoke checks.
- 2026-11-28 The `.deb` carries every crate's licence: `tools/crate-licences.py` (581 crates of the
  workspace's programs and the helper, from `cargo metadata` and the downloaded sources; standard MIT
  or Apache-2.0 text for the 28 crates published without a licence file) writes
  `/usr/share/doc/smarterterm/crate-licences.txt.gz`.
- 2026-11-28 Copilot and OpenCode, tried from a scratch npm install (not on `PATH`). OpenCode with a
  local Ollama provider works in the agent pane down to a suggested command running in the shell;
  `acpModel` reaches it over ACP. Copilot answers ACP and shows the sign-in screen with its device
  code; not tried signed in. `?task` hands them a task (`copilot -i`, `opencode --prompt`). A model
  now goes over ACP (`--acp-model`) for Claude, Codex, Grok and OpenCode and on the command line for
  Gemini and Copilot, as upstream's registry has it: `opencode acp --model` hung and Grok takes
  `--model` before `stdio`. Helper: local change 10 (finds `opencode` on Linux, `copilot login
  --device-code`).
- 2026-11-28 Images come back when a window re-attaches to a hosted session, history included: the
  snapshot ends with one APC string (`st-core/src/snapshot_images.rs`) holding each image's pixels once
  and every image cell's part, padding, layer and kitty ids; `Emulator::feed_snapshot` puts them back.
  Older windows ignore the string; no protocol change. Limits: 32 MiB of image data per snapshot,
  kitty's images-by-id list. 6 unit tests, 1 smoke check (a lime square survives closing the window).
  Szymon confirmed it on his desktop from the installed .deb (2026-11-28).
- 2026-11-24 tmux -CC typed in a pane (also at the end of `ssh -t`): its session opens as tabs, the pane
  becomes the gateway (a notice; Escape detaches; shell back afterwards). `st_core::control_mode::Gate`
  splits the pane's output; the keyboard is held back from the PTY meanwhile. Verified on Xvfb, also
  behind `script` (an extra PTY layer as ssh adds), a second -CC while one shows, and a killed client.
  5 smoke checks (61). Not tried over a real ssh connection.
- 2026-11-24 (evening) tmux flow control: `pause-after=10` on attach; a `%pause` is answered by `continue`
  and the pane's screen fetched again (`Update::Resynced`). Smoke check pauses the pane from outside.
- 2026-11-24 (evening) tmux output is taken in batches on the main loop (8 ms, one feed per pane per batch).
  A flood of 3 million lines in a tmux pane: 5 s in the release build, window responsive (plain pane: 1.7 s).
- 2026-11-24 (evening) Dragging the divider between tmux panes resizes them in tmux (`follow_divider` in
  `st-app/src/tmux.rs`: only a press-to-release drag counts, sent as `resize-pane -x/-y` on release).
- 2026-11-25 Failed-command marks: a red bar along the left edge of every failed command's rows, from its
  prompt to the row above the next one, with the exit code as its tooltip (`Emulator::failed_commands`, read
  again in `st-gtk` when a prompt starts, on resize and new options; drawn in `render.rs`). "Scroll to the
  previous / next failed command" (`Terminal.ScrollToPreviousFailedCommand` / `...NextFailedCommand`, command
  `scrollToFailedCommand`), no default keys. Profile setting `markFailedCommands` (on by default) and switches
  in the settings window. Szymon chose this over the earlier default of drawing nothing.
- 2026-11-27 A model on this machine (Szymon's request): `"acpAgent": "ollama"` and `"acpModel"` run
  `stlocal` (new crate): an ACP agent over Ollama's chat API that offers the model only the helper's MCP
  tools (stdio and Streamable HTTP; the helper's is HTTP). Never picked by itself; needs the model. Codex's
  adapter with Ollama was tried first and dropped (research doc §19). Checked with `gemma4:26b` on the
  RTX 3090: chat in 1.3 s, the failed-command card, Enter, the command ran. Smoke: a stand-in Ollama
  (`tools/fake-ollama.py`) and a stand-in `ollama` program; 3 checks (91).
- 2026-11-27 Tools of stlocal's own (`crates/stlocal/src/tools.rs`): `read_file`, `list_directory`,
  `search_files` (grep -E) without asking; `run_command_for_output`, `write_file`, `edit_file` only after
  ACP `session/request_permission`, which the helper shows as its card (`y`/`n`, a command can be allowed
  for the session). Commands: `bash -c` in the session's folder, stdin closed, 60 s, 24 KB of output.
  `--read-only` drops the last three. Checked with `gemma4:26b` in the app: a file question answered by
  reading the file, a git question by one allowed `git status`. `stctl` no longer panics when its reader
  goes away (SIGPIPE back to the default). Smoke: 4 checks (95).
- 2026-11-27 Per-tab "keep running" (upstream's "headless mode", `doc/specs/tab-keep-running.md`):
  `Terminal.ToggleKeepRunning` from the tab's right-click menu (new: `TabView` menu with keep / close), the
  main menu and the palette; a ↻ indicator on the tab. A kept tab closed (`Terminal.CloseTab`, the tab's ×,
  its window) is put aside in `st-app/src/kept.rs` with its widgets and programs alive, listed in the
  sidebar's "In the background" and restored into any window of the process (terminals re-wired to it);
  its last pane closing ends it. With session hosts, a kept tab's panes are released instead and become
  background sessions. The last window asks before closing while tabs are kept aside (no tray to return
  to, and each launch is its own process). `Terminal.CloseBackgroundTabs` ends them. `page_of` no longer
  calls `TabView::page` (it panicked for a tab not in the view). Smoke: 6 checks (124).
- 2026-11-27 Szymon's feedback on the installed package: the window looks like Ubuntu's Terminal (an
  `adw::HeaderBar` with new tab and profile menu, the tab's title, search and a main menu; a tab row under
  it with tabs sharing its width, shown at once when there are two); `"showTabsInTitlebar": true` keeps
  Windows Terminal's. The see-through window was ours: the builder's `css_classes` replaced GTK's
  `background` class, so the window painted no background (now `add_css_class`). Monokai is built in and
  the default scheme (`our-schemes.json`). Smoke clicks moved where the window's frame shifted them.
- 2026-11-27 Accessibility (M10): `TerminalView` has the Terminal role and implements `GtkAccessibleText` (the
  visible screen as text from `Emulator::screen_text`, the cursor as caret, characters/words/lines), told of
  changes at most every 100 ms after output (insert when text was appended, else remove and insert).
  `tools/a11y-check.sh` reads it over AT-SPI (private Xvfb and a private D-Bus session with only the
  accessibility bus). Not tried with Orca itself; no selection or text attributes yet.
- 2026-11-27 `tools/build-deb.sh`: a `.deb` from the release programs (commands in `/usr/bin`, `wta` in
  `/usr/libexec/smarterterm`, which `agent::locate` now also searches, launcher, icon, `copyright` with
  LICENSE, NOTICE and the font, tmux and Microsoft licences). Checked by unpacking it into a scratch root
  and running that smarterterm on Xvfb: its agent pane found the helper. Not installed; no lintian here.
- 2026-11-27 "Attach to screen" (`Terminal.AttachScreen`, `st-app/src/screen.rs`): `screen -ls` parsed, a picker
  when there are several, the session opened in a new tab with `screen -r` (`-x` if attached elsewhere).
  Tests run with a private `SCREENDIR` (CLAUDE.md), the smoke test too. M8's "screen discovery". Smoke: 2 checks.
- 2026-11-27 Several tmux sessions at once: `tmux.rs` keeps a map of clients by an id of ours instead of one;
  each client's update loop carries its id, calls from a pane find their client by pane, closing a tab
  detaches the client owning it, Escape the client whose gateway the pane is; "Attach to tmux" to a session
  already shown selects its tab. Smoke: 2 checks (116), one checking by session name which one is left.
- 2026-11-27 Animated images play: `Image::decode_frames` (WezTerm's `AnimRgba8`), a `Picture` of textures with
  durations per image; a row with an animation is rebuilt each frame instead of cached, and one redraw is
  scheduled for the next frame due (at least 15 ms apart); hidden panes stop drawing, so stop animating.
  Smoke: 1 check (two-frame GIF, red and blue, both seen in 8 quick screenshots).
- 2026-11-27 Sidebar "In the background": sessions with no client whose program runs (`st_session::list`,
  looked for every 3 s while the sidebar shows and when it opens), by title or command and folder;
  choosing one opens it in a new tab (`open_background_session`). Smoke: 2 checks (113).
- 2026-11-27 A hosted pane whose session was taken over (`DetachReason::TakenOver`) stays with "[this session
  is now shown in another window…] Press Enter to close this pane." instead of closing without a word;
  `st-session/examples/take.rs` takes a session over from outside, for the smoke check and by hand.
- 2026-11-27 The kitty keyboard protocol complete for our keys: repeats and releases (flag 2), every key as an
  escape code (8, typed text included), alternate keys (4) and associated text (16) for printable keys; Shift
  reported with letters. Not reported: modifier keys on their own (kitty's 57441 and on). Test and smoke check.
- 2026-11-27 `sthost`: SIGTERM, SIGINT and SIGHUP end the program (as Kill does) and remove the socket
  (handlers write to a CLOEXEC self-pipe, so the program keeps default handling after exec); a
  connection from another user is dropped (`SO_PEERCRED`). 3 tests.
- 2026-11-27 Box-drawing and block characters (U+2500–U+259F) drawn as shapes, written from the
  Unicode charts (`st-gtk/src/boxdraw.rs`): light, heavy and double lines with their junctions,
  dashes, rounded corners and diagonals (GSK paths), eighths, halves, quadrants and shades; cell edges
  rounded to whole pixels so neighbours meet. `"tmuxControlMode": false` turns off `tmux -CC`
  detection (live). `tmux -CC` in a hosted pane: `feed_output` runs the same detector as a pane's
  reading thread, and smarterterm's own notices go through `show_text` (they had gone into tmux's
  protocol stream). Wide and fallback glyphs centred in their cells. Tests: 5 geometry tests, a
  settings test; smoke: 4 checks (109).
- 2026-11-27 A scrollbar in every terminal pane (a `gtk::Scrollbar` child of `TerminalView`, its
  adjustment in rows: upper = history + rows on screen, value = history - rows scrolled back, kept up
  to date after each frame), with a red tick on the track for each failed command; profile settings
  `scrollbarState` (`"hidden"` leaves it out) and `showMarksOnScrollbar` (default on, see
  OPEN-QUESTIONS); a switch in the settings window; none in the agent pane. Smoke: 2 checks (105:
  the tick when the failure is out of view, more columns without the scrollbar).
- 2026-11-27 Settings window: a Model row for the local agent (Ollama's models through `stlocal
  --list-models`, `/api/tags`; hidden for other agents); "Rename" on the Colours page
  (`st_settings::edit::rename_scheme`: the scheme's name and every `colorScheme` naming it, in the
  defaults and the profiles' entries, either form). Smoke: 3 checks (103).
- 2026-11-27 Local sessions, and agent-pane sessions in the list: stlocal keeps each conversation in
  `$XDG_STATE_HOME/smarterterm/stlocal/sessions/ID.json` (UUID-shaped ids), answers `session/list` and
  `session/load` (replays the user's words without the helper's instructions, the answers and the tool
  calls). The helper's list hid agent-pane sessions (upstream's MVP filter) and dropped them from
  history after a restart; smarterterm sets upstream's `WTA_SESSIONS_SHOW_AGENT_PANE=1` and the vendored
  helper keeps them as agent-pane rows, resumes a custom agent's in the pane (VENDORED change 9). The
  agent pane's helper gets `WT_SESSION` (its pane id), without which its sessions were never tied to a
  pane. Checked: Gemma remembered a number across a restart and a resume; with Claude (one prompt) an
  agent-pane session was listed after a restart and loaded into a new tab's pane. Smoke: 5 checks (100).
- 2026-11-27 The helper's prompts are smarterterm's own (`prompts/smarterterm/`, chosen at build time with
  `WTA_PRODUCT_NAME` through `cfg(smarterterm_prompts)`): no Windows Terminal, `"$WT_WTCLI_PATH"` for `wtcli`,
  and the user's words before the instructions in a session's first message, so agents title the session by
  them ("Say only the word pong --- # Working in smarterterm …" with Claude, one prompt). The mock agent
  quotes the start of what it got; 1 smoke check (88).
- 2026-11-27 The agent's list of sessions (Ctrl+Shift+/) resumes sessions: a terminal session through
  `stctl native-profile-resume` (a new tab runs `claude --resume ID` and the like, `KnownAgent::resume`;
  receipt with UUID-shaped ids), an agent-pane session through the `resume_in_new_agent_tab` event (a new
  tab in its folder whose helper starts with `--initial-load-session-id`; `start_agent_pane` split out of
  `toggle_agent_pane`). `stctl get-settings [--custom-acp-commands]`; the master had polled the missing
  command every 5 s. The mock agent loads sessions. Real check with Claude (one prompt): the list shows
  all of Szymon's Claude sessions; Enter on an old helper test session opened `claude --resume` in a new
  tab. In-pane resume was not reached with Claude (closing a tab retires its session in upstream's
  master); checked with the mock. 6 smoke checks (87).
- 2026-11-26 Profiles added and removed in the settings window: "Add" (a "New profile" with a fresh guid
  and no command line, keyboard in its Name field), "Duplicate" (the file's entry plus a found profile's
  command line), rename (own profiles; `defaultProfile` follows) and Delete after asking; found profiles
  are hidden instead (`"hidden": true`) and listed at the top with "Show"; the default profile can be
  neither. `st_settings::edit::{add_profile, duplicate_profile, rename_profile, remove_profile,
  show_profile, profile_entry}`, `st_settings::new_guid`, `Settings::hidden_profiles`. The page is refilled
  from the file after each change (`profiles_filler` in `prefs.rs`), and scrolls to the profile. Found on the
  way: refilling after Delete inside the alert's response left the dialog without the keyboard, so it is
  refilled on `closed`; removing a member left a double space or an empty line. 7 smoke checks (81):
  add, rename, the new-tab menu, delete, Escape after delete, duplicate, show. Hide is checked by hand only.
- 2026-11-25 Padding round the text (Windows Terminal's `padding`, default 8 px; `"8"`, `"8, 4"` or four
  values, or a plain number): `st_settings::Padding`, `st_gtk::Padding` in `TerminalOptions`, applied in
  `measure`, `fit_grid`, `cell_at`, the paint offset and the input method's cursor; changes live. The
  failed-command bar now sits in the left padding. tmux panes get none. A field on the Appearance and
  Profiles pages. Smoke check (70): padding 0 written live, more columns fit.
- 2026-11-25 Colours page in the settings window: scheme list, preview, the 20 colours as
  `gtk::ColorDialogButton`s; built-in schemes read-only with "Duplicate" (full copy written to `schemes`),
  the user's own changed in place and deleted (refused while a profile uses it). `st_settings::edit::{add_scheme,
  set_scheme_color, remove_scheme}`, `ColorScheme::{SLOTS, get, in_file}`, `Color::hex`. The scheme lists on the
  General and Profiles pages are refilled after a copy or a deletion. 4 smoke checks (74), the colour-chooser one
  last because GTK's chooser leaves focus on a stray window without a window manager. Found on the way: a
  greyed-out focused button leaves the dialog without the keyboard (Escape dead), so focus moves to the list.
- 2026-11-24 (late evening) Key editor: the settings window's "Keys" rows open a dialog that takes the next
  key pressed (Set, keep the others or not, No key, Default). `st_settings::edit::bind_key` / `set_keys` /
  `reset_keys` change `keybindings` in place: what the file said about the key goes, an entry is added only
  where the defaults differ. While any dialog is open in a window, the window's shortcuts are off.
- 2026-11-24 (evening) Ctrl+Shift+T in a tab that shows a tmux session makes a new tmux window (shown and
  focused when tmux reports it); a profile chosen outright still opens a tab of the terminal's own.
- 2026-11-24 (evening) Settings window: a "Profiles" page (command line, starting directory, colour scheme,
  font, size, cursor, closeOnExit, shell integration per profile; `st_settings::edit::set_in_profile` changes or adds the
  profile's entry in `profiles.list` in place) and a "Keys" page listing every action's key.
- 2026-11-24 (afternoon) `?task` in the command palette starts the agent's own program on the task in a
  background tab (`AgentSettings::delegate`; Claude, Codex, Gemini, Grok). Found by its smoke check: a
  background tab closing by itself left the window without keyboard focus (`panes::drop_focus` took the focus
  whichever tab it was in); fixed.
- 2026-11-24 (afternoon) The status bar shows what the agent session has used (context, cost) beside the
  agent's name, from `agent_state_changed`'s `usage`. Seen with Claude: "context 60k of 1M (6%) · $0.96".
- 2026-11-24 (afternoon) A selection dragged past the top or bottom edge scrolls the view (faster the further
  out the pointer is).
- 2026-11-24 (afternoon) fish and nushell tried for the first time. fish 3.7 (Ubuntu 24.04) sends no marks:
  it now gets a script through `XDG_DATA_DIRS` (`shell-integration/fish/vendor_conf.d/`). nushell 0.117 marks
  everything itself but draws its prompt again at every key, which the exit-code bookkeeping now allows for.
- 2026-11-24 (afternoon) The marks put to use: Ctrl+Shift+O / Ctrl+Shift+L and a right-click entry select a
  command's output; command blocks carry their exit code (`CommandBlock::exit_code`, also in
  `capture-pane --last-prompt --json` and in snapshots); a tab without a program title follows the shell's
  folder (OSC 7). The bash and zsh scripts encoded non-ASCII folder names wrongly (ż as `%17C`); fixed.
- 2026-11-24 (afternoon) Gemini: its tool-call row above the card is hidden, and opening the agent pane in a
  folder Gemini does not trust says so. Both verified with the real Gemini CLI on Xvfb.
- 2026-11-24 Looking at a running terminal from outside: `stctl screenshot` (the app draws its own window into
  a PNG, so it works on Wayland), events `user_action` and `toast`, `stctl listen --time`. Two smoke checks.
- 2026-11-24 Szymon's first run on Wayland: features fine, agent pane failed ("Claude is not installed"). The
  helper looked for `claude.exe` only; fixed, and the built-in Claude and Codex agents verified on Xvfb.
- 2026-11-24 (morning) Gemini and the "run this command" card: the agent session starts in the pane's folder
  (`chat_command` passes `--agent-source-cwd`), and the helper recognises Gemini's permission request for its
  own tool. Verified on Xvfb with Gemini CLI 0.68: `gti log --oneline -1`, Ctrl+Alt+., the card, Enter, and
  `git log --oneline -1` ran in the shell. Smoke test has a 42nd check (session folder, with the mock agent).
- 2026-11-24 Settings window; kitty keyboard encodings; `--help`/`--version`; tmux session chooser.
- 2026-11-24 Hosted sessions in the window (`keepSessionsRunning`, experimental).
- 2026-11-24 tmux sessions as tabs and panes; spike D (`st-session`) merged; icon, launcher entry and install
  script; upstream's helper tests re-run (unchanged: 3,025 pass, 90 fail).
- 2026-11-24 `tools/gui-smoke.sh`; `st-tmux` merged and cross-checked against `st-core`; layout restore; OSC 7501
  program status; agent session view key; agent programs as profiles.
- 2026-11-24 Markdown merged (`render_markdown`, `stmd`); Grok as a known agent; the failed-command loop run
  with Claude; Python and IPython prompt integration; sidebar; agent pane on any side; agent label; select all,
  clear buffer, rename tab; image last-row fix.
- 2026-11-24 OSC 52 clipboard writes, OSC 9/777 notifications, bell, OSC 8 links with Ctrl+click.
- 2026-11-24 Settings reload on save; `closeOnExit`; right-click menu; drag and drop; search box and prompt
  jumping; `capture-pane --last-prompt` by marks.
- 2026-11-24 Merged: LaTeX (`st-rich`, `stex`, RaTeX with bundled KaTeX fonts) and core search / command blocks.
- 2026-11-24 Failed commands and the agent: the status bar follows the helper's fix state; Ctrl+Alt+. or a click
  asks the agent or shows its answer. Verified on Xvfb with the mock agent through the whole sequence.
- 2026-11-24 Agent pane: upstream's helper docked per tab; chat turns verified on Xvfb with the mock agent, Gemini
  CLI and Claude (npm adapter). Helper publishing fixed for Linux; our name in the helper's texts.
- 2026-11-24 Status bar with the error indicator (active pane's last command, from the D mark).
- 2026-11-24 Shell integration for bash and zsh, injected without touching dotfiles; verified with real shells.
- 2026-11-24 Event stream: OSC 133 marks, pane and tab lifecycle, published events; `stctl listen`, `publish`,
  `send-event`. Cargo's build variables no longer leak into pane shells.
- 2026-11-24 Control socket and `stctl`: list, read, type, open, split, close, focus, wait; verified by driving a
  running app on Xvfb, including from inside a pane.
- 2026-11-23 Upstream WTA vendored (pristine import, then the Linux change set); builds, runs, 3,025/3,121 tests
  pass from inside this repository; its dependencies pass `deny.toml`.
- 2026-11-23 Spike B: upstream WTA built, tested and run on Linux with a 600-line change set; port recommended.
- 2026-11-23 Spike C: three LaTeX engines built and measured on a 59-formula corpus; RaTeX recommended.
- 2026-11-23 Actions with Windows Terminal ids, rebindable keys from `settings.json`, command palette; the tab
  scenario re-verified through the bindings table.
- 2026-11-23 `st-settings`: Windows-Terminal-format settings, generated profiles, 16 bundled colour schemes;
  profiles applied to terminals (font, colours, cursor, history); profile menu and Ctrl+Shift+1…9.
- 2026-11-23 Tabs and split panes on libadwaita with Windows Terminal's key bindings; process lifetimes verified
  by counting shells through a scenario (4, 3, 3, 2, 0).
- 2026-11-23 Mouse reporting to programs (vim checked), input method with compose sequences, cursor shapes and
  blink, zoom, per-row render cache (pixel-identical output), selection dropped when its text changes.
- 2026-11-23 Inline images painted (iTerm2, kitty, sixel); mouse selection (drag, word, line), Ctrl+Shift+C,
  primary selection and middle-click paste; fallback-font baseline fixed. Verified by screenshots and `xclip`.
- 2026-11-23 `st-gtk` + `st-app`: window with a working shell; verified by screenshots: styles and colours,
  Unicode, grid alignment, interactive bash, `less`, resize (24x80 → 33x111), paste, Shift+PageUp scrollback.
- 2026-11-23 `st-core` frame/keys/paste/scrollback API; throughput example.
- 2026-11-23 First commit `2218ce7`: research, `st-core`, `st-pty`, licence allow-list.
