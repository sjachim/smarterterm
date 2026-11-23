# STATE — smarterterm (Intelligent Terminal for Ubuntu, GTK4 + Rust)
Updated: 2026-11-23 · by Claude Code (Fable 5.2)

## Goal
A Linux (Ubuntu first) terminal emulator in Rust + GTK4 that matches Microsoft's Intelligent Terminal
in features and look (agent pane, sidebar, error detection, agent management), plus modern terminal
features (24-bit colour, Unicode, inline images, clipboard, drag and drop), session persistence
(built-in, tmux, screen), LaTeX/Markdown rendering, first-class bash/zsh/fish/nushell/Python support
and good integration with Gemini, OpenAI, Claude and Grok. MIT-licensed.

## Status
Milestone M1 (one working terminal) is functionally complete: `smarterterm` opens a window and runs a
shell with colours, Unicode, inline images (iTerm2, kitty, sixel), keyboard input through an input
method, mouse selection, copy and paste, mouse reporting to programs, cursor shapes, zoom, scrollback
and resize. 32 tests pass, lints and `cargo deny` clean. Szymon ran the first build on the real desktop
(GNOME 46, Wayland) on 2026-11-23 and reported that it worked; everything since (images, selection,
mouse reporting, input method, zoom, row cache) has only been verified on a private Xvfb display.
Branch `m1-gtk-window`, all committed; no `main` branch and no remote yet.

## In progress
- Nothing half-done.

## Next
1. Szymon: run `cargo run --release -p st-app` on the desktop again and try vim/htop with the mouse,
   dead keys or a CJK input method, touchpad scrolling, Ctrl+Plus/Minus.
2. M2: tabs, splits, profiles, colour schemes, `settings.json`, actions, command palette (libadwaita).
   `TerminalView` is the building block; the app needs a window shell around several of them.
3. M1 leftovers, none blocking: procedural box-drawing glyphs, animated images, wide-glyph centring,
   auto-scroll while dragging, right-click menu, font and colour settings (arrive with `settings.json`).
4. Spike B: try building upstream `tools/wta` on Linux to measure how much is reusable.
5. Spike C: LaTeX engines (`mitex`+`typst` vs `mathjax_svg`+`resvg`) on a formula corpus.

## Blockers & open questions
- Port upstream WTA or write a smaller helper to the same design? (Spike B informs this.)
- Baseline Ubuntu 24.04 (GTK 4.14, libadwaita 1.5) or newer? Assumed 24.04 until told otherwise.
- libadwaita restyled (assumed) or plain GTK4? `st-app` uses plain GTK4 so far.
- Name and icon; the application id `dev.smarterterm.Smarterterm` is a placeholder.
- Is 15-25 MB/s parsing acceptable long-term, or should a faster engine be evaluated behind `st_core::Emulator`?

## Decisions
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
- 2026-11-23 Rust installed with rustup (stable 1.100) at Szymon's approval; apt's newest is 1.89.

## Gotchas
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
  `paste`, `mouse`, `text_between`, `word_at`, scrollback, zones); 27 tests.
- `crates/st-pty/src/lib.rs` — `spawn`, `Pty`, `Command`; 5 tests running real programs through a PTY.
- `crates/st-gtk/src/lib.rs` — `TerminalView` widget: PTY reading, keys and input method, mouse (selection and
  reporting), copy/paste, scroll, zoom, resize. `crates/st-gtk/src/render.rs` — painting: row cache, text, images,
  selection, cursor, preedit. No automated tests yet; checked by screenshots.
- `crates/st-app/src/main.rs` — the `smarterterm` binary: `cargo run -p st-app [-- -e PROGRAM ARGS]`.
- `tools/xvfb-shot.sh <display> <seconds> <out.png> [program]` — run on a private Xvfb display and screenshot
  (verified 2026-11-23). Synthetic keys: `python3 -I ~/src/waypointz/tools/xdo.py` with `DISPLAY=:<n>` (XTest; xdotool is not installed).
- `cargo test --workspace` (32 pass) · `cargo clippy --workspace --all-targets` (clean) · `cargo deny check` (all ok)
  · `cargo run --release -p st-core --example throughput` — all verified 2026-11-23.
- `docs/research/initial-research.md` — research, licences, milestones, decisions; section 18 has the spike results.
- `docs/screenshots/` — test pattern, bash session, inline images, selection; all from Xvfb runs.
- Upstream: https://github.com/microsoft/intelligent-terminal (MIT, v0.3.3213 on 2026-11-19).

## Done (recent)
- 2026-11-23 Mouse reporting to programs (vim checked), input method with compose sequences, cursor shapes and
  blink, zoom, per-row render cache (pixel-identical output), selection dropped when its text changes.
- 2026-11-23 Inline images painted (iTerm2, kitty, sixel); mouse selection (drag, word, line), Ctrl+Shift+C,
  primary selection and middle-click paste; fallback-font baseline fixed. Verified by screenshots and `xclip`.
- 2026-11-23 `st-gtk` + `st-app`: window with a working shell; verified by screenshots: styles and colours,
  Unicode, grid alignment, interactive bash, `less`, resize (24x80 → 33x111), paste, Shift+PageUp scrollback.
- 2026-11-23 `st-core` frame/keys/paste/scrollback API; throughput example.
- 2026-11-23 First commit `2218ce7`: research, `st-core`, `st-pty`, licence allow-list.
