# smarterterm

A Linux (Ubuntu) counterpart of Microsoft's Intelligent Terminal: a GTK4 terminal emulator written in
Rust with native AI-agent integration (ACP), aiming for near-identical features and look.

Start from `STATE.md` (where the work stands) and `docs/research/initial-research.md` (what was found
and why the stack was chosen).

## Licence rule (hard constraint, set by Szymon 2026-11-23)

This project is MIT-licensed. Never copy or adapt code from sources whose licence is incompatible
with MIT.

- OK to copy/adapt, keeping the copyright notice (add it to `NOTICE.md`): MIT, BSD-2/3-Clause, ISC,
  Apache-2.0, Zlib, Unlicense/CC0. Upstream `microsoft/intelligent-terminal`, `microsoft/terminal`,
  WezTerm, Ghostty, Rio and foot are MIT.
- Reference for behaviour only, never for code: GPL/AGPL/LGPL/MPL projects (kitty, VTE, GNOME
  Terminal, Ptyxis, COSMIC Terminal, Warp, Zed's terminal crate, Tilix, Terminator) and anything with
  no licence file (e.g. Pan-Maciek/LaTeRm).
- Dynamic linking to LGPL system libraries (GTK, libadwaita, Pango) is fine; vendoring their source is not.
- Every new dependency: check its licence first and record it in the research doc's dependency table.
  `cargo deny` should enforce the allow-list once the workspace exists.
- Microsoft, Copilot and other vendors' names, logos and icons are trademarks, not covered by MIT:
  use our own name, icon and artwork.

## Working agreement (Szymon, 2026-11-23)

- Progress without asking: pick the next item from `STATE.md` and carry on. Subagents are welcome
  for independent work (spikes, research, isolated crates).
- Commit locally at each verified checkpoint, on a feature branch. Do not push or create a remote
  without being asked.
- Still ask before anything that touches the machine outside this repository (installing system
  packages, changing dotfiles) or that cannot be undone.

## Build and test

Rust comes from rustup (`~/.cargo/bin`; run `. ~/.cargo/env` in a shell that predates the install).

- `cargo test --workspace` — unit tests; `st-core` tests run headless (no display needed).
- `cargo clippy --workspace --all-targets` — lints; keep it warning-free.
- `cargo deny check` — licence allow-list, advisories, sources. Run after any dependency change.
- `cargo run -p st-app [-- -e PROGRAM ARGS]` — the app. From an agent session, never run it bare: it
  would open on the real desktop. Use `tools/xvfb-shot.sh <display> <seconds> <out.png> [program]`,
  which runs it on a private Xvfb display and saves a screenshot.
- `cargo run --release -p st-core --example throughput` — emulator speed without rendering.

`vendor/intelligent-terminal/` is upstream's agent orchestrator, vendored and being ported to Linux.
It is outside the Cargo workspace: build and test it from `vendor/intelligent-terminal/tools/wta`
as `VENDORED.md` there describes. Keep local changes small and `cfg`-gated so upstream can be
re-synced; never reformat or reorganise upstream files.

## Conventions

- Only `st-core` may depend on `wezterm-term`; everything else uses `st_core::Emulator` and its types.
- Only `st-gtk` and `st-app` may depend on GTK; `st-core` and `st-pty` stay headless and testable without a display.

- Target baseline: Ubuntu 24.04 LTS (GTK 4.14, libadwaita 1.5, GNOME 46, Wayland first, X11 working).
- GUI tests and screenshots run on a private Xvfb/headless display, never on the real desktop (`DISPLAY=:0`).
