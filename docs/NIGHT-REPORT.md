# Night report

What happened while Szymon was away. Newest run first. Each entry says what was done, how it was
verified, what failed or is unverified, and what needs him.

## 2026-11-30 (morning, about three hours while you were out)

You said: work on your own for about three hours, improving things. Before you left: 0.1.8 (tabs
dropped outside every window, the About box, the retro effect), `cargo clean`, old packages deleted.

**What needs you:**
- Install 0.1.10: `sudo apt install ./dist/smarterterm_0.1.10_amd64.deb`, then close every
  smarterterm window (the quake one too) and start it again; the About box in the menu shows the
  version. `cargo clean` emptied `target/` (about 60 GB freed, 93 GB free now), so packages are kept
  in `dist/` from now on (ignored by git); the older packages are gone.
- `docs/OPEN-QUESTIONS.md`, two new rows: Windows Terminal's questions before closing several tabs
  and before a risky paste are on by default; bold text, the bell and word selection keep our
  defaults where they differ from Windows Terminal's.

**Done:**
- 0.1.8 (before you left, committed `49ae04b`): a tab let go on the desktop or another program's
  window gets a window of its own; the About box; `experimental.retroTerminalEffect` (scan lines
  and a glow, [picture](screenshots/retro-effect.png)).
- About thirty more of Windows Terminal's settings are read now (they were ignored before). Global:
  `copyOnSelect`, `wordDelimiters`, `trimPaste`, `warning.multiLinePaste`, `warning.largePaste`,
  `warning.confirmCloseAllTabs`, `newTabPosition`, `rowsToScroll`, `focusFollowMouse`,
  `experimental.detectURLs`, `alwaysShowTabs`, `disableAnimations`, `showTerminalTitleInTitlebar`,
  `tabWidthMode`, `useTabSwitcher`. Per profile: `tabTitle`, `suppressApplicationTitle`,
  `bellStyle` (a flash of the pane is new), `intenseTextStyle` (bold text in bright colours),
  `snapOnInput`, `dragDropDelimiter`, `answerbackMessage`,
  `experimental.repositionCursorWithMouse` (a click on the command being typed moves the cursor
  there, at the shell's prompt).
- Also: `backgroundImageAlignment`; the cursor shapes `emptyBox`, `doubleUnderscore` and `vintage`
  (with `cursorHeight`) drawn as Windows Terminal draws them (before, each was the nearest common
  shape); `adjustIndistinguishableColors` (text a colour too close to its background drawn
  lighter or darker).
- Verified on the 0.1.10 release build (the package's): smoke test 296/296 (new checks for copy on
  select, word delimiters, the paste question and trimming, a fixed tab title, the new-tab position,
  the close question, cursor repositioning), `tools/wayland-check.sh` 18/18, `tools/a11y-check.sh`
  20/20, `cargo deny` clean, about 506 unit tests, clippy clean. The retro effect and the new cursor
  shapes were looked at in screenshots on a private display. Commits `62d85dd` (0.1.9), `530b204`,
  `4b04f50`, `ba80436` (0.1.10); nothing pushed.
- Afterwards the smoke test gained checks for `rowsToScroll` and `focusFollowMouse` (298/298 on the
  debug build of the same code, commit below).
- Not verified: the bell's flash, `disableAnimations`,
  `alwaysShowTabs`, `tabWidthMode` and `answerbackMessage` have unit tests for their settings but no
  check that drives them in the window.
- What changes for you without touching the settings: closing a window with several tabs asks
  first, and pasting several lines into a program that has not turned on bracketed paste (not a
  shell at its prompt: `cat`, an old REPL) asks first, as in Windows Terminal. Both are in
  OPEN-QUESTIONS; `false` turns them off.

## 2026-11-30 (night): the rest of the parity list

You said: carry on overnight, don't waste time. Work goes on from where the evening left off.

**What needs you:**
- Install `target/deb/smarterterm_0.1.7_amd64.deb` (`sudo apt install ./target/deb/smarterterm_0.1.7_amd64.deb`)
  and restart smarterterm, quake window included. You are on 0.1.1: nothing from the evening or
  the night has been tried on your desktop. 0.1.2 to 0.1.6 were never installed and need not be.
- `docs/OPEN-QUESTIONS.md` has the choices taken for you, newest first; tonight's five: the web
  search engine (DuckDuckGo), Ctrl+wheel as font size, where a reopened pane comes back, where a
  provider's key is kept, and what the endpoints page writes.
- Things worth a minute on the desktop: drag a tab out of the window (untested here), Ctrl+Shift
  with the wheel over a pane, "Reopen the tab or pane closed last" after Ctrl+Shift+W, and, if you
  have an OpenAI-compatible key, "Endpoints of your own" with OpenCode.
- Commits `089d1a7` (0.1.5), `02890d8` (0.1.6), `587a990`, `78268c9` (0.1.7) on `m5-wta-vendor`;
  nothing pushed.

**Done in the evening (already reported in the chat):** RTF copy, fragments, a tab's own colour,
the list of tabs on Ctrl+Tab (`tabSwitcherMode`, opt-in), `newTabMenu`, `unfocusedAppearance`
(0.1.2); a pane moves into another existing tab (0.1.3); a profile's `opacity` (0.1.4).

**Done tonight (0.1.5, 0.1.6, then 0.1.7):**
- 0.1.7: a window can be given a name ("Rename window", Windows Terminal's `renameWindow`),
  shown under the tab's title and in the list of where a pane can move.
- Windows Terminal's actions that were still missing and fit here: the pane's opacity from the
  palette and with Ctrl+Shift+wheel (Ctrl+wheel is now the font size, as in Windows Terminal and
  GNOME Terminal), close the other panes, quit, search the tabs, set focus mode / full screen /
  maximised, read-only panes, restart a pane, reopen the tab or pane closed last, search the web
  for the selection, open the pane's folder, save the pane's text to a file, a colour scheme for
  one pane (from a list), `wt` command lines and `newTab`/`splitPane` with a profile, folder,
  title or command, and the newer settings format where keys are bound to ids of your own.
- Windows: a pane moves to another window's tab or to a new window, a tab to a new window, and a
  tab can be dragged between windows' tab rows or out of them.
- Endpoints of your own (upstream's "bring your own key") work end to end as far as can be
  checked here: the settings window's General page has "Endpoints of your own" (add one with its
  address, models and key; "Use" makes its model the agent's), the key goes to your keyring
  (GNOME Keyring), never to the file, and the agent helper reads it from there (it stopped at a
  `todo!()` before). smarterterm also passes the chosen endpoint to the helper now; before, a
  provider written in the settings was never used. Only Copilot and OpenCode can use one.

**Checked (0.1.5, debug build):** 502 unit tests, clippy, `cargo deny`; the GUI smoke test 283 of
283 (27 new checks: read-only, opacity, the wheel, closing other panes, reopening, restart, tab
search, quit, the web search and folder through a stand-in opener that is checked first so that
no real browser can start, exportBuffer, a pane's scheme, user ids, `wt`, panes and tabs into
other windows); `tools/ssh-trial.sh` 23 of 23 against a private sshd; `tools/wayland-check.sh` 15
of 15; `tools/a11y-check.sh` 18 of 18; the new `tools/secret-service-check.sh` (the helper reading
a key back from a private GNOME Keyring).
**Checked (0.1.6, debug build):** 503 unit tests, clippy, `cargo deny`; the smoke test 287 of 287
(4 new: the settings window's endpoints, "Use", "Add", the bin); `tools/secret-service-check.sh`:
smarterterm stores a key in a private GNOME Keyring, the helper reads it back, `secret-tool`
finds it. The vendored helper's own suite: 3,028 of 3,124 pass (3,025 at the import), its
custom-provider tests all of them; the 89 failures are in Windows-only areas, as before.
**Checked (0.1.7):** the smoke test 289 of 289 on the debug build (2 new: a window's name), and
289 of 289 on the release build the package holds; `tools/wayland-check.sh` 15 of 15 and
`tools/a11y-check.sh` 18 of 18 on the release build.
**Checked (0.1.6, release build, the package's):** the smoke test 287 of 287 (twice: before the
Ollama guard of `587a990` and again on the package as it now is), `tools/wayland-check.sh` 15 of 15,
`tools/a11y-check.sh` 18 of 18.

**Not done or not verified:**
- Dragging a tab out of a window: written, but synthetic mouse drags on Xvfb never complete, so
  only "Move the tab to a new window" (the same code once the drag ends) is checked.
- The keyring read was checked against a private, unlocked GNOME Keyring; the path where your
  keyring is locked and GNOME asks for its password, and a whole Copilot or OpenCode session on a
  provider of your own, were not tried.
- None of tonight's work has been seen on your desktop.

## 2026-11-29 (night): hosts in tmux every time, our own helper on a host, task context, quake mode, agent gaps

You said: work on options 1, 2 and 3, quake mode, then the next items, until about 9:00.
I stopped adding things at about 4:30 and spent the rest on checking: the list was done as far
as it could be without you, and each further feature is another thing that can break your
terminal before you have tried the ones here.

**What needs you:**
- Nothing was installed on your real hosts and no desktop setting was changed. To use quake mode
  from anywhere, bind `stctl quake` to a key yourself (README, "The quake window").
- The new `.deb` is built but not installed: `sudo apt install --reinstall ./target/deb/smarterterm_0.0.1_amd64.deb`.
- To try on a host of yours: add `{ "name": "SSH - HOST", "tmuxSession": true }` to `profiles.list` (or
  the switch on the profile's page in the settings window), open the profile, then unplug or
  suspend and see it come back by itself.
- The helper for hosts without tmux only fits hosts of this machine's kind (x86-64 Linux, glibc
  2.34 or newer): it should work on your x86-64 host, not on the Raspberry Pis, which need a cross-built
  helper. That needs a toolchain installed outside the repository, so I left it
  (`docs/OPEN-QUESTIONS.md`; built later that day at your word, see `STATE.md`). I did not try it
  on a real host: installing a program there is yours to start ("Install It" in the window does it
  when you ask).
- Six new rows in `docs/OPEN-QUESTIONS.md` (keep-alive for tmux hosts, what the helper copies,
  what closing a kept shell does, what `?task` sends, quake's key and place, scrollback on disk).
- The README's "Still missing" list at its end is what is left of the comparison I gave you.
- What changes for you after installing, without your doing anything: Ctrl+Shift+M starts mark
  mode; the command palette orders its answers differently (what you typed first); a `?task`
  now sends the pane's last lines to the agent (`"taskContextEnabled": false` stops that); the
  status bar has a sessions button at its right end. Scrollback is written to disk only with
  `"firstWindowPreference": "persistedWindowLayout"`, which your settings do not have.

**What was done** (commits `1f293a3`, `3c00262`, `7e51c6e` and the notes after them, all on
`m5-wta-vendor`; nothing pushed):

- **A host that opens in tmux every time** (option 1). `"tmuxSession": true` (or a session name)
  in a host's profile, or the switch in the settings window: a new tab of the profile opens the
  session, chosen again it adds a window to it, and when the connection is lost smarterterm
  looks for the host (a TCP connection to its SSH port, no login) and attaches again when it
  answers. A default profile set this way opens a window in the session too.
- **Our own helper for hosts without tmux** (option 2). "Attach to kept sessions on this host"
  and `"hostSessions": true`: `sthost`, the program that already keeps sessions on this machine,
  run on the host through `ssh` (`sthost on-host attach`), each shell under a host process of
  its own there. Lost connection: the tabs go, the shells stay, "Attach Again" or the host
  answering again brings each back with its screen and history. The helper is copied only when
  you press "Install It".
- **`?task` takes the pane along** (option 3): folder, last exit code and the last 30 lines, with
  obvious secrets replaced by `[hidden]`; `"taskContextEnabled": false` turns it off.
- **Quake mode**: `stctl quake` (and `smarterterm --quake`, "Quake Window" in the menu) shows or
  hides a terminal across the top of the screen, without a title bar. `"quakeHeightPercent"`
  sets its height; `"quakeHideOnFocusLoss": true` hides it when another window gets the keyboard.
- **Agent gaps**: Alt+V pastes a clipboard image into the chat (the helper asks the terminal for
  it); the sidebar has an "Agents" filter and a "Recent agent sessions" section (the helper's own
  list; choosing a session goes to its tab or opens it again); with several panes in a tab, the
  one the agent looks at is marked "Agent"; a restored window gets back what its panes showed
  (scrollback, kept in `~/.local/state/smarterterm/scrollback/`, private to you).
- **From Windows Terminal's own list**: focus mode; zooming a pane; broadcast input to all panes of
  a tab; texts typed for you (`sendInput` actions, in the palette by name); mark mode
  (Ctrl+Shift+M, selecting with the keyboard); swapping panes, turning a split, moving a pane to
  a tab of its own; moving a tab, closing the other tabs or those to the right; `launchMode`,
  `initialCols`, `initialRows`; `copyFormatting` (a copy also offered as HTML with its colours);
  a profile's `backgroundImage` (with opacity and stretch mode) and `tabColor` (a dot on the tab);
  `startupActions` and the same commands on the command line (`smarterterm new-tab -p Zsh ';'
  split-pane -H htop`); block selection with Alt+drag; `font.weight`, `font.axes`, `font.features`;
  "Suggestions" (the pane's earlier commands and your typed texts in a list; one chosen is typed);
  a button for the agent's sessions at the right end of the status bar.
- For scripts and tests: `stctl press-button`, `stctl sidebar`, `stctl clipboard-image`;
  `list-windows` says which window is the quake one and its size, `list-tabs` which tabs have an
  agent, `list-panes` which pane carries the mark.

**How it was checked:**
- 492 unit tests; clippy and `cargo deny` clean. The vendored helper's own suite gives what it
  gave before (3,027 pass, the same 90 Windows-only tests fail).
- `tools/gui-smoke.sh` on a private display, with stand-ins for `ssh` and the agent: 156 checks
  before the night, 235 now, on the debug build and on the release build that is in the `.deb`.
- `tools/a11y-check.sh`: 18 of 18.
- Over real OpenSSH, against a private `sshd` on 127.0.0.1 started for the trial (not root, its
  own keys, a scratch home; nothing of yours used): the helper installed by the button, kept
  shells with a split, the connection's master killed while the host answers (back by itself in
  seconds) and while it is silent (back within half a minute of `sshd` listening again), and
  the same for a `tmuxSession` profile. 23 of 23 checks pass (the first run had 22: one check
  looked after the session was already back). It is now `tools/ssh-trial.sh`, and passes on the
  release build too.

**What went wrong on the way, and was fixed before the commits:**
- Adding "Close the other tabs" made "close tab", typed in the command palette, pick it: the
  palette took the first action containing the typed words. A smoke check that closes a tab that
  way lost every tab. The palette now ranks what was typed (exact, leading, in one piece, by
  words), and the rarer actions are listed last. This one would have bitten you.
- The sidebar's new "Recent agent sessions" section pushed "In the background" up; it now sits
  above it, so that list is where it was.
- A window opened in focus mode with a size in cells came out two rows too tall; the size is now
  corrected once the window is laid out.
- One smoke check failed once on the release build and not again (choosing a colour in GTK's
  colour dialog, which the test does by click positions): a flaky check, not looked into further.

**Not verified:** any of it on your desktop or your hosts; quake's position under GNOME on
Wayland (the compositor places the window; Ubuntu centres new windows), and whether a shortcut
bound to `stctl quake` brings the window to the front there; image paste with a real agent
(checked with the mock agent, which reported the image it was sent); how the background image,
the tab colour dot and the font settings look (checked by pixels and by the text still being
drawn, not by eye).

Left behind: nothing of tonight's. Two scratch folders of earlier smoke runs
(`/tmp/st-smoke.9xcgbX` and `.rHAqyw`, from 2026-11-28 18:50) are still in `/tmp`; they are not
tonight's and I left them. Free disk space: 73 GB.

## 2026-11-28 (afternoon and evening): SSH hosts, screen-reader selection, three fixes

You said "work on next things", then to use subagents for several things at once. In short:
- **Commits**: `e3a7aa7` onwards on `m5-wta-vendor`. Nothing pushed. Two subagents worked in
  worktrees of their own; their commits were brought over one by one and checked here.
- **Checks on the result**: 466 unit tests, 143/143 smoke checks, 18/18 screen-reader checks; clippy
  and `cargo deny` clean. A new `.deb` is built.

**What needs you:**
- A mistake of mine: one smarterterm window opened on your real desktop from about 17:25 to 17:40.
  An edit to `tools/gui-smoke.sh` landed inside its multi-line launch command and cut off the part
  that points the app at the private display. Nothing was typed into the window; the only file it
  touched was `~/.bash_history`, which its shell wrote back on exit. The script now sets the
  isolating variables on lines of their own.
- `~/.ssh/known_hosts` was rewritten at 17:46 and 18:00 while the SSH work ran. It does not look
  like us: every real `ssh` used a scratch `known_hosts`, the two test hosts (`[127.0.0.1]:42295`
  and `:42296`) are not in the file, and a new key of yours appeared in `~/.ssh` at 17:33. If you
  were not using ssh then, look at the file.
- Your call on the new rows in `docs/OPEN-QUESTIONS.md` (SSH hosts; screen-reader text).
- To try: an "SSH - host" profile with a split and a new tab (one login); Orca reading a selection
  and bold or coloured text.

The details:

- **SSH hosts as profiles** (M8). Each plain `Host` of `~/.ssh/config` becomes a profile "SSH - host",
  as in Windows Terminal. Its panes and tabs share one connection, so a split or a new tab opens with
  no second login, and they open on the same host, in the folder the remote shell reported when it
  reports one. Your own `ControlMaster`/`ControlPath` settings win. `"disabledProfileSources":
  ["Windows.Terminal.SSH"]` turns the profiles off.
  - Checked with a stand-in `ssh` (12 smoke checks) and against a private sshd on 127.0.0.1 with
    scratch keys, on the command line and through the app: three sessions over one login, the
    second connection in 9 ms against 252 ms.
  - Not tried: hosts that ask for a password or a second factor, ProxyJump, the real desktop.
  - Not done: sessions that survive a disconnect; hand-written `ssh` profiles are not treated as hosts.
- **Screen readers** (M10) are now told what is selected and how text looks: bold, italic,
  underline, strikethrough and both colours, in GTK's own attribute names. Where text is on screen
  (extents) needs GTK 4.16, so it waits. Checked over AT-SPI (18 checks); not with Orca itself.
- **Programs we start no longer inherit the terminal's open files.** Found on your desktop: the tmux
  server from a tmux tab was holding GNOME's file-metadata files and a PulseAudio buffer. Fixed for
  tmux, the session host and the agent helper; shells were already clean. 4 smoke checks.
- **A pane closed in a tab that is not in view** no longer takes the keyboard away. Before, typing
  then reached no pane until you clicked. The SSH subagent noticed it; 2 smoke checks, which fail
  without the fix.
- **The `.deb` lists every crate's licence** (581 crates) in
  `/usr/share/doc/smarterterm/crate-licences.txt.gz`, made by `tools/crate-licences.py`. 28 crates
  are published without a licence file and get the standard MIT or Apache-2.0 text.
- **Flaky under load**: with both subagents compiling, two settings-window smoke checks failed once
  and passed on the next run with the machine quiet.

## 2026-11-27 (afternoon and evening, unattended): the queue worked through

You said to carry on without you. In short:
- **Commits**: 15, `220b70f` onwards, on `m5-wta-vendor`. Nothing pushed.
- **Done**: the local model chosen in the settings window; scheme rename; a scrollbar with
  failed-command ticks; box drawing as shapes; wide glyphs centred; animated images; the kitty
  keyboard protocol completed; several tmux sessions at once; `tmux -CC` in hosted panes and a
  switch for its detection; `sthost` signals and peer check; background sessions in the sidebar;
  a notice when another window takes a session; "Attach to screen"; a `.deb` package; screen-reader
  access.
- **Checks**: 434 unit tests and 118/118 smoke checks pass (from 419 and 100); clippy and
  `cargo deny` clean; the vendored helper's suite unchanged (3,026 pass, the same 90 known failures).

**What needs you:**
- Your call on four defaults, in `docs/OPEN-QUESTIONS.md`: scrollbar ticks on by default; agent-pane
  sessions shown in the list; a taken-over pane kept with a notice; and the older `?task`-context one.
- Try on your desktop: the scrollbar, box drawing, two `tmux -CC` sessions, and the local model with
  its new Model row in the settings window (Ctrl+,).
- Left for you to decide or do: Copilot and OpenCode as `?task` agents (not installed here);
  per-tab "keep running"; images surviving a hosted session's re-attach.

The details:

- **A scrollbar** now runs down the right edge of every terminal pane, as in Windows Terminal. A red
  tick on its track marks each failed command, so a failure far back in the history can be found and
  clicked to. Dragging, clicking the track and the wheel all scroll the view, and the bar follows
  output, search and the "jump to failed command" actions.
  - Settings: `scrollbarState` (`"hidden"` leaves it out) and `showMarksOnScrollbar`, as Windows
    Terminal names them, plus a "Scrollbar" switch in the settings window.
  - The agent pane has none, since its program scrolls itself.
  - Your call, in OPEN-QUESTIONS: the ticks are on by default and mark only failures. Windows
    Terminal's are off by default and mark every prompt.
  - Checked on a private display (screenshots: the tick a third of the way down for a failure a third
    of the way into the history; a click on the track scrolled there) and by 2 smoke checks.
- **Box-drawing and block characters** (U+2500 to U+259F) are now drawn by the terminal: single,
  heavy, double, dashed and rounded frames join without gaps whatever the font, and blocks, shades
  and quadrants fill their part of the cell. Written from the Unicode charts, not from another
  terminal's code. Checked with a sample of all kinds on a private display and 5 geometry tests.
  This was an M1 leftover.
- **`"tmuxControlMode": false`** turns off the `tmux -CC` detection, so it is left alone as in a
  terminal that knows nothing of it. It takes effect live. 2 smoke checks.
- **`tmux -CC` in a hosted pane** (`keepSessionsRunning`) now opens its session as tabs, as in any
  other pane, and Escape detaches. 2 smoke checks, plus a try on a private display.
- **Wide characters** (CJK, emoji, glyphs from a fallback font) are centred in their cells when the
  font draws them narrower. Looked at on a private display.
- **`sthost` cleans up after itself.** Stopped with SIGTERM, SIGINT or SIGHUP, it now ends its
  program and removes its socket; before, the socket was left behind. It also drops a connection
  from another user (`SO_PEERCRED`), on top of the socket's file modes. These were open points from
  spike D. 3 new tests, including one that the program under the host still ends on SIGTERM as usual.
- **The kitty keyboard protocol is complete for our keys** (an M3 leftover): programs that ask get key
  repeats and releases, every key as an escape code (typed text included), the shifted key and the
  text with it, and Shift with letters. Written from the protocol's specification, because WezTerm's
  encoder, which we use for the other keys, sends letters as plain text even when asked for escape
  codes. Not reported: modifier keys pressed on their own. Checked by a unit test and a smoke check,
  in which a small program reads `a`, Shift+A and Ctrl+A in raw mode with flags 1+2+8.
- **A pane whose session another window took** used to close without a word. It now stays, saying
  the session is shown in another window and its program runs on there, until Enter closes it. A
  small example program takes a session over from outside, for the smoke check and for trying it by
  hand. Checked on a private display (screenshot) and by a smoke check.
- **Background sessions in the sidebar**: with `keepSessionsRunning`, programs that no window shows
  are listed under "In the background", by title (or command) and folder, and one chosen there
  opens in a new tab. Checked with a screenshot and 2 smoke checks.
- **Animated images play** (the last M1 leftover): a GIF or APNG through the iTerm2 protocol, or
  kitty's animation frames, cycles through its frames while it is on screen. It stops while hidden.
  Checked with a two-frame red and blue GIF sampled from screenshots, and a smoke check. That check
  first failed: its screenshots were as far apart as the frames, so they kept catching the same one.
  It now takes eight in quick succession.
- **Several tmux sessions at once.** A second `tmux -CC`, or "Attach to tmux" for another session,
  now opens alongside the first instead of being detached. Escape in a session's pane, or closing
  one of its tabs, leaves only that session. 2 smoke checks. The first version of the test checked
  only counts, and passed while Escape had in fact detached the other session (the keyboard was in
  the wrong pane). It now checks by session name.
- **"Attach to screen"** in the command palette (M8's "screen discovery"): GNU screen's sessions are
  listed and the one chosen opens in a new tab (`screen -r`, or `-x` if attached elsewhere). Tests use
  a private `SCREENDIR`, as they use a private tmux socket, so your own screen sessions are never seen.
  A parser test and 2 smoke checks.
- **A `.deb` package** (M10): `tools/build-deb.sh` builds `target/deb/smarterterm_0.0.1_amd64.deb`
  from the release programs (about 15 MB). Nothing was installed. To check it, I unpacked it into a
  scratch directory and started that smarterterm on a private display; its agent pane found the
  helper in the package's `libexec`. The maintainer field is a placeholder, so no personal address
  goes in; your call in OPEN-QUESTIONS. Install it yourself with
  `sudo apt install ./target/deb/smarterterm_*.deb`.
- **A screen reader can read the terminal** (M10 accessibility). The terminal says it is a terminal
  and gives its screen as text, with the cursor as caret, as GTK 4.14 allows for custom widgets.
  `tools/a11y-check.sh` reads it over AT-SPI the way Orca would. Checked three times in a row: the
  typed line, its output and the caret after the prompt. Not tried with Orca itself; selection and
  text attributes are not exposed yet.
  - **A slip on the way, nothing changed**: my first try used a plain private `dbus-run-session`. Its
    standard service files started portals, gvfs and the keyring with your real
    `XDG_RUNTIME_DIR`. Two mount attempts under `/run/user/1000` failed (the mounts were already
    yours), and the keyring found your running one and stopped. None of them stayed running. The
    tool now uses a bus config whose only service is the accessibility bus, and CLAUDE.md warns
    against the plain way.
- **Known, cosmetic**: the local model's command card shows the command's reason twice (the
  helper draws it both as the command's output preview and as its text). Left for now.
- **The smoke test's permission-card check** failed twice in a row and then passed. The card was
  there, but its text is cut short at the pane's width, so the check now waits up to 8 s and matches
  the start of the command.

- **Schemes are renamed** on the Colours page: "Rename" next to Duplicate and Delete, for your own
  schemes. Profiles that use the scheme follow it, whether they name it in `"defaults"`, in their
  own entry, or as one side of `{ "dark": ..., "light": ... }`. The new name can't be one another
  scheme has, built-in names included. Checked on a private display (screenshots) and by a smoke check.
  That empties the settings-window item in STATE.

- **What works now**: with "Local model (Ollama)" as the agent, the General page has a Model row
  listing the models Ollama has. Choosing one writes `acpModel`. The row asks through
  `stlocal --list-models`, which reads Ollama's `/api/tags`. The model in the file stays on the list
  even when Ollama does not have it or does not answer; the row's subtitle then says why. The row is
  hidden for other agents.
- **Checks**: 426 unit tests (new: the model list from `/api/tags`, a scheme renamed with its
  profiles, 5 box-drawing geometry tests, the scrollbar and tmux settings); smoke 109/109 (13 new
  this afternoon). Clippy clean. The Rename button moved Duplicate, so two clicks in the smoke test were moved with it. Screenshots looked at on a private display.
- **A slip, nothing harmed**: I first ran the helper's test suite in my own environment, not with
  the scratch home that `VENDORED.md` asks for. It hung for over three hours and I stopped it. That
  suite installs agent hook bundles under the home directory, so I checked `~/.claude`, `~/.codex`,
  `~/.gemini`, `~/.config` and `~/.local`: nothing of the agents' settings or hooks changed. The
  only recent changes were your desktop apps' own. Run the documented way, it finished in 8 s:
  3,026 pass and the same 90 known failures.

## 2026-11-27: local-model sessions come back, and so do agent-pane sessions

You picked "Local model sessions".

- **What works now**: the local model's conversations are kept on disk. Ctrl+Shift+/ in the agent pane
  lists them, newest first, also after a restart, and Enter on one opens a new tab in its folder
  whose pane shows the conversation again and carries on from it.
- **It needed more than stlocal.** The helper's list never showed agent-pane sessions at all:
  - Upstream hides them on purpose until its "manage sessions" view is ready. smarterterm turns on
    upstream's own switch for showing them.
  - After a restart it dropped them altogether. The vendored helper now keeps them as agent-pane rows.
  - It refused to resume a custom agent's session (the local model is `custom:ollama`, as Grok is).
    That's fixed too, which also clears the Grok item in STATE.
  - The helper never knew which pane it ran in: it reads `WT_SESSION`, which Windows Terminal sets.
    The agent pane's helper now gets it.
  These are local change 9 in `VENDORED.md`, `cfg`-gated, with upstream's test adjusted off Windows.
- **This changes Claude too** (your call, in OPEN-QUESTIONS): Claude's agent-pane sessions now show
  in its list beside its terminal sessions, and resume in a pane. Checked with one Claude prompt: listed
  after a restart, loaded into a new tab's pane.
  - **A slip during that check**: my first try pressed Enter on the wrong row, because the list
    re-sorted under the synthetic keys. It opened one of your own earlier Claude sessions under
    `claude --resume` on the private display for about half a minute. Nothing was typed into it, and
    Claude said transcript saving was off. The retry used the list's search.
- **Verified with `gemma4:26b`**: "Remember the number 417", app closed and reopened, the session
  chosen from the list, "Which number did I ask you to remember?", and it answered 417 (screenshot in
  the README).
- **Checks**: 419 unit tests; smoke 100/100 (5 new: kept, listed after a restart, opened in a new tab,
  conversation shown, the model carries on); the helper's own suite: 3,026 pass, the same 90 known
  failures.
- **Not done then**: a model choice in the settings window (done the same afternoon, above).

## 2026-11-27: the local model can look around, and asks before it acts

You picked "Tools for local model".

- **What it can do now**: read a file, list a folder and search files, all without asking. It runs on
  your machine and nothing leaves it. It can also run a command for its output (`git status`, a build)
  and create or edit a file, but only after the agent pane's permission card: `y` allows, `n` refuses,
  and a command can be allowed for the rest of the session. Commands run in the pane's folder, out of
  sight of your shell, for at most a minute.
- **Verified with your `gemma4:26b`**, in the app on a private display:
  - "What does tools/fake-ollama.py do?": it read the file and answered correctly.
  - "Which files in crates/stlocal/src have uncommitted changes? Use git.": it asked on the card to run
    `git status --porcelain crates/stlocal/src/`; after `y` it named the two files correctly.
  - Outside the app, a search for a constant took 2 s. Gemma's first try ran `ls` (with a permission
    question) just to check a file existed; one line in its instructions fixed that.
- **Also fixed**: `stctl` printed a Rust panic when its output went to something that stopped reading
  (`stctl capture-pane | grep -q`); it now ends quietly like other command-line tools.
- **Checks**: 414 unit tests (6 new, including the permission round trip, allowed and refused);
  smoke 95/95, the 4 new checks with the stand-in Ollama.
- **Your call** (recorded in OPEN-QUESTIONS): reading is allowed anywhere you can read, as with the
  cloud agents. `--read-only` in a custom command turns off commands and edits.
- **Not done**: no resuming of its sessions, no model choice in the settings window.

## 2026-11-27: a model on your own GPU in the agent pane

You asked for this in passing ("locally hosted agent LLM, e.g. Gemma").

- **How to use it**: `"acpAgent": "ollama", "acpModel": "gemma4:26b"` in the settings. It is never
  picked by itself and needs the model named.
- **What runs**: `stlocal`, a small agent of our own (new crate, no new dependencies) that talks to
  Ollama and gives the model only the agent pane's own tools: suggest a command, open a tab, ask you
  something. It cannot read files or run commands by itself.
- **Verified with your `gemma4:26b` on the RTX 3090**, on a private display: a short chat answer in
  1.3 s; the failed-command loop (`gti status`, Ctrl+Alt+., Gemma's `git status` card, Enter, it ran).
  No account or quota involved.
- **Tried first and dropped**: Codex's adapter pointed at Ollama. Chat worked, but its prompt is about
  13,600 tokens before you say anything, and Gemma got lost among its tools (calling the right tool
  under the wrong name, or running commands in its own shell instead). The research doc has the
  details.
- **Smoke test**: 91/91. The 3 new checks use a stand-in for Ollama (`tools/fake-ollama.py`), so the
  test needs no GPU.
- **Not done**: no tools of its own for the local model (reading files, harmless commands), no
  resuming of its sessions, no model choice in the settings window yet.

## 2026-11-27: the helper's instructions, rewritten for smarterterm

Szymon picked this next.

- The instructions the helper sends the agent at the start of a session now say smarterterm, not
  Windows Terminal or Intelligent Terminal. Where they told the agent to run `wtcli` to list
  profiles, they now point at our `stctl`; `wtcli` does not exist on Linux.
- The session's first message now starts with what you typed, with the instructions after it. Agents
  title a session by the start of its first message, so sessions had all been called "# Working in
  Windows Terminal". With Claude it is now "Say only the word pong --- # Working in smarterterm …".
- This is a build-time switch in the vendored helper, set by `tools/build-wta.sh`; upstream's
  builds and tests keep upstream's prompts (`VENDORED.md`, local change 8). Prompts you have
  edited under `~/.local/state/smarterterm/IntelligentTerminal/prompts/` are left alone; unedited
  ones are replaced by the new text.
- Verified: one Claude prompt (answered "pong", title checked through the Claude adapter's own
  session list), 88/88 smoke checks (new: the first message starts with what was typed).

## 2026-11-27: resuming sessions from the agent's list

Szymon picked "Agent session view" from the queue.

- **The list itself already worked**: Ctrl+Shift+/ in the agent pane shows the agent's sessions,
  newest first, with `/` to search. What was missing was smarterterm's half of Enter.
- **Enter on a session that ran in a terminal** opens a new tab running the agent's program on it
  (`claude --resume ID`, `codex resume ID`, `gemini --resume ID`, `grok --resume ID`). The helper asks
  through a command stctl did not have, `native-profile-resume`, and wants a receipt back.
- **Enter on a session from an agent pane** opens a new tab in the session's folder whose agent pane
  loads that session.
- **`stctl get-settings`** (the settings file as JSON, or `--custom-acp-commands`: the custom agent in
  use). The agent helper had been asking for it every 5 seconds and failing.
- **Checked with Claude** (one prompt, about $1 of quota, because Claude Code's own context is large):
  the list opened and Enter on an old helper test session opened `claude --resume` in a new tab, which
  stopped at Claude's usual "do you trust this folder" question (left unanswered). I did not touch any
  of your own sessions. Note that **the list shows all your Claude sessions on the machine**, titles
  included, not only those started in smarterterm: that is upstream's design (OPEN-QUESTIONS).
- **Not reached with Claude: resuming inside the agent pane.** Upstream's master retires a tab's agent
  session when the tab closes, so such a row only appears in narrower cases (a session replaced in a
  pane). smarterterm's side is checked with the mock agent, which can now load a session.
- **Found**: sessions started in the agent pane get the first line of the helper's instructions as
  their title, "# Working in Windows Terminal …". That prompt also names Windows Terminal throughout;
  adapting it to smarterterm is now on the queue. Grok's sessions cannot be resumed in the agent pane
  (upstream's helper refuses agents it does not know).
- **Something else**: in the middle of this run the workspace's `target/` folder disappeared and free
  space went from 21 to 48 GB. I took that to be your disk cleanup, and rebuilt (45 GB free now).
- Verified: 398 unit tests, clippy clean, 87/87 smoke checks (6 new: resume in a new tab, its pane
  loads the session, in the session's folder, terminal resume and its receipt, get-settings).
  Not tried on your desktop.

## 2026-11-26: adding and removing profiles in the settings window

Szymon picked this from the queue.

- **"Add"** at the top of the Profiles page makes a new profile. It is called "New profile", gets a
  new `guid` and no command line, so it runs your login shell. The page scrolls to it and puts the
  keyboard in its name, so you can type a name at once.
- **"Duplicate"** on every profile copies it, as "Bash (copy)" and so on. The copy gets what the
  file says about the original, plus its command line for one smarterterm found.
- **Your own profiles** have a Name field, and Enter renames the profile; `defaultProfile`
  follows when it named it. "Delete" asks first, then takes the entry out.
- **Found profiles** (shells, interpreters, agents) would come back if deleted, so they get "Hide"
  (`"hidden": true`) instead. Hidden profiles are listed at the top of the page, each with "Show".
  Showing one that the file says nothing else about also removes its leftover entry.
- **The default profile** can't be deleted or hidden; its button is greyed out, with a tooltip.
- The default-profile list on the General page follows straight away, and so does the new-tab menu.
- **Bugs found on the way:**
  - After Delete, Escape no longer closed the window: the focused button went with its profile.
    The page is now refilled after the confirmation has closed, and the keyboard goes to "Add".
  - The page did not follow the keyboard. My first fix measured the position against the visible
    part of the page instead of the whole page, which made the page jump between two places.
  - Removing a setting left a double space or an empty line in the file. A small fix in
    `st_settings::edit` now cleans that up, keeping comments.
- **Verified:** 3 new unit tests (adding, copying, renaming and removing a profile; hidden profiles
  and Show; the guid format) plus file-tidiness asserts, 397 in all, clippy clean. 7 new
  smoke checks, 81 in all, all pass: Add, typing the name, the new-tab menu, Delete, Escape after
  Delete, Duplicate and Show.
  Checked by eye on Xvfb. Screenshot: `docs/screenshots/settings-profiles.png`.
- **Not done:** Hide has no smoke check, because where the second profile ends up on the page
  depends on which shells the machine has. I tried it by hand on Xvfb.
- **Needs you:** a row in `docs/OPEN-QUESTIONS.md` covering what can be deleted or only hidden, what
  a new profile runs, and why found profiles can't be renamed.

## 2026-11-25 (late afternoon): colour schemes in the settings window

The next queue item after padding.

- **A Colours page** in the settings window (Ctrl+,). It has a scheme list, a preview (a prompt,
  a listing and the 16 colours) and a colour button for each of the 20 colours.
- **Built-in schemes stay as they are**, as in Windows Terminal. "Duplicate" asks for a name and
  writes a full copy to `"schemes"`. A copy's colours are changed with the buttons, which go
  through GTK's colour chooser, and take effect at once. "Delete" takes your own scheme out after
  asking, and refuses while a profile uses it. New and deleted schemes show up straight away in
  the scheme lists on the General and Profiles pages.
- **A bug found on the way:** after Delete, the greyed-out Delete button kept the keyboard focus,
  so Escape no longer closed the settings window. Focus now moves to the scheme list.
- **Verified:** 2 new unit tests: a copy written, a colour changed and the copy removed, with
  comments kept and the built-in scheme untouched; and the colour slots. 394 tests in all, clippy
  clean. 4 new smoke checks, 74 in all, all pass: Duplicate, a colour picked in the chooser,
  Delete, and Escape working after Delete. The colour check runs last: without a window manager,
  GTK's chooser leaves the private display's focus on a stray window, which upset the agent-pane
  checks after it (found by bisecting the smoke run). Checked by eye on Xvfb. Screenshot:
  `docs/screenshots/settings-colours.png`.
- **Needs you:** a row in `docs/OPEN-QUESTIONS.md` (built-ins read-only, no renaming yet,
  deleting refused while in use).

## 2026-11-25 (afternoon): padding round the text

Taken as the next item when you said to carry on: it was the proper fix for the failed-command
bar touching the first column.

- **The text keeps 8 px clear of every edge**, as in Windows Terminal. `"padding"` in a profile or
  `profiles.defaults` changes it, in Windows Terminal's notation (`"0"`, `"8, 4"`, or left, top,
  right, bottom); a plain number works too. The settings window has a Padding field on the
  Appearance page and on each profile. Changes apply to open panes at once.
- **The failed-command bar now sits in that margin**, clear of the text (when the left padding is
  narrower than the bar plus 2 px it falls back to the edge of the first column).
- **tmux panes have no padding**: tmux places them cell by cell.
- **Verified:** a unit test for reading the notation (and its round trip), the settings-file test
  extended, 392 tests in all; clippy clean. All 70 smoke checks pass, one new: setting padding to
  0 in the file while the app runs gives the shell more columns (`stty size`). Every older check,
  clicks and selections included, still passes with the 8 px offset. Checked by eye on Xvfb;
  `docs/screenshots/failed-command-marks.png` is the new picture.
- **Needs you:** a row in `docs/OPEN-QUESTIONS.md` (default 8 px, none for tmux panes). The row
  about the bar touching the text is gone.

## 2026-11-25: failed commands are marked

Szymon's pick after the key editor, which settles the open question about drawing it.

- **A thin red bar beside every failed command**, along the left edge from its prompt to the end
  of its output, kept while the command is in the history. Pointing at it gives the exit code
  ("Failed with exit code 2"). Commands that succeeded, and Enter on an empty prompt, get none.
- **"Scroll to the previous / next failed command"** in the command palette. They have no keys
  by default; the Keys page binds them.
- **Setting:** `"markFailedCommands": false` turns the bars off, per profile or in
  `profiles.defaults`; there are switches for it on the General and Profiles pages.
- **Verified:** a unit test for the list of failed commands (rows and codes, successes and the
  prompt being typed at left out), 391 tests in all. 3 new smoke checks, 69 in all, all pass: no
  red before anything failed, red pixels after `ls` of a missing file, and the palette's jump
  finds it in the history. Checked by eye on Xvfb, tooltip included. Screenshot:
  `docs/screenshots/failed-command-marks.png`.
- **Needs you:** two rows in `docs/OPEN-QUESTIONS.md`.
  - The jumps have no default keys.
  - The bar is drawn over the edge of the first column, touching its characters, because there
    is no padding. Padding is the proper fix and a larger change.

## Late evening, 2026-11-24 from 22:30: the key editor

Szymon's pick after tmux -CC.

- **Keys are changed in the settings window.** Each row on the "Keys" page opens a dialog that
  takes the next key pressed and says what that key does now, if anything. "Set" makes it the
  action's key (a check box keeps its other keys), "No key" leaves the action without one, and
  "Default" brings back the default keys. Enter sets, Esc cancels.
- **The file:** an entry `{ "id": ..., "keys": ... }` goes at the end of `"keybindings"`. What the
  file said about that key before goes, from `keybindings` or as the `keys` of an `actions`
  entry, which keeps its command for the palette. An entry is written only where the defaults
  differ, so "Default" leaves the file as it was. Comments and layout stay as they are.
- **Also fixed:** while a dialog was open in a window, the window's shortcuts still ran:
  Ctrl+Shift+T opened a tab behind the settings window. Now any open dialog has the keyboard.
- **Verified:** 7 new unit tests (adding, replacing, removing and resetting keys; list elements
  coming out with their commas and lines; every chord written out reads back the same), 390 in
  all. 5 new smoke checks, 66 in all, all pass: the dialog takes the key rather than the window,
  the file gets the entry, the new key opens a tab and the old one no longer does, and "Default"
  takes the entries out again. Screenshot: `docs/screenshots/settings-keys.png`.
- **Needs you:** three rows in `docs/OPEN-QUESTIONS.md`.
  - Which keys may be bound: Ctrl/Alt combinations, function keys, and Shift with
    Insert/Home/End/Page keys. A bare letter is refused.
  - A new key replaces the action's keys unless the box is ticked.
  - Window shortcuts are off while a dialog is open.

## Evening, 2026-11-24 from 19:30: tmux -CC in a pane

Szymon picked this over the key editor.

- **`tmux -CC` typed in any pane opens its session as tabs**, also at the end of `ssh -t`, as
  iTerm2 does. The pane's output is split at the sequence tmux opens control mode with
  (`ESC P 1000 p`) and the one it closes it with (`ESC \`): the part between goes to the same
  tmux client "Attach to tmux" uses, with the pane's PTY as tmux's input. Meanwhile the pane
  shows one line ("the session is shown in its own tabs. Esc here detaches"), the keyboard no
  longer reaches the PTY (tmux would read keys as commands), and Escape detaches. Once tmux has
  gone the pane is the shell's again and gets the focus.
- Verified on a private display with a private tmux server: plain `tmux -CC new`, the same behind
  `script` (an extra pseudo-terminal, the way `ssh -t` adds one), a second `tmux -CC` while one
  is shown (detached at once with a notice), and a client killed with SIGKILL, which never
  sends its closing sequence (the tabs close, the pane comes back, typing works). 5 smoke checks,
  61 in all, all pass; 6 unit tests for the splitter, including every way two reads can cut a
  session. Output speed unchanged in a release build (`seq 1 3000000` 1.75 s, was 1.7 s).
- **Not verified:** a real `ssh -t` to another machine (none at hand that I may use); tmux older
  than 3.6a.
- **Needs you:** two new rows in `docs/OPEN-QUESTIONS.md`. The detection reacts to the sequence
  whoever prints it, so `cat` of a file that holds it would make us send tmux commands into the
  pane (as iTerm2 would). Also a second `tmux -CC` while one session is shown gets detached.

## Evening run, 2026-11-24 from 17:00

Szymon answered "Yes, carry on" to settings window rows and tmux extras.

- **Settings window: Profiles and Keys pages.** Per profile: command line, starting directory,
  colour scheme, what happens when the program ends, shell integration. Changes are written
  into the profile's entry in the file in place (comments and layout kept); a profile found on
  the machine gets an entry the first time it is changed. The Keys page lists every action with
  its key and can be searched; keys are still changed in the file. Verified on a private
  display by clicking through it: a switch and a text row for Bash produced
  `"profiles": { "list": [ { "name": "Bash", "shellIntegration": false, "startingDirectory": "/tmp" } ] }`
  above the untouched rest of the file. Not in the smoke test (it has no settings-window
  checks); 5 unit tests for the file edits.

- **tmux: a new tab from a tmux tab is a new tmux window.** Ctrl+Shift+T (and "duplicate tab")
  in a tab that shows a tmux session asks tmux for a window; its tab is shown and gets the
  keyboard. A profile picked from the new-tab menu still opens an ordinary tab. Two smoke
  checks (54 in all), on a private tmux server.

- **tmux: dragging a divider resizes the panes.** Before, the divider moved on screen and tmux
  was not told. Now letting go asks tmux for the new size and tmux's answer is what shows.
  Verified on a private display (a pane of 50 columns dragged 180 pixels became 29 in tmux,
  with a third pane split off afterwards laid out correctly); smoke check added (55 in all).

- **tmux output in batches, and a false alarm.** A flood in a tmux pane (`seq 1 3000000`) froze
  my test window for 85 seconds. I first blamed the tmux path, which fed the terminal one line
  of output at a time, and changed it to take what has arrived in batches. The freeze stayed:
  the real cause was that my test harness runs the unoptimised debug build, in which an
  ordinary pane is just as slow. In the release build, which is what you run, the same flood
  takes 1.7 s in an ordinary pane and 5 s in a tmux pane, with the window responsive. I kept
  the batching (it is the right shape and the smoke test passes with it) but did not measure
  the release build without it, so I cannot say how much it gained.

- **tmux flow control.** The app now asks tmux to pause a pane that is ten seconds behind,
  rather than letting tmux drop the whole session, and resumes such a pane at once with its
  current screen. Smoke check: the test pauses the pane from outside and types; the output
  shows. Run against the previous code the same check fails (the pane stayed silent for
  good), so it tests what it should.

## Afternoon run, 2026-11-24 from 14:30

Szymon said "continue working"; his own window (started 11:43) has been idle since 11:47 and is
only being listened to.

- **Gemini's row above the card is gone.** The helper now hides Gemini's tool-call row when it
  recognises the call as its own "run this command" tool, as it does for Claude. Verified with the
  real Gemini CLI 0.68 on a private display, agent pane docked right so the whole chat shows: after
  "Think" comes the card and nothing else; Enter still ran `git log --oneline -1` in the shell.
- **A notice when Gemini does not trust the folder.** Opening the agent pane with Gemini in such a
  folder shows "Gemini does not trust <folder>, so it cannot run commands for you here. Start
  `gemini` in this folder once, trust it, and open the agent pane again." smarterterm reads
  Gemini's own list of trusted folders for this and applies Gemini's rule. Verified both ways with
  the real CLI: in an untrusted folder the notice appeared and Gemini then did say the tool was
  unavailable; in a trusted one no notice and the card worked. Two unit tests cover the rule.
- **The shell's marks put to use** (queue item 1):
  - *Select a command's output.* Ctrl+Shift+O selects what the last command printed, again for
    the one before; Ctrl+Shift+L goes back down; a right click on output offers "Select this
    command's output". Verified on a private display: the menu entry selected `seq 1 5`'s five
    lines and copy gave exactly those (`docs/screenshots/select-output.png`); smoke check added.
  - *Exit codes per command.* Each command block now knows its exit code; `stctl capture-pane
    --last-prompt --json` reports it. Nothing in the window shows it yet (a mark beside failed
    commands is the obvious next step and is in the queue). Seven unit tests, among them the
    awkward cases: `clear`, Ctrl+L, a changed width, bytes cut anywhere. Smoke check added.
  - *Tab title follows the folder.* A tab whose program sets no title is named by the shell's
    folder and now changes as you `cd`. With Ubuntu's default bash prompt nothing changes for
    you, because that prompt sets a title itself (`user@host: dir`), which wins. Smoke check added.
  - **A bug found on the way:** the bash and zsh scripts reported folders with non-ASCII letters
    wrongly (ż went out as `%17C`), so a new pane opened from `~/Zdjęcia` would not have found
    its folder by that report. Fixed and checked in real bash 5.2 and zsh 5.9, including that
    typing ż, ó, ę at the prompt still works afterwards.
- **fish and nushell, tried for the first time** (they were on the "never tested" list):
  - *fish:* your fish is 3.7, and only fish 4 reports prompts and exit codes by itself. In 3.7
    nothing arrived, so a failed command in fish went unnoticed and prompt jumping did nothing.
    fish now gets a script of ours (loaded through `XDG_DATA_DIRS`, your `~/.config/fish` is
    not touched). Verified in the app on a private display: `ls /nonexistent` lit the status
    bar with "exit 2", `capture-pane --last-prompt` and Ctrl+Shift+O worked. Smoke check added.
  - *nushell:* already worked (it sends everything itself; I saw it in the trace of your
    window too). One thing would have broken with today's change: nushell draws and marks its
    prompt again at every key, which made the terminal forget the last exit code. Allowed for,
    with a test built from nushell's real output. Verified in the app the same way.
  - One false alarm on the way: my new fish check made a later smoke check fail. Cause was the
    check itself (it left fish with a failing status, so the pane rightly stayed open), not the
    product. Fixed; 48 of 48 pass.
- **Dragging a selection past the edge scrolls.** Hold the button with the pointer above or
  below the pane and the view scrolls, the selection following; further out is faster. Verified
  on a private display in both directions (`seq 1 300`, 74 and 86 lines selected from a pane of
  26 rows); smoke check added.
- **Usage figures in the status bar.** Beside the agent's name and model the status bar now
  shows what the helper reports about the session: "context 60k of 1M (6%) · $0.96" with
  Claude (`docs/screenshots/m5-agent-usage.png`). Verified with one real prompt to Claude on a
  private display. Worth knowing: that was a one-word question. With your Claude Code setup
  (global instructions, tools) a fresh agent session starts at about 60k tokens of context, and
  the adapter prices that at about a dollar; on a subscription the figure is nominal.
- **`?task` in the command palette** (upstream's "delegation"): Ctrl+Shift+P, then `?` and a
  task, starts the agent's own program (`claude "task"`, likewise Codex, Gemini, Grok) in a new
  tab behind the current one, in the pane's folder. Verified on a private display with a
  stand-in program named `claude` (it prints what it was given), so no real agent was run for
  this; that each real program takes a first prompt this way I took from its `--help`. Please
  try it once with a real one. Two things differ from upstream and are in the open questions:
  the pane's contents are not sent as context, and Copilot and OpenCode are not offered.
- **An older bug found by that check:** when a tab in the background closed by itself (its
  program ended), the window was left with no keyboard focus and typing went nowhere until a
  click. It affected any background tab, such as one opened with `stctl new-tab --background`.
  Fixed, with a smoke check.
- **A slip, checked and harmless:** I ran the helper's own test suite once with the real home
  directory instead of a scratch one (its notes ask for a scratch home because some tests install
  hook bundles under the home). Result was the usual 3,026 pass / 90 fail. I then listed every file
  under the home directory changed during that run: only files of other running programs (a Grok
  session, Codex, a knowledge-base capture, Dropbox), nothing of the helper's.

## First try on the desktop, 2026-11-24 about 09:50

Szymon started the release build on his Wayland desktop. Tabs, panes and the other features he
tried worked. **The agent pane did not**: "Agent not found. Your agent "Claude" is not installed."

- Cause: the vendored helper looked for Claude Code only as `claude.exe`. Claude is also the
  default agent when no settings file exists, so the agent pane failed out of the box.
- **Why the night run missed it (my mistake):** the tests ran Claude and Codex as *custom* agents
  (`"acpAgent": "custom:…"` with the `npx` command spelled out), because the test home was a scratch
  one. That path skips the helper's "is it installed" check. The night report's "Claude and Codex
  through their adapters" was true only for that form; the built-in `"claude"` and `"codex"`
  choices had never been run.
- Fixed in the helper (local change 7 in `VENDORED.md`) and verified on Xvfb with the built-in
  choices, the real login reaching only the agent: `"acpAgent": "claude"` and `"codex"` each
  answered a prompt, and with no `acpAgent` at all the pane connects (to Claude).

## Follow-up of 2026-11-24, morning (about 08:25 to 09:00)

Asked for by Szymon: find out why Gemini ignores the "run this command" tool.

**Result: it works now.** With Gemini CLI 0.68 the whole loop ran on a private display: `gti log
--oneline -1`, Ctrl+Alt+., the suggestion card, Enter, and `git log --oneline -1` ran in the shell
(`docs/screenshots/m5-fix-flow-gemini.png`). There were two causes, and one of them was in my test,
not in the product.

- **Cause 1, the folder.** Gemini uses a tool server it is offered only when the session's folder is
  one it trusts, and says nothing when it skips it. The app never told the helper which folder the
  terminal pane was in, so every agent session started in the home directory. In my night tests the
  home directory was a scratch one, which Gemini does not trust, so the tools were never there. My
  night note "from a trusted folder it still said unavailable" was wrong: I had started the app in
  a trusted folder, but the session still started in the scratch home. On your machine the home
  directory is trusted (in `~/.gemini/trustedFolders.json`), so on your
  desktop Gemini probably had the tools all along, and you would have met only cause 2.
  - Fixed anyway, because it was a real gap: the agent's session now starts in the folder the tab's
    pane is in when the agent pane is first opened (`--agent-source-cwd`, which is what upstream's
    host passes). This applies to every agent, not only Gemini.
- **Cause 2, a second question.** Once Gemini had the tool it called it, but the user was first
  asked "Allow all intellterm_… server tools for this session?" and only then got the card. The
  helper skips that question for its own tools, recognising them by the request's title; Gemini
  titles the request with the command itself. Gemini does name server and tool in the request's
  metadata, and the helper now reads that (a small change in the vendored helper, with a unit test;
  local change 6 in `VENDORED.md`).
- **Ruled out**: the tool definitions. Driven by hand, Gemini listed all four tools and called
  `run_command_in_current_shell` with the right arguments, so the schema keywords I suspected last
  night are no obstacle.

How it was found: a script that speaks ACP to `gemini --acp` directly, and a logging stand-in for
the helper's tool server that replays the helper's real tool list. Without any prompt this shows
whether Gemini connects (trusted folder: `initialize`, `tools/list`; untrusted: nothing at all).
Then the same Gemini pointed at the real helper endpoint, then the real app.

Verified: 361 unit tests, the helper's new unit test, `cargo clippy` clean, `tools/gui-smoke.sh`
42 of 42 on the debug and the release build (one new check: the agent's session starts in the
pane's folder, with the mock agent). Six short Gemini prompts were used.

What you may notice:

- **Agents now work in the pane's folder, not in your home directory.** An agent pane opened in a
  project sees that project. It keeps that folder for the life of the pane; `cd` afterwards does not
  move it.
- **In a folder Gemini does not trust there is still no card**, by Gemini's design: it explains the
  failure and says the tool is unavailable. The README says so. The app does not yet tell you why
  (noted in `STATE.md`).
- **Your own Gemini instructions show up in the pane.** In two of the runs Gemini, before answering,
  asked permission to run `cat ~/KNOWLEDGE.md` ("session initialization requirement"; that comes
  from your `~/.gemini/GEMINI.md`). I declined it each time and nothing was read. In the agent pane
  it costs you one extra answer before the fix.
- With Gemini a "Tool · git log --oneline -1" row stays above the card; with Claude that row is
  hidden. Cosmetic, not fixed.

Nothing needs you for this. Not done on your desktop: all of it was on Xvfb, with your real Gemini
account only for the prompts.

## Run of 2026-11-24 (started about 01:25)

Instructions for this run: agent pane first; real agent CLIs allowed for testing; KaTeX fonts may
be bundled; keep the machine awake.

Status: ended about 04:05, by choice, with everything committed on `m5-wta-vendor` (61 commits
since the agent pane; nothing pushed). 361 unit and integration tests pass, `cargo clippy` and
`cargo deny check` are clean, and `tools/gui-smoke.sh` passes its 41 checks on the debug and the
release build. Release binaries are built and current.

### In short

- The agent pane works with **Claude, Codex, Gemini and Grok**, and with Claude the whole loop was
  run: a mistyped command, Ctrl+Alt+., the suggestion card, Enter, and the fix ran in the shell.
- The terminal gained search, prompt jumping, a right-click menu, drag and drop, a sidebar, a
  settings window, live settings reload, `closeOnExit`, clipboard and notification sequences,
  links, layout restore, and the kitty keyboard protocol.
- Beyond the terminal: LaTeX (`stex`) and Markdown (`stmd`) in the terminal, a Python and IPython
  prompt with inline plots and formulas, **tmux sessions as native tabs and panes**, and
  (experimental, off by default) **programs that outlive the window**.
- One thing went wrong and was cleaned up: a test reached your default tmux server (section below).
- One thing was open: Gemini did not use the helper's "run this command" tool (section below).
  **Resolved in the morning follow-up above.**
- Everything was verified on a private X display (Xvfb). **Nothing has been seen on your Wayland
  desktop yet**; that is the first thing to try.

### Try it

```bash
cargo run --release -p st-app        # everything else is already built
tools/gui-smoke.sh                   # 41 checks on a private display, about two minutes
```

Ctrl+Shift+. opens the agent pane (Claude on this machine unless `"acpAgent"` says otherwise),
Ctrl+Shift+S the sidebar, Ctrl+, the settings window, Ctrl+Shift+F search, Ctrl+Shift+P the
palette ("Attach to tmux" is there). In a pane: `stex '\frac{a}{b}'`, `stmd README.md`, or the
Python profile with `import matplotlib.pyplot as plt; plt.plot([1,4,9]); plt.show()`.

### Done and verified

- **Agent pane** (commit `0c8c94c`). Ctrl+Shift+. docks upstream's chat helper under the tab; each tab
  has its own conversation; hiding keeps it. Verified on a private Xvfb display by typing into it and
  reading the screen: with the mock agent, with **Gemini CLI 0.68** and with **Claude** through its npm
  adapter (one prompt each, "Reply with the single word PONG", both answered PONG). After `kill -9` of
  the terminal no helper process was left. Screenshot: `docs/screenshots/m5-agent-pane-gemini.png`.
- **Failed commands and the agent.** The helper could not publish events on Linux (it looked for
  `wtcli.exe`); fixed in the vendored crate. The status bar now follows the helper: a failed command
  shows "Command failed (exit 2) · Ctrl+Alt+. asks the agent"; pressing that (or clicking it) makes
  the agent look at it; if the pane is hidden when the answer arrives the bar says "The agent has an
  answer · Ctrl+Alt+. shows it". Verified with the mock agent only, by screenshots of each step and by
  the event stream (`docs/screenshots/m5-fix-flow-mock.png`). Not tried with a real agent: the
  sequence is the helper's own, and each try costs quota.
- **Our name in the helper.** It said "Welcome to Intelligent Terminal!"; it now says smarterterm
  (a build-time option, `tools/build-wta.sh`). A few of upstream's error texts still carry the old name.
- **Helper state** goes to `~/.local/state/smarterterm/IntelligentTerminal/` (logs, the session list,
  and the prompts it sends, which can be edited there) instead of a shared directory in `/tmp`.
- **Codex** answered the same one prompt through its npm adapter, and so did **Grok**: the Grok
  CLI you have installed speaks the agent protocol itself (`grok agent stdio`), so it is now a
  known agent (`"acpAgent": "grok"`). An agent from each of Anthropic, OpenAI, Google and xAI has
  answered in the pane.
- **The whole failed-command loop with a real agent (Claude)**: a mistyped `gti log --oneline -1`,
  the warning in the status bar, Ctrl+Alt+., Claude's suggestion as upstream's card
  (`[ Run command ]  Insert in Terminal`), Enter, and `git log --oneline -1` ran in the shell pane.
  `docs/screenshots/m5-fix-flow-claude.png`. Two Claude prompts were used for this.
- **Sidebar** (Ctrl+Shift+S): the tabs as a list with state, directory and git branch.
  `docs/screenshots/m6-sidebar.png`.
- **The agent pane on any side** (`agentPanePosition`), and the agent's name and version at the right
  of the status bar.
- **Python and IPython prompts**: prompt marks (so an exception lights the error indicator), inline
  matplotlib plots and images, sympy typeset through `stex`. `docs/screenshots/m9-python-prompt.png`.
  Checked with the system Python 3.12 and IPython 8.20; the marks also under your Homebrew Python
  3.15 in a pseudo-terminal.
- **Markdown** (`stmd`, a third background branch, merged after I ran it in a smarterterm window):
  `docs/screenshots/m9-stmd-markdown.png`.
- **A smoke test you can run yourself**: `tools/gui-smoke.sh` starts the app on a private display
  and makes 41 checks, from typing to the agent pane (mock agent), tmux tabs, layout restore and
  hosted sessions.
  All pass. It is how the features in this list were re-checked together at the end.
- **tmux as tabs and panes**: "Attach to tmux" in the command palette shows the tmux session
  `smarterterm` (created if missing) natively: a tab per tmux window, a pane per tmux pane, sized by
  tmux; split and close go through tmux; closing the tab or the window only detaches.
  `docs/screenshots/m8-tmux-tabs.png`. Underneath is `st-tmux`, a client for tmux control mode from
  a fourth background branch (82 tests of its own against tmux 3.6a; I added one that replays a
  captured pane into our own emulator). First version: one session, fixed name, local tmux only.
- **Programs that outlive the window** (experimental, off by default: `"keepSessionsRunning": true`).
  Panes then run under a session host (`sthost`, crate `st-session`, a fifth background branch
  that I merged and then wired into the window). Closing the window lets go of them; the next
  window is attached to the same shell processes, with their variables and with what they printed
  in between. Checked over two launches. Measured by the spike: attaching to 10,000 rows of
  history takes 8 to 150 ms for ordinary output, throughput is within 6 % of a plain pane. Design,
  measurements, what a snapshot loses and 11 open questions: `docs/research/spike-d-session-host.md`.
- **Upstream's own tests of the vendored helper** re-run after my two changes: 3,025 pass and the
  same 90 fail as at import.
- **An icon, a launcher entry and `tools/install-local.sh`** (per-user install under `~/.local`,
  with `--uninstall`). Tried against a scratch home only; I did not install anything for you.
- **Layout restore** (`"firstWindowPreference": "persistedWindowLayout"`, off by default): tabs,
  splits, profiles, directories and tab names come back in the next window.
- **Program status** (OSC 7501, as upstream): Working / Waiting for input / Completed / Failed in
  the sidebar, tabs marked when their program stops to wait.
- Ctrl+Shift+/ switches the agent pane to the helper's session list; the agent programs installed
  (Claude Code, Codex, Gemini CLI, Grok) are offered as profiles in the new-tab menu.
- **A settings window** (Ctrl+,): default profile, colour scheme, font, cursor, the agent and its
  pane, start-up. It changes one value in `settings.json` at a time and leaves the rest of the
  file, comments included, as written (unit-tested; then used on Xvfb: a switch, the font size and
  a colour scheme). `docs/screenshots/m10-settings-window.png`.
- **Kitty keyboard protocol**: programs that switch it on (fish 4, nushell, neovim, agent TUIs) now
  get its encodings, so Ctrl+I differs from Tab and Shift+Enter from Enter. The terminal used to
  advertise the protocol and then send the classic codes. Checked with a probe program in the real
  widget: Ctrl+I, Shift+Enter and Escape arrive as `CSI 105;5u`, `CSI 13;2u`, `CSI 27;1u`.
- `smarterterm --help` and `--version`; "Attach to tmux" asks which session when there are several.
- Small things: select all, clear buffer, rename tab; a profile whose program cannot start now
  says so and opens your shell instead of an empty window; an inline image whose height is not a
  whole number of rows no longer has its last row stretched (found on a plot's axis labels).
- **Terminal features**, each driven on Xvfb with synthetic keys and mouse and checked by screenshot
  or by reading the pane back with `stctl`:
  - Search (Ctrl+Shift+F): matches highlighted in screen and history, Enter / Shift+Enter step
    through them, case and regular-expression options (the regex option was only exercised by the
    core's unit tests, not through the box). `docs/screenshots/m2-search.png`.
  - Jump to the previous / next prompt (Ctrl+Shift+Z / X).
  - `stctl capture-pane --last-prompt` returns the last finished command by the shell's marks.
  - Right-click menu; drag and drop of files (pasted as quoted paths) and text. The drop was tested
    with a small GTK drag source on the same private display.
  - `closeOnExit`: a pane whose program failed stays with its exit code until Enter.
  - Settings reload when the file is saved: colours, font, keys, profile menu, palette. A file
    that does not parse changes nothing and says why.
  - OSC 52 clipboard writes, OSC 9/777 notifications, the bell, underlined OSC 8 links.
- **Two background branches merged** after checking them myself: LaTeX (`st-rich`, the `stex`
  command; I ran `stex` in a real smarterterm window on Xvfb, `docs/screenshots/m6-stex-formulas.png`)
  and search/command blocks in the emulator core.
- Release binaries were built at about 02:10 (`target/release/smarterterm`, `stctl`, `stex`, and
  the helper), and are rebuilt at the end of the run.
- Checks at the last commit: 361 tests pass, the smoke test's 41 checks pass, `cargo clippy` and `cargo deny check` clean. The
  vendored crate's own test suite was not re-run after its two small changes.

### A mistake of mine you should know about

At 03:09 two runs of my tmux test attached to **your default tmux server** instead of the private
one: the variable naming the private socket was set in the first run's shell only. No tmux server
of yours was running, so the test started one on the default socket, created a session named
`smarterterm` in it, typed `echo` commands into shells there and split and closed panes. I found
it on the next check, confirmed from the server's start time and its single session that all of
it was mine, removed that session (`tmux kill-session -t =smarterterm`; the server then exited),
and confirmed the shells were gone. Nothing of yours was running there or was touched. Since
then the test harness and `tools/gui-smoke.sh` always set `SMARTERTERM_TMUX_SOCKET`, the rule is
in `CLAUDE.md`, and each later run was followed by a check that the default server is absent.

### May surprise you

- Leaving a shell with Ctrl+D or `exit` right after a command that failed leaves the pane up with
  "[process exited with code N]" until Enter. That is Windows Terminal's `closeOnExit: automatic`:
  the shell exits with the status of its last command. `"closeOnExit": "always"` in
  `profiles.defaults` turns it off.
- The profile menu now also lists Claude Code, Codex, Gemini CLI and Grok (the programs themselves
  in a tab). Hide any with `{ "name": "Grok", "hidden": true }`.
- Ctrl+Shift+A, K, F, S, Z, X and / are now taken by the terminal (select all, clear, find, sidebar,
  previous and next prompt, agent sessions). Any can be freed with `{ "keys": "…", "id": null }`.
- The settings file is now reloaded when saved; before, a restart was needed.

### Found, not fixed

- **Gemini does not use the "run this command" tool.** *(Resolved since: see the morning follow-up
  at the top. The third point below was a mistake of the test set-up.)* With Gemini the failed-command request is
  diagnosed correctly ("`gti log --oneline -1` failed due to a typo for `git log --oneline -1`") but
  Gemini answers that the action tool `run_command_in_current_shell` "is unavailable", so no card
  appears and the fix has to be typed. Claude gets the card. What I established:
  - The helper offers the tool through a small MCP server on 127.0.0.1 named in the session. I
    probed that server by hand: it answers and lists the tool.
  - Gemini CLI 0.68 connects to such a server only when the session's folder is one it trusts
    (`~/.gemini/trustedFolders.json`; yours trusts your home directory). A probe with a throwaway server
    and no prompt showed `initialize` and `tools/list` from a trusted folder and nothing at all from
    `/tmp`. So an agent pane opened in an untrusted folder never has the tools.
  - From a trusted folder it still said "unavailable", in two runs: once as a custom agent and once
    under its own profile name (`"acpAgent": "gemini"`). Why is open. Ruled out: the stream request
    Gemini sends (`GET`) gets the standard 405 from the helper, as from my probe, which Gemini
    accepted. Best remaining guess: the tools' input schemas use `pattern`, `additionalProperties`,
    `minLength` and `maxLength`, which Gemini's function declarations may not take, so the tools
    would be dropped; or Gemini exposes them under a prefixed name the helper's prompt does not use. About seven short Gemini prompts were
    used tonight in all.
- A test-harness trap worth knowing: Gemini CLI reads its login from the keyring over D-Bus. With
  the session bus cut off (as my tests do for the terminal itself) it fails with "API key not
  valid". On your desktop the bus is there.

### Not verified, and why

- **Desktop notifications and Ctrl+click on a link**: both leave the terminal for the real desktop
  (the notification service, the browser), which tests must not touch. The code paths up to that
  point are covered: the toast shown instead when the tab is in view, and `link_at` in unit tests.
- **Everything on Wayland and on your real desktop.** All GUI checks ran on Xvfb with the Cairo
  renderer. Drag and drop and the right-click menu in particular behave differently per compositor.
- **fish and nushell**: not installed, so prompt marks, prompt jumping and error detection are
  unverified there.

### What the agent pane does to your home directory

With the defaults, nothing but the state directory above: the helper was run with a scratch home and
left no other file. The agent CLI itself behaves as it always does (Gemini and Claude wrote their
usual session files in `~/.gemini` and `~/.claude` during the two test prompts). Turning on
`agentSessionManagement` would let the helper install hooks into those directories; that is off and
was never run against your real home.

### Needs you

- Try it on the real desktop (above). Wayland, the GL renderer, drag and drop from Files, desktop
  notifications and Ctrl+click on links have only ever run in my head or on Xvfb.
- The questions in `docs/OPEN-QUESTIONS.md` (11 of them; each has the default I took).
- Disk: 22 GB free on `/` (37 GB when the run started). The build directories are the reason:
  `target/` 21 GB and `vendor/intelligent-terminal/tools/wta/target/` 7 GB. Both can be deleted
  and rebuilt.
- Branches: `m5-wta-vendor` has everything. `m8-tmux-ui`, `m4-hosted-sessions` and
  `m2-settings-ui` are merged into it and can go, as can the five `worktree-agent-*` branches of
  the background jobs (all merged).
