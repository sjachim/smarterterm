# STATE — smarterterm (Intelligent Terminal for Ubuntu, GTK4 + Rust)
Updated: 2026-11-23 · by Claude Code (Fable 5.2)

## Goal
A Linux (Ubuntu first) terminal emulator in Rust + GTK4 that matches Microsoft's Intelligent Terminal
in features and look (agent pane, sidebar, error detection, agent management), plus modern terminal
features (24-bit colour, Unicode, inline images, clipboard, drag and drop), session persistence
(built-in, tmux, screen), LaTeX/Markdown rendering, first-class bash/zsh/fish/nushell/Python support
and good integration with Gemini, OpenAI, Claude and Grok. MIT-licensed.

## Status
Milestone M1 started, headless half done: the emulator core (`st-core`) and PTY layer (`st-pty`)
build and pass 18 tests. No window yet: the GTK development packages are not installed (needs sudo).
First commit is on branch `docs/initial-research`; there is no `main` branch yet and no remote.

## In progress
- Nothing half-done.

## Next
1. Szymon: `sudo apt install -y libgtk-4-dev libadwaita-1-dev build-essential`.
2. Spike A / M1 window: `st-gtk` terminal widget (GSK + Pango renderer over `st_core::Emulator`), a bare
   `st-app` window running the login shell through `st-pty`. Measure throughput at 4K and a full-screen TUI.
   `st-core` needs a render-oriented API first: rows changed since a sequence number, cursor shape,
   image textures, scrollback access, key and mouse encoding.
3. Spike B: try building upstream `tools/wta` on Linux to measure how much is reusable.
4. Spike C: LaTeX engines (`mitex`+`typst` vs `mathjax_svg`+`resvg`) on a formula corpus.

## Blockers & open questions
- GTK dev packages not installed (Next 1).
- Port upstream WTA or write a smaller helper to the same design? (Spike B informs this.)
- Baseline Ubuntu 24.04 (GTK 4.14, libadwaita 1.5) or newer? Assumed 24.04 until told otherwise.
- libadwaita restyled (assumed) or plain GTK4?
- Name and icon.

## Decisions
- 2026-11-23 Licence is MIT; no code from MIT-incompatible sources — Szymon's instruction. Rule in `CLAUDE.md`,
  enforced by `deny.toml`.
- 2026-11-23 Language Rust, toolkit GTK4, target Ubuntu — Szymon's instruction.
- 2026-11-23 Emulator core: `wezterm-term`, pinned to WezTerm commit `89e01990` — accepted by Szymon on
  condition of MIT compatibility; all 239 resolved packages are permissively licensed (research doc 13.1).
  (rejected: `libghostty-vt`, kitty images only and needs Zig; VTE widget, no iTerm2/kitty images on 24.04)
- 2026-11-23 Agent pane: a ratatui TUI inside a pane, as upstream — same condition, both crates MIT.
  (rejected: native GTK chat widgets)
- 2026-11-23 Only `st-core` depends on `wezterm-term`; the rest uses `st_core::Emulator`, so the engine stays swappable.
- 2026-11-23 PTY via `portable-pty` 0.9 (MIT, from WezTerm).
- 2026-11-23 Rust installed with rustup (stable 1.100) at Szymon's approval; apt's newest is 1.89.

## Gotchas
- `wezterm-term` delivers replies (to DA1 etc.) on its own writer thread, after `advance_bytes` returns.
  Tests must wait on a channel, not read a buffer straight after feeding.
- `Screen::visible_lines()` in `wezterm-term` is test-only; use `phys_range` + `lines_in_phys_range`.
- `ColorAttribute` lives in `wezterm_term::color`, not the crate root.
- Image protocols need the pixel size of the grid in `TerminalSize`, or images get no cells.
- On Linux, reading a PTY master returns EIO (not EOF) once the child has exited: treat it as end of output.
- The first build clones the whole WezTerm repository (about 1.5 minutes here).
- WezTerm's own licence allow-list includes LGPL-2.1 and MPL-2.0 for parts we don't use; ours rejects both.
- `wezterm-term` pulls a second git source: `wez/finl_unicode` (branch `no_std`, permissive). Both git
  sources are listed in `deny.toml`; any other git source fails `cargo deny check`.
- cargo-deny counts a git dependency without `version` as a wildcard: keep `version = "0.1.0"` on `wezterm-term`.
- Upstream's agent pane is a ratatui TUI in a terminal pane, not native widgets; the C++ side does not speak ACP.
- Pan-Maciek/LaTeRm has no licence file: idea only, no code.
- Microsoft/agent-vendor names and logos are trademarks: own artwork only.
- GUI tests must run on a private Xvfb display, never `DISPLAY=:0` (see KB how-to).
- Shells started before the rustup install need `. ~/.cargo/env` to find `cargo`.

## Key paths & commands
- `crates/st-core/src/lib.rs` — `Emulator`, `CellInfo`, `Color`, `GridSize`; 13 tests (colour, Unicode, iTerm2/kitty/sixel
  images, OSC 8, OSC 133, OSC 7, DA1, resize).
- `crates/st-pty/src/lib.rs` — `spawn`, `Pty`, `Command`; 5 tests running real programs through a PTY into the emulator.
- `cargo test --workspace` (verified 2026-11-23, 18 pass, 30 consecutive runs clean) · `cargo clippy --workspace --all-targets`
  (clean) · `cargo deny check` (cargo-deny 0.22: advisories, bans, licenses, sources all ok on 2026-11-23).
- `docs/research/initial-research.md` — findings, recommendations, licences, milestones, decisions.
- `CLAUDE.md` — licence rule, build commands, conventions. `deny.toml` — licence allow-list. `NOTICE.md` — copied-code notices.
- Upstream: https://github.com/microsoft/intelligent-terminal (MIT, v0.3.3213 on 2026-11-19).

## Done (recent)
- 2026-11-23 `st-pty` crate: programs run on a PTY, output drives the emulator, input and exit codes round-trip.
- 2026-11-23 `st-core` crate over `wezterm-term`: 24-bit colour, Unicode clusters, three image protocols,
  hyperlinks, shell-integration zones proven headlessly.
- 2026-11-23 Rust toolchain installed; Cargo workspace created; full transitive licence check.
- 2026-11-23 Repo created; research on upstream, stack, prior art, sessions, rich output, shells, providers.
