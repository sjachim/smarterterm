# Night report

What happened while Szymon was away. Newest run first. Each entry says what was done, how it was
verified, what failed or is unverified, and what needs him.

## Run of 2026-11-24 (started about 01:25)

Instructions for this run: agent pane first; real agent CLIs allowed for testing; KaTeX fonts may
be bundled; keep the machine awake.

Status: in progress. This section is rewritten as the run goes on.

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
- **Codex** answered the same one prompt through its npm adapter, so all three real agents work.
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
- Checks at the last commit: 157 tests pass, `cargo clippy` and `cargo deny check` clean. The
  vendored crate's own test suite was not re-run after its two small changes.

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

- Try it on the real desktop: `cargo build --release -p stctl && tools/build-wta.sh --release`, then
  `cargo run --release -p st-app`, Ctrl+Shift+. Without `"acpAgent"` in the settings it picks Claude
  (first one found installed), which starts through `npx`.
- The questions in `docs/OPEN-QUESTIONS.md`.
