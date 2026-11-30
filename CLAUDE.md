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

### Unattended runs (Szymon, 2026-11-24)

Szymon does not want to shepherd the work. When he leaves it running:

- Work through the queue in `STATE.md` in one long run. Do not stop to report after each piece
  or to ask a question.
- A decision that would need him: take the safest default, record the question and the choice in
  `docs/OPEN-QUESTIONS.md`, and carry on with something that does not depend on it.
- Keep `docs/NIGHT-REPORT.md` current as you go (newest run first): what was done, what was
  verified and how, what failed, what needs him. It is what he reads first.
- Standing permissions he gave for this: real agent CLIs may be run for testing (Claude, Codex,
  Gemini, with their accounts and quota, including the npm ACP adapters via `npx`), but sparingly,
  a few short prompts per check; the KaTeX fonts (SIL OFL 1.1) may be bundled.
- Unchanged limits: no pushing, no sudo, no system packages, no dotfile changes, never the real
  desktop or his open smarterterm windows (use Xvfb and a private `XDG_RUNTIME_DIR`), never kill
  processes you did not start. Stop and write it up if free disk space falls below 10 GB.

## Build and test

Rust comes from rustup (`~/.cargo/bin`; run `. ~/.cargo/env` in a shell that predates the install).
Build with `PKG_CONFIG=/usr/bin/pkg-config` when another `pkg-config` (Homebrew's) comes first in `PATH`:
the GTK `-sys` crates' build scripts then find none of Ubuntu's libraries.

- `cargo test --workspace` — unit tests; `st-core` tests run headless (no display needed).
- `cargo clippy --workspace --all-targets` — lints; keep it warning-free.
- `cargo deny check` — licence allow-list, advisories, sources. Run after any dependency change.
- `cargo run -p st-app [-- -e PROGRAM ARGS]` — the app. From an agent session, never run it bare: it
  would open on the real desktop. Use `tools/xvfb-shot.sh <display> <seconds> <out.png> [program]`,
  which runs it on a private Xvfb display and saves a screenshot.
- `cargo run --release -p st-core --example throughput` — emulator speed without rendering.
- `tools/build-wta.sh [--release]` — the vendored agent helper, with our product name in its texts.
  The app runs the release build of the helper when there is one, so after changing the helper
  rebuild with `--release` before testing through the app.
- `tools/gui-smoke.sh [display]` — the whole app on a private Xvfb display, driven with synthetic
  keys and mouse (`tools/xtest.py`) and checked through `stctl`: 298 checks from typing to the agent
  pane (a mock agent, and `stlocal` with a stand-in for Ollama), tmux tabs, SSH host profiles, tmux and our own helper on a host (a stand-in `ssh`), the quake window, layout and scrollback restore and hosted sessions. Run it after any change to `st-gtk` or `st-app`
  (`cargo build --workspace` first, and `cargo build -p st-session --example take` for its takeover
  check: `cargo test` does not rebuild the binaries).
- `tools/ssh-trial.sh [display [port]]` — sessions on a host (`tmuxSession`, `hostSessions`) over real
  OpenSSH: a private sshd on 127.0.0.1 run as the user with keys and a home of its own, the
  connection killed and found again (23 checks, about four minutes). Run it after a change to
  `st-app/src/tmux.rs`, `remote.rs`, `ssh.rs` or `st-session`.
- `tools/build-host-helpers.sh` — the session helper (`sthost`) for hosts of other kinds than this
  machine, static, for every musl Linux target rustup has (`aarch64-unknown-linux-musl` is installed
  here); into `target/host-helpers`, which the app in a checkout and `tools/build-deb.sh` both use.
  Run it before building a package, after a change to `st-session`, `st-core` or `st-pty`.
- `tools/wayland-check.sh` — what only a Wayland compositor shows (18 checks): the quake window asked
  for from another program, and shown and hidden many times in a row, a window behind seen through a pane with an `opacity`, and a tab dragged out onto another program's window (a real drag through the compositor's pointer), under a private headless GNOME
  Shell with its own D-Bus session, runtime directory and virtual keyboard. Xvfb cannot stand in for
  this. Run it after a change to how windows are shown, hidden or brought forward, or to how a window's or a pane's background is drawn, or to tab dragging.
- `tools/secret-service-check.sh` — an endpoint's API key through the Secret Service: a private
  GNOME Keyring in a private D-Bus session (own home, runtime directory and password); smarterterm's
  ignored test stores a key (`st-app/src/secrets.rs`), the helper's reads it back, `secret-tool`
  finds it. Run it after a change to how keys are stored or read.
- `tools/a11y-check.sh [display]` — what a screen reader reads, sees selected and is told of the text's look (AT-SPI, 20 checks; also the About box), on a private Xvfb display inside a private
  D-Bus session whose only service is the accessibility bus. Never use a plain `dbus-run-session` for
  such tests: its standard service directories start portals, gvfs and the keyring with the real
  `XDG_RUNTIME_DIR`, which reach the user's desktop session.

`vendor/intelligent-terminal/` is upstream's agent orchestrator, vendored and being ported to Linux.
It is outside the Cargo workspace: build and test it from `vendor/intelligent-terminal/tools/wta`
as `VENDORED.md` there describes. Keep local changes small and `cfg`-gated so upstream can be
re-synced; never reformat or reorganise upstream files.

## Conventions

- Only `st-core` may depend on `wezterm-term`; everything else uses `st_core::Emulator` and its types.
- Only `st-gtk` and `st-app` may depend on GTK; `st-core` and `st-pty` stay headless and testable without a display.

- Target baseline: Ubuntu 24.04 LTS (GTK 4.14, libadwaita 1.5, GNOME 46, Wayland first, X11 working).
- Nothing specific to Szymon's own setup in tracked files or commit messages: no names or addresses
  of his machines, key files, home paths or his own settings. Write "a host", "a Raspberry Pi";
  tests use made-up names. Facts about his machines belong in his knowledge base (`DECISIONS.md`, 2026-11-29).
- GUI tests and screenshots run on a private Xvfb/headless display, never on the real desktop (`DISPLAY=:0`).
- Anything that starts smarterterm for a test must set `SMARTERTERM_TMUX_SOCKET` and `SCREENDIR` to private
  paths (and `DBUS_SESSION_BUS_ADDRESS` to a path that does not exist): otherwise "Attach to tmux" and
  "Attach to screen" reach the user's own sessions, and notifications and links reach the real desktop.
  `tools/gui-smoke.sh` does all three.
