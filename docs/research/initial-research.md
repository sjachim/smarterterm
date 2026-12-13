# Initial research — smarterterm

Date: 2026-11-23. Scope: what Microsoft's Intelligent Terminal is, what a GTK4 + Rust equivalent for
Ubuntu needs, and which building blocks are available under MIT-compatible licences.

Claims are marked where they were not checked today: **(unverified)** means "from memory or from a
project's own description, confirm before relying on it". Everything else was read from the upstream
repository, crates.io, GitHub metadata or this machine on the date above.

## 1. Summary and recommendations

| Question | Recommendation | Main reason |
|---|---|---|
| Terminal emulation core | `wezterm-term` (MIT), as a git dependency | Only MIT Rust core with iTerm2 + sixel + kitty images built in |
| Fallback core | `libghostty-vt` (MIT/Apache) | Excellent engine, but kitty images only, needs Zig 0.17 + Rust 1.96, pre-1.0 |
| Rejected: VTE widget | Not used | Ubuntu 24.04 ships VTE 0.76: no iTerm2/kitty images; LGPL C widget limits what we can draw |
| Rendering | Custom GTK4 widget drawing with GSK render nodes + Pango | Native text quality, HiDPI/fractional scaling for free; no own GL stack |
| UI toolkit | GTK 4.14 + libadwaita 1.5, restyled with CSS to the Windows Terminal look | Baseline of Ubuntu 24.04; tab view, split view and dialogs come ready |
| Agent protocol | ACP via `agent-client-protocol` (Apache-2.0) | Same protocol as upstream; Claude, Codex, Gemini, Copilot, OpenCode all reachable |
| Agent pane UI | A TUI helper process running inside an ordinary pane, as upstream does | Looks the same as upstream; reuses the terminal renderer; works over SSH |
| Process model | UI + one daemon (`smartertermd`) owning PTYs, the agent pool and the control socket | Gives detach/attach, "keep running" tabs and agent sharing in one design |
| Control plane | JSON-RPC over a Unix socket + `stctl` CLI | Replaces upstream's COM server + `wtcli` |
| tmux | Control mode (`tmux -CC`) mapped to native tabs and splits | The only integration that gives native UI over a tmux session |
| GNU screen | Discovery and attach, plus `screen -X/-Q` for agent access | screen has no control mode |
| Direct model access | A built-in ACP agent with per-provider back ends (Anthropic, OpenAI, Gemini, xAI, local) | The terminal then speaks one protocol; providers are plug-ins behind it |

The emulator core and the agent-pane approach were accepted on 2026-11-23; the remaining open
decisions are in section 17.

## 2. What upstream is

- Repository: [microsoft/intelligent-terminal](https://github.com/microsoft/intelligent-terminal). MIT.
  Created 2026-05-18, 2,264 stars, latest release v0.3.3213 (2026-11-19).
- "A fork of Windows Terminal with native agent integration". Windows 10 2004+ only. Ships as a
  separate app next to Windows Terminal.
- Everything Windows Terminal has (tabs, panes, profiles, themes, settings, command palette) plus the
  agent features below.
- Works with any agent CLI that speaks the [Agent Client Protocol](https://agentclientprotocol.com).
  Built-in providers: GitHub Copilot (default), Claude, Codex, Gemini, OpenCode, Google Antigravity,
  plus `custom:<name>` commands.
- The terminal itself calls no cloud API. It is a local transport between the user, the shell context
  and the chosen agent CLI.

### 2.1 Agent features to match

| Feature | Behaviour |
|---|---|
| Agent pane | Docked pane (bottom by default; top/left/right) with a chat UI. Has the shell output of the tab as context. Never runs a command without approval: each suggestion offers **Run command**, **Insert in Terminal**, or dismiss. One pre-warmed pane per tab; toggling hides it without ending the session. |
| Slash commands | `/agent`, `/clear`, `/config`, `/fix [hint]`, `/help`, `/model`, `/move left\|right\|up\|down`, `/new`, `/restart`, `/sessions`, `/stop`. |
| Error detection | Shell emits OSC 133;D with an exit code. Non-zero lights an indicator in the status bar. Modes: off / detect (default, local only) / detect and fix (sends ~30 lines of context to the agent). One shot per prompt, to avoid loops. |
| Sidebar | Vertical tab list with per-tab metadata (cwd, git branch, agent status), an "Agents only" filter, search, and a collapsible "Recent agent sessions" section. Horizontal tabs remain available. |
| Agent status bar | Bottom of the window: agent-pane toggle, error indicator, sessions button, remaining context and session cost. |
| Agent management | List of live agents and past sessions; resume a conversation. |
| Command palette | `?<prompt>` delegates a task to an agent in a background tab, with the active pane as context. |
| Native agent profiles | Installed agent CLIs appear as profiles in the new-tab menu, with their own icons. |
| "Agent" focus badge | A small pill on the pane the agent is currently attached to. |
| Image paste | Alt+V pastes a clipboard image into the chat (sent as an ACP image block). |
| BYOK | OpenAI-compatible endpoint (base URL, model id, optional key) for Copilot and OpenCode; keys in the OS credential store; keyless local Ollama works. |
| Program status | OSC 7501 (`state=working\|blocked\|done\|error`) from any program updates the tab's status, including over SSH. |
| Headless mode | Per-tab "keep running in the background after closing the tab or window". |
| Restore | Window layout and scrollback restored after close or crash; agent conversations resumed. |
| Markdown | Agent replies are formatted as Markdown once streaming stops. |

Default shortcuts: Ctrl+Shift+. (toggle agent pane), Ctrl+Shift+I (focus agent pane), Ctrl+Alt+.
(open with error context), Ctrl+Shift+/ (agent management), Ctrl+Shift+S (sidebar), Ctrl+Shift+G
(agents-only filter), Alt+Shift+/ (palette in prompt mode), Alt+Shift+B (interactive agent tab),
Alt+V (paste image).

### 2.2 How it looks (from the README screenshots)

- Dark, flat Windows-Terminal chrome. Tabs sit in the title bar: profile icon, title, close button,
  then `+` and a `v` dropdown; window controls on the right.
- Sidebar mode: a ~250 px left column, slightly translucent. Header row "Tabs" with search and
  filter icons. Each row: icon, title, a status line ("Idle", "Working" in green with a spinner) and
  the cwd in a smaller muted font. Selected row is a darker rounded rectangle with a close button.
  "Recent agent sessions" is a collapsible row at the end.
- Agent pane: a thin accent-blue rule on its top edge when focused; a one-line header
  ("Copilot · Windows v1.0.105 · GPT-6.1 Sol": icon, agent, version, model); a monospace transcript
  (`> prompt`, `✓ Run · description`, bulleted replies); a bordered single-line input with the
  placeholder "> Ask anything, / for commands..".
- Suggested command card: the command in a bordered box, then `[ Run command ]` (highlighted) and
  `Insert in Terminal`, with a hint line listing the keys.
- Status bar: ~28 px, darker than the terminal. Left: pane-toggle icon, warning triangle that turns
  amber with "Error detected: Ctrl+Alt+. to fix". Right: "Context Window: 19%" or a sessions icon.
- Command palette: a single text field floating at the top centre of the window.
- "Agent" badge: small blue pill at the bottom-right corner of a pane.

The agent pane is not built from native widgets. It is a terminal pane running a TUI. That is why its
text looks like terminal text, and it is what makes "looks almost the same" cheap for us.

### 2.3 How it is built

```
WindowsTerminal.exe (C++/WinUI)
  ├─ TerminalProtocolComServer   COM IProtocolServer, discovered through $WT_COM_CLSID
  ├─ SharedWta ─► wta --master   singleton; owns a pool of agent CLI processes (ACP over stdio)
  └─ per tab ─► wta helper       ratatui TUI in a ConPTY pane; ACP to master over a named pipe

agent or human ─► wta / wtcli ─► COM ─► Windows Terminal      (tmux-style control commands)
agent ─► session MCP endpoint (HTTP on loopback, per-session bearer) ─► owning helper ─► user confirms
```

- **WTA** (`tools/wta`, Rust, about 8 MB of source including tests) is the orchestrator: master,
  helper TUI, CLI, autofix, session tracking, hooks installer. Dependencies: tokio, clap, ratatui 0.30,
  crossterm 0.29, `agent-client-protocol` 1.3.0, tui-markdown, image, notify, reqwest. Only 16 files
  mention `cfg(windows)` and 21 mention `windows_sys`, so much of it is portable in principle.
- **C++ does not speak ACP.** The terminal only hosts panes, publishes events and executes control
  requests.
- **Session MCP tools** exposed to the agent: `run_command_in_current_shell`, `create_workspace`,
  `delegate_task_in_new_workspace`, `request_user_input`. They only present a confirmation card.
- **`wtcli`** commands: `list-windows`, `list-tabs`, `list-panes`, `list-profiles`, `active-pane`,
  `capture-pane [-l N] [--last-prompt]`, `pane-status`, `new-tab`, `split-pane`, `kill-pane`,
  `focus-pane`, `wait-for`, `listen`, `send-event`, `publish`, `info`, `send-keys`.
- **Agent hooks** (`tools/wta/wt-agent-hooks`): small plugin bundles for Claude, Codex, Copilot,
  Gemini, OpenCode and Antigravity that report agent lifecycle events back to the terminal. This is
  how sidebar status works for agents running as plain CLIs in a pane.
- **Launch commands**: Copilot, Gemini and OpenCode speak ACP themselves; Claude goes through
  `@agentclientprotocol/claude-agent-acp` and Codex through `@agentclientprotocol/codex-acp`
  (upstream starts them with `npx -y`).
- **Security model** (`doc/security-model.md`) is frank about gaps: any process in a pane can call
  `SendInput` on any pane, events are broadcast to every subscriber, confirmation settings default to
  `auto`, nothing is redacted. We can do better from the start (section 11.4).

### 2.4 Windows pieces and their Linux replacements

| Upstream (Windows) | smarterterm (Linux) |
|---|---|
| ConPTY | Unix PTY (`openpty` + `fork`/`exec`, e.g. `rustix` or `portable-pty`) |
| COM `IProtocolServer` + `wtcli`, `$WT_COM_CLSID` | JSON-RPC on a Unix socket in `$XDG_RUNTIME_DIR/smarterterm/`, `stctl`, `$SMARTERTERM_SOCKET` |
| Named pipe between helper and master | Unix domain socket |
| WinUI/XAML chrome | GTK4 + libadwaita widgets, custom CSS |
| Windows Credential Manager | Secret Service (GNOME Keyring) via `oo7` (MIT) |
| WinGet auto-install of Copilot CLI | Detect agents on `PATH`, show install instructions; never install silently |
| WSL profiles and distro-side agents | Dynamic profiles for SSH hosts, distrobox/toolbox, containers, tmux and screen sessions |
| PowerShell / Git Bash integration scripts | bash, zsh, fish, nushell and Python integration (section 10) |
| ETW telemetry | None |
| MSIX / Store | `.deb` first; Flatpak later (the sandbox complicates spawning host shells) |
| `settings.json`, `state.json` under LocalState | `~/.config/smarterterm/settings.json`, `~/.local/state/smarterterm/` |

## 3. Target platform (this machine, checked today)

| Item | Value |
|---|---|
| OS / desktop | Ubuntu 24.04.5 LTS, GNOME Shell 46, Wayland session |
| GTK 4 / libadwaita runtime | 4.14.5 / 1.5.0 (dev packages not installed) |
| VTE for GTK4 in apt | 0.76.0 (not installed) |
| Rust | **Not installed.** apt offers 1.75 (default), `rustc-1.85`, `rustc-1.89`; current crates need rustup |
| Zig | Not installed |
| C toolchain | gcc, meson, ninja, pkg-config present |
| Shells | bash 5.2.21, zsh 5.9. fish and nushell not installed |
| Python | 3.15.2, uv 0.11.6. No IPython |
| Multiplexers | tmux 3.6a, GNU screen 4.09.01 |
| Agent CLIs on PATH | `claude`, `codex`, `gemini`. No `copilot`, `opencode` (both tried from a scratch install on 2026-11-28, §11.1) |
| LaTeX / Markdown tools | pandoc 3.1.3. No LaTeX, typst or glow |

Needed before any code: `rustup` (stable toolchain) and
`sudo apt install libgtk-4-dev libadwaita-1-dev build-essential`.

GTK 4.14 and libadwaita 1.5 are the API ceiling if 24.04 stays the baseline. That still includes
`AdwTabView`/`AdwTabBar`, `AdwOverlaySplitView`, `AdwDialog`, `AdwToastOverlay`, and GTK's newer GL
renderer.

## 4. Terminal emulation core

| Option | Licence | Images | Notes |
|---|---|---|---|
| **`wezterm-term`** | MIT | iTerm2 (OSC 1337), sixel, kitty | Pure Rust. Not on crates.io: use a pinned git dependency. Active (commits to `term/` on 2026-11-20). README: "sixel and iTerm2 image support, OSC 8 Hyperlinks"; tree has `iterm.rs`, `sixel.rs`, `kitty.rs`, `image.rs`. Semantic zones (OSC 133) **(unverified)**. No GUI, no PTY: we feed bytes and read cells. |
| `libghostty-vt` 0.2.2 | MIT OR Apache-2.0 (Ghostty: MIT) | kitty only (`kitty_graphics.h`); no sixel image path found; iTerm2 OSC parser exists but image rendering unconfirmed | Very fast and correct. Build needs Zig 0.17 and Rust 1.96. Pre-1.0 API. Types are `!Send`. |
| `alacritty_terminal` 0.26 | Apache-2.0 | None, by project policy | Solid and widely embedded (Zed, COSMIC Terminal, iced_term). We would write all image support. |
| VTE via `vte4` 0.10 | bindings MIT; VTE itself LGPL **(unverified: LGPL-3.0-or-later)** | 0.76 on Ubuntu 24.04: no iTerm2/kitty; sixel is a build option | A finished GTK4 widget, the fastest route to a window with a shell. But it owns rendering, so inline rich blocks, agent badges and custom image protocols are out of reach, and its feature set is frozen to the distro version. |
| `vt100` 0.18 | MIT | None | Too small for this. |

**Recommendation: `wezterm-term`.** It is the only option that satisfies "inline images like iTerm2"
without writing an image stack, and MIT lets us patch it. Put it behind our own `Emulator` trait so
`libghostty-vt` can be swapped in later if it gains what we need.

Risks: git dependency (pin a commit; vendor if upstream moves); custom escape sequences may need a
small patch or a pre-parser (section 9.3); API stability is not promised.

## 5. Rendering in GTK4

A `gtk::Widget` subclass whose `snapshot()` emits render nodes:

- **Text** through Pango: font discovery and fallback via Fontconfig, shaping, emoji, optional
  ligatures. Lay out runs of cells with identical attributes, snap every cell to the grid, cache one
  render node per row and rebuild only rows the emulator reports as changed.
- **Box drawing, block elements, Powerline glyphs**: draw procedurally as rectangles and paths so
  they join without seams at any font size.
- **Backgrounds, cursor, selection, underline styles** (single, double, curly, dotted, coloured):
  plain colour and path nodes.
- **Images**: decoded pixels become `gdk::MemoryTexture`, placed with `append_scaled_texture`,
  clipped to the cell rectangle they occupy; animated images via a frame clock.
- GTK 4.14's GL renderer batches glyphs from an atlas, so this is GPU-accelerated without own GL code.

This approach is proven: VTE's GTK4 port draws with GSK **(unverified)**, and Forgetty (section 14)
states it pairs libghostty-vt with GTK4 + Pango rendering.

Fallback if profiling shows it too slow for full-screen redraws at 4K: a `GtkGLArea` with our own
glyph atlas, which is what Ghostty does on Linux. Keep the renderer behind a trait so this is a
replacement, not a rewrite.

Input: `GtkEventControllerKey` + `GtkIMMulticontext` for IME and dead keys; legacy and kitty keyboard
protocol encoding (both cores provide encoders); mouse reporting modes 1000/1002/1003/1006/1016.

## 6. Modern terminal feature checklist

| Area | Items |
|---|---|
| Colour | 16/256 palette, 24-bit SGR (`38;2;r;g;b`, colon form too), OSC 4/10/11/12 set and query, `COLORTERM=truecolor`, light/dark notification (mode 2031) |
| Unicode | Grapheme clusters (mode 2027), wide and zero-width characters, emoji with variation selectors and ZWJ sequences, combining marks, fallback fonts, bidirectional text as a later item |
| Images | iTerm2 OSC 1337 `File=` (inline and multipart), kitty graphics (APC `G`, including Unicode placeholders so images survive tmux), sixel |
| Keyboard | kitty keyboard protocol (fish 4 and nushell use it), modifyOtherKeys, bracketed paste (2004), focus events (1004) |
| Links | OSC 8 hyperlinks, plus regex URL and file-path detection with Ctrl+click |
| Shell integration | OSC 133 A/B/C/D prompt marks, OSC 7 and OSC 9;9 cwd, OSC 633 (VS Code) as an alias, OSC 2 title, OSC 9;4 progress, OSC 7501 program status |
| Clipboard | OSC 52 read/write with a permission prompt for reads |
| Notifications | OSC 9, OSC 99, OSC 777 mapped to desktop notifications |
| Sync and reflow | Synchronized output (mode 2026), reflow on resize, in-band resize reports (2048) |
| Identity | `TERM=xterm-256color` by default, `TERM_PROGRAM=smarterterm`, XTVERSION, XTGETTCAP, DA1/DA2 |
| Scrollback | Large configurable history, search with regex, jump between prompts, select a command's output |

## 7. Clipboard and drag and drop

Copy and paste:

- `gdk::Clipboard` for CLIPBOARD and `display.primary_clipboard()` for PRIMARY (select to copy,
  middle click to paste). Both work on Wayland and X11 through GTK.
- Paste goes through bracketed paste when the application enabled it. Multi-line or control-character
  pastes into a bare shell prompt show a confirmation, as Windows Terminal does.
- Copy as plain text and as HTML (colours kept). Optional trimming of trailing spaces and re-joining
  of soft-wrapped lines. Block selection with Alt+drag.
- Image on the clipboard: into the agent pane it becomes an ACP image block (Alt+V upstream). Into a
  terminal pane, offer "paste as file path" (save to a temp file) because a PTY cannot carry pixels.
- OSC 52 for remote programs; reads need consent per pane.

Drag and drop (`gtk::DropTarget`, accepting `gdk::FileList`, `gdk::Texture`, text and URIs):

- Files onto a terminal pane: insert shell-quoted paths, quoting chosen for the shell running in that
  pane (POSIX, fish, nushell differ).
- Files or images onto the agent pane: attach to the prompt.
- Text: paste it. URLs: paste the URL.
- Dragging out: selected text as a drag source; tabs reorder and tear off into new windows
  (`AdwTabView` provides this); panes move between tabs as in upstream.
- A drop overlay shows what will happen before the user releases.

## 8. Sessions: tmux, screen, and a built-in equivalent

Model this as **domains**, a concept WezTerm uses: a domain is anything that can provide panes.

| Domain | What it is | Persistence |
|---|---|---|
| Local | PTYs owned by `smartertermd` on this machine | Survives closing or crashing the UI |
| tmux | A `tmux -CC` control-mode client, local or over SSH | Whatever the tmux server gives |
| screen | An attached `screen` in a pane | Whatever screen gives |
| SSH (later) | Our daemon on a remote host, tunnelled over SSH | Survives disconnects |

### 8.1 Built-in (the daemon)

`smartertermd` owns the PTYs and a headless emulator per pane. The GTK process is a client: it
receives screen state and deltas, sends input and resizes. Closing the window detaches; reopening
attaches with full scrollback, images included. This one mechanism delivers:

- upstream's **headless mode** ("keep this tab running in the background"),
- **restore after close or crash**, with live processes rather than replayed scrollback,
- detach/attach from another seat (`smarterterm attach` over SSH later),
- one agent pool shared by all windows (upstream's `wta-master` role).

Reference implementations with compatible licences: WezTerm's mux server (MIT), zmx (MIT), shpool
(Apache-2.0), abduco (ISC), Zellij (MIT). Two small prior-art terminals already do the daemon split
(cterm's `ctermd`, Forgetty).

Sequencing: start with PTYs inside the UI process behind a `Domain` trait, then move them into the
daemon. The trait boundary is what keeps that move cheap.

### 8.2 tmux control mode

`tmux -CC new -A -s name` turns the client into a text protocol instead of a drawn screen: commands
go in, replies come back framed by `%begin`/`%end`, and asynchronous notifications
(`%output %<pane> <data>`, `%window-add`, `%window-close`, `%layout-change`, `%session-changed`,
`%exit`, with `%pause`/`%continue` flow control from tmux 3.2) describe everything that happens.
Reference: [tmux wiki, Control Mode](https://github.com/tmux/tmux/wiki/Control-Mode).

Mapping: tmux window ↔ native tab, tmux pane ↔ native split (layout strings parsed from
`%layout-change`), `%output` ↔ bytes into that pane's emulator, keystrokes ↔ `send-keys -H`,
resize ↔ `refresh-client -C`. History is fetched with `capture-pane`. Because each pane gets our own
emulator, images, hyperlinks and shell-integration marks work inside tmux sessions.

This is the model iTerm2 made popular. WezTerm has an MIT implementation
(`mux/src/tmux_commands.rs`, 41 KB) to study and borrow from. tmux here is 3.6a, new enough for all
of it. It also works through `ssh host tmux -CC attach`, which gives remote persistent sessions
without installing anything of ours on the server.

### 8.3 GNU screen

screen has no control mode, so native tabs and splits over a screen session are not possible.
What is possible:

- **Discovery**: parse `screen -ls`, list sessions in the new-tab menu and sidebar ("Attach to …").
- **Attach in a pane**: `screen -x <session>` as an ordinary full-screen program.
- **Agent access without attaching**: `screen -S s -p w -X stuff …` to type, `-X hardcopy` to read,
  `-Q info|windows|title` to query (needs screen ≥ 4.1; this machine has 4.09). This is the approach
  already verified in the "Screen agent front end" idea in Szymon's knowledge base, and it lets the
  agent see and drive a screen window that a human is attached to elsewhere.
- Detect "this pane is inside screen/tmux" from the DCS passthrough and `$STY`/`$TMUX` hints, and wrap
  our own escape sequences accordingly.

## 9. Rich output: LaTeX and Markdown

### 9.1 What LaTeRm does

[Pan-Maciek/LaTeRm](https://github.com/Pan-Maciek/LaTeRm) (Scala, 2020, 14 stars) reserves a private
sequence, `ESC [ Y`, and treats everything up to the next `ESC [ Y` as a LaTeX expression to typeset
in place. Its README names the hard part: terminals assume every line has the same height, and
formulas do not. **The repository has no licence file, so no code may be taken from it.** Only the
idea is used here, and it is Scala anyway.

### 9.2 Design for smarterterm

Treat a rendered formula or document as an **inline image-like block**: it occupies a whole number of
cell rows and columns, scrolls with the text, and is placed by the same machinery as iTerm2 and kitty
images. That removes LaTeRm's variable-line-height problem.

- **Protocol**: one private OSC for "rich blocks", e.g.
  `OSC 7770 ; type=latex ; display=block ; <base64 source> ST` and `type=markdown`. Terminals that do
  not know an OSC ignore it, so a fallback (plain source text) can follow. The source text stays
  attached to the block, so copying a formula yields its LaTeX.
- **Helper commands**: `stex '\int_0^1 x^2\,dx'` and `stmd README.md` (a `glow`-like viewer). In
  smarterterm they emit the rich-block sequence. In another terminal they fall back to a kitty or
  iTerm2 image, or to ANSI-styled text.
- **Auto-detection** (optional, per profile): typeset `$…$` and `$$…$$` in command output, and render
  agent replies as Markdown with math. Off by default in shells, on in the agent pane.

Rendering engines, all MIT-compatible:

| Engine | Licence | Trade-off |
|---|---|---|
| `mitex` (TeX → Typst) + `typst` | Apache-2.0 | Pure Rust, high quality, no system TeX. Large dependency and compile time. Coverage of exotic packages limited. |
| `mathjax_svg` + `resvg` | Apache-2.0, MIT/Apache | MathJax fidelity, SVG output. Embeds a JavaScript engine **(unverified which one)**. |
| `pulldown-latex` → MathML | MIT | Tiny, but GTK has no MathML renderer, so it needs a layout engine we do not have. |
| System `latex` + `dvisvgm` | external process | Full LaTeX when the user has TeX Live. Optional back end only. Not installed here. |
| `tectonic` | MIT | Complete embeddable TeX engine; heavy, downloads bundles at run time. |

Recommendation: spike `mitex` + `typst` against `mathjax_svg` + `resvg` on a formula corpus, pick one
as the built-in engine, and allow system LaTeX as an opt-in back end.

**Spike result (2026-11-23, [spike-c-latex-engines.md](spike-c-latex-engines.md)):** neither. A third
engine found during the spike, **RaTeX** 0.1.16 (`ratex-parser`, `ratex-layout`, `ratex-render`; MIT;
a pure-Rust re-implementation of KaTeX using the KaTeX fonts, SIL OFL 1.1), is the recommendation:

| | mitex + typst | mathjax_svg + resvg | RaTeX |
|---|---|---|---|
| Works as published on crates.io | No: needs unreleased definitions and a 3-line patch | Yes | Yes |
| Build | 2 min 54 s, 318 crates | 40 s, 113 crates, downloads a 151 MB V8 library | 21 s, 72 crates |
| Added binary size | about 40 MB | about 37 MB | about 6 MB |
| First formula / later ones | 20 ms / 0.5 ms | 157 ms / 5-8 ms | 1 ms / 0.15-0.6 ms |
| Memory after 2000 formulas | 80 MB | 522 MB | 7 MB |
| Licence traps beyond `cargo deny` | a GPL Typst package and a GPL font behind a feature flag | none found | none found |

All three were legible at one terminal row (18 px) and report a baseline offset. RaTeX's limits: it
covers KaTeX's command set rather than full LaTeX, it is young (first release March 2026, still
0.1.x), and non-ASCII text inside `\text{}` needs a fallback font to be configured. System LaTeX stays
the opt-in back end for what it cannot do. The terminal must cap image size itself whichever engine
is used. Bundling the KaTeX fonts (OFL 1.1, a font licence, not a code licence) in the binary is a
decision for Szymon.

Markdown: parse with `pulldown-cmark` (MIT) or `comrak` (BSD-2-Clause); highlight code with `syntect`
(MIT); lay out headings, lists, tables, block quotes and code blocks with Pango into the block's cell
rectangle. Inside the agent pane's TUI, `tui-markdown` (MIT/Apache) is what upstream uses.

### 9.3 How custom sequences reach the renderer

Two ways, to be decided in a spike:

1. Patch `wezterm-term` to surface unknown OSCs to the host (MIT permits it).
2. A small pre-parser in front of the emulator (the `vte` parser crate, MIT/Apache) that removes our
   OSC from the stream, renders the block to pixels and injects an equivalent inline-image sequence.
   This keeps the emulator untouched and works with any core.

## 10. Shells and interpreters

All integration is by escape sequences, so the pipeline is shell-agnostic. What differs is how each
shell is made to emit them.

| Shell | Prompt marks (OSC 133) and cwd (OSC 7) | Notes |
|---|---|---|
| bash | Script using `PROMPT_COMMAND` and `PS0`, sourced from a guarded block in `~/.bashrc` | Preserve an existing `PROMPT_COMMAND`; safe under `set -u`. Upstream's installer is the model. |
| zsh | Script using `precmd` / `preexec` hooks | Works with prompt frameworks; mark prompt end inside `%{ %}`. |
| fish | Built in since fish 4.0 **(unverified)**; older versions need a `fish_prompt` wrapper | fish also requests the kitty keyboard protocol. |
| nushell | Config: `$env.config.shell_integration` with `osc133`, `osc7`, `osc633`, `osc2`, `osc8`, `osc9_9` **(unverified field names)** | Structured output; kitty keyboard optional. |
| Python REPL | A `PYTHONSTARTUP` file: `sys.ps1`/`sys.ps2` objects that emit marks, `sys.excepthook` reporting failure as OSC 133;D;1 | Python 3.13+ has the new multi-line REPL. 3.15 is installed here. |
| IPython | A startup file registering `pre_run_cell` / `post_run_cell` events | Rich display hooks map directly to our image and rich-block sequences. |

Injection without touching dotfiles is preferable where the shell allows it (the way kitty, WezTerm
and Ghostty do it: `ENV`/`--rcfile` for bash, `ZDOTDIR` for zsh, `XDG_DATA_DIRS` for fish). Fall back
to an explicit, reversible "Install shell integration" action that writes a sentinel-bracketed block.

**Python as a first-class profile.** A "Python" entry in the new-tab menu that starts `python3`,
`ipython` or `uv run python` in a chosen virtualenv, with:

- inline plots: a Matplotlib backend that writes figures with the kitty or iTerm2 protocol,
- inline images for PIL objects and inline tables for DataFrames through a display hook,
- SymPy and other objects with `_repr_latex_` typeset through the LaTeX rich block,
- tracebacks treated as command failures, so error detection and `/fix` work in the REPL,
- drag a `.py` file onto the pane to `%run` or `exec` it.

Profile auto-discovery on Linux: shells from `/etc/shells` (bash, zsh, dash here), fish and nushell
when present, Python/IPython, SSH hosts from `~/.ssh/config`, distrobox/toolbox containers, tmux and
screen sessions, and installed agent CLIs.

## 11. Agent integration

### 11.1 Protocol

ACP, client side, with the official Rust SDK `agent-client-protocol` (Apache-2.0, 5.5.1 today;
upstream pins 1.3.0). Protocol v1 is stable; v2 is in preview. The SDK also ships HTTP/WebSocket
transports, an `rmcp` (MCP) bridge and a conductor for proxy chains.

Agent CLIs on this machine: `claude` (through `@agentclientprotocol/claude-agent-acp`), `codex`
(through `@agentclientprotocol/codex-acp`), `gemini` (native ACP). Copilot and OpenCode are not
installed; on 2026-11-28 both were tried from a scratch npm install (`@github/copilot` 1.0.117,
`opencode-ai` 1.19.6), not on `PATH`:

- **OpenCode** `opencode acp` speaks ACP v1 and needs no account with a local provider in its config
  (Ollama through `@ai-sdk/openai-compatible`). Verified in the agent pane with `gemma4:26b`, down
  to a suggested command running in the shell, and `acpModel` choosing `ollama/qwen2.5:0.5b` over
  ACP. `opencode acp` hangs with `--model`/`-m`: its model is a session config option. Its terminal
  interface takes a first prompt as `--prompt`, a model as `--model provider/model`, a session as
  `--session ID`. The helper looked for `opencode.exe`/`.cmd` only (fixed, local change 10).
- **Copilot** `copilot --acp --stdio` answers `initialize` (ACP v1, `copilot-login` auth method) and
  refuses `session/new` with -32000 "Authentication required" until signed in; the agent pane then
  shows upstream's sign-in screen. Version 1.0.117 signs in through the browser on a desktop, which
  prints no code; the helper now runs `copilot login --device-code`, whose "enter code" line the
  screen shows (local change 10). Not tried signed in: no Copilot account here. Its terminal
  interface takes a first prompt as `-i PROMPT`, a model as `--model`, a session as `--resume ID`.

### 11.2 Model providers

Szymon's requirement: work well with Google Gemini, OpenAI, Anthropic Claude and xAI Grok. Two layers
cover it.

**Layer 1: agent CLIs over ACP** (what upstream does). Full coding agents with their own tools and
authentication.

| Provider | Route |
|---|---|
| Anthropic | Claude Code through the ACP adapter |
| OpenAI | Codex CLI through the ACP adapter |
| Google | Gemini CLI, native ACP |
| xAI | The Grok CLI (`grok` 1.0.92) speaks ACP natively: `grok agent stdio`. Verified 2026-11-24 with one prompt in the agent pane; it is the known agent `"grok"`. Also reachable through OpenCode or layer 2 |
| Any | GitHub Copilot CLI, OpenCode, `custom:<command>` |

**Layer 2: a built-in agent**, `smarterterm-agent`, that is itself an ACP *agent* and talks straight
to provider APIs. It needs no CLI install, only an API key, and it is the answer for Grok, for local
models and for users who want one consistent agent across providers. The terminal still speaks only
ACP.

| Provider | API | Notes |
|---|---|---|
| Anthropic | Messages API (`POST /v1/messages`), native | There is no official Anthropic Rust SDK, so this is raw HTTP + SSE streaming. Do not route Claude through an OpenAI-compatible shim. Default model `claude-opus-5-5`; adaptive thinking; streaming with tool use; handle `stop_reason: "refusal"`; prompt caching for the stable system prompt and tool list. |
| OpenAI | Responses / Chat Completions | `async-openai` (MIT) or raw HTTP. |
| Google | Gemini API, native | Also offers an OpenAI-compatible endpoint **(unverified)**. |
| xAI | OpenAI-compatible at `https://api.x.ai/v1` **(unverified)** | Same client as OpenAI with a different base URL. |
| Local | Ollama, llama.cpp, vLLM through OpenAI-compatible endpoints | Keyless. Szymon has an RTX 3090 with Ollama. |

Multi-provider crates to evaluate rather than hand-write four clients: `genai` (MIT/Apache; lists
OpenAI, Gemini, Anthropic, xAI, Ollama), `rig-core` (MIT), `llm` (MIT). A thin own trait over raw
HTTP keeps provider-specific features (thinking, caching, refusals) reachable, which generic crates
tend to flatten.

Keys live in the Secret Service through `oo7` (MIT), never in `settings.json`; environment variables
are honoured as a fallback. Model ids are fetched from each provider's models endpoint, not hard-coded.
The built-in agent gets the same four session tools as any other agent, plus read-only terminal
tools (`capture-pane`, `list-panes`).

### 11.3 Process model

```
smarterterm (GTK4 UI) ──Unix socket──► smartertermd
                                         ├─ panes: PTY + headless emulator each
                                         ├─ agent pool: one process per agent identity, ACP over stdio
                                         ├─ session MCP endpoint (per-session capability tokens)
                                         └─ control socket ◄── stctl, hooks, agents

agent pane = a pane whose child is `smarterterm-chat` (TUI), an ACP client of the daemon
```

### 11.4 Security choices to make early

Upstream's own review lists what went wrong; avoid repeating it:

- Control socket `0600`, peer checked with `SO_PEERCRED`.
- Capabilities scoped per pane: a process inside a pane gets a token for *its* pane. Reading other
  panes, sending input and creating panes are separate grants.
- Agent-requested input always goes through a visible confirmation unless the user turned on
  automatic approval for that session.
- Events are delivered to the subscriber that owns the pane, not broadcast.
- Auto-fix sends pane content to a model: off by default, with a clear indicator when on.
- Redact obvious secrets from context sent to agents and from logs.
- Escape sequences from pane output are untrusted: OSC 52 reads, rich-block file references and
  OSC 133 marks must not be able to trigger data disclosure on their own.

## 12. Windows Terminal baseline to reproduce

Tabs (rename, colour, duplicate, reorder, tear off); panes (split, resize, zoom, swap, move to tab);
profiles with defaults and per-profile appearance; colour schemes and themes; the command palette with
all actions; a JSON `settings.json` with a settings UI on top; key bindings and chords; search;
quake/drop-down mode; startup actions and command-line arguments (`new-tab`, `split-pane`,
`focus-tab`); broadcast input; snippets and the suggestions UI; scroll marks; read-only panes; window
restore.

Keep the **`settings.json` schema compatible with Windows Terminal** (`profiles.defaults`,
`profiles.list`, `schemes`, `themes`, `actions`, `keybindings`) plus upstream's agent keys
(`acpAgent`, `acpModel`, `agentPanePosition`, `autoErrorDetectionEnabled`, `autoFixEnabled`, …).
Existing schemes and documentation then apply directly.

Linux differences to accept: Wayland does not let an app position its own windows or grab global
hotkeys, so quake mode needs the GlobalShortcuts portal, which GNOME 46 lacks **(unverified)**; offer
it on X11 and newer desktops.

## 13. Licence policy and dependency table

The rule is in `CLAUDE.md`. Summary: copy or adapt only from MIT, BSD, ISC, Apache-2.0, Zlib or public
domain sources, keep their notices in `NOTICE.md`; GPL/AGPL/LGPL/MPL and unlicensed projects are
behaviour references only. Apache-2.0 dependencies are fine in an MIT project; their licence and any
NOTICE file ship with binaries.

| Dependency | Version seen | Licence |
|---|---|---|
| gtk4 / gsk4 (gtk-rs) | 0.11.5 | MIT |
| libadwaita (bindings) | 0.9.2 | MIT |
| GTK, libadwaita, Pango (system libraries, dynamically linked) | 4.14.5 / 1.5.0 / 1.52.1 | LGPL |
| wezterm-term, termwiz, portable-pty | git / 0.23.3 / 0.9.0 | MIT |
| libghostty-vt | 0.2.2 | MIT OR Apache-2.0 |
| alacritty_terminal | 0.26.0 | Apache-2.0 |
| vte (parser crate) | 0.15.0 | Apache-2.0 OR MIT |
| agent-client-protocol | 5.5.1 | Apache-2.0 |
| rmcp | 3.11.0 | Apache-2.0 |
| ratatui / crossterm / tui-markdown | 0.30 / 0.29 / 0.3.13 | MIT (ratatui, crossterm **unverified**), MIT OR Apache-2.0 |
| image, icy_sixel, resvg | 0.25.10 / 0.7.0 / 0.50.0 | MIT OR Apache-2.0 |
| pulldown-cmark / comrak / syntect | 0.13.6 / 1.2.0 / 5.3.0 | MIT / BSD-2-Clause / MIT |
| typst / mitex / mathjax_svg | 0.15.1 / 0.2.4 / 3.2.0 | Apache-2.0 (evaluated in spike C, not chosen) |
| ratex-parser / ratex-layout / ratex-render / ratex-types, and behind them ratex-lexer, ratex-font, ratex-font-loader, ratex-unicode-font, ratex-katex-fonts | 0.1.16, pinned exactly | MIT. The KaTeX fonts inside ratex-katex-fonts are SIL OFL 1.1 (see `NOTICE.md`). Chosen by spike C; a dependency of `st-rich` since 2026-11-24 |
| tiny-skia, tiny-skia-path / ab_glyph, ab_glyph_rasterizer, owned_ttf_parser / ttf-parser | 0.11.4 / 0.2.32, 0.1.10, 0.25.1 / 0.25.1 | BSD-3-Clause / Apache-2.0 / MIT OR Apache-2.0 (RaTeX's rasteriser and glyph outlines; tiny-skia is also a direct dependency of `st-rich` since 2026-12-13, for `stspark`'s charts) |
| fontdb, fontconfig-parser / system-fonts, sys-locale, memmap2, roxmltree | 0.23.0, 0.5.8 / 0.1.2, 0.3.2, 0.9.12, 0.20.0 | MIT / MIT OR Apache-2.0 (RaTeX's search for a system font for characters the KaTeX fonts lack) |
| fancy-regex, phf (with phf_macros, phf_generator, phf_shared), strict-num, core_maths / regex, regex-lite, fastrand, web-sys / arrayref / slotmap | 0.20.2, 0.13.1, 0.1.1, 0.1.1 / 1.13.2, 0.1.9, 2.5.0, 0.3.107 / 0.3.9 / 1.1.1 | MIT / MIT OR Apache-2.0 / BSD-2-Clause / Zlib (the rest of what RaTeX brings in) |
| png / base64 / nix | 0.17.16 / 0.22.1 / 0.29.0 | MIT OR Apache-2.0 / MIT OR Apache-2.0 / MIT (`st-rich` decodes RaTeX's PNG; `stex` encodes PNG and base64 and talks to the terminal; `st-core` carries a snapshot's images in base64) |
| libadwaita (bindings) / async-channel / shell-words / serde / serde_json | 0.9.2 / 2.5.0 / 1.1.1 / 1.0 / 1.0 | MIT; the rest MIT OR Apache-2.0 |
| genai / rig-core / async-openai | 0.7.5 / 0.47.0 / 0.43.0 | MIT OR Apache-2.0 / MIT / MIT |
| oo7 | 0.7.3 | MIT |
| rustix-openpty | 0.2.0 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| unicode-width, unicode-segmentation | 0.2.3 / 1.13.3 | MIT OR Apache-2.0 |
| regex (search in scrollback, `st-core`) | 1.13.2 | MIT OR Apache-2.0; its engine crates `regex-automata` and `regex-syntax` (same licence) were already in the tree through `fancy-regex` |
| pulldown-cmark, and behind it unicase (its other two dependencies, bitflags and memchr, were already in the tree) | 0.13.6 / 2.10.0 | MIT / MIT OR Apache-2.0. The Markdown parser of `st-rich` since 2026-11-24, with its default features off (no HTML renderer, no command-line program, so no `getopts` and no `pulldown-cmark-escape`). Tables, strikethrough, task lists, footnotes, GitHub alerts, YAML front matter and `$…$` math are options of the parser, not Cargo features: nothing more is pulled in for them |
| unicode-width (a dependency of `st-rich` since 2026-11-24: the columns a text takes when Markdown is wrapped) | 0.2.3 | MIT OR Apache-2.0 |
| zbus, for the vendored agent helper only (`vendor/intelligent-terminal/tools/wta`, Linux only, 2026-11-30: a custom model provider's API key from the Secret Service), and behind it zvariant, zbus_names, zbus_macros, zvariant_derive, zvariant_utils, zcheapstr, endi, uds_windows, winnow, async-executor, async-broadcast, async-recursion, enumflags2, ordered-stream, serde_repr, proc-macro-crate, toml_edit, toml_datetime, toml_parser, tempfile | 5.19.0 (zbus) | MIT, or MIT OR Apache-2.0 (each of the 22 packages it added to the helper's `Cargo.lock` checked); not in smarterterm's own workspace, so `cargo deny` does not see it |
| syntect with `default-fancy` (evaluated on 2026-11-24 for highlighting code blocks in `stmd`, **not added**) | 5.3.0 | MIT, and every one of the 48 packages it resolves to passes `deny.toml`. Measured in a scratch crate: 12.7 s more for a release build (105 s of CPU time), 3.5 MB more in the binary. Left out for another reason: its `default-syntaxes` and `default-themes` features compile Sublime Text's syntax definitions and a set of colour themes into the binary (dumps of 368 KB and 5 KB in the crate's `assets/`), and the crate carries no licence text for them. Bundling third-party material under its own licence needs Szymon's decision, as the KaTeX fonts did. Two of its dependencies, `bincode` 1.3.3 and `yaml-rust` 0.4.5, are flagged as unmaintained (RUSTSEC-2025-0141, RUSTSEC-2024-0320) |
| termwiz as a direct dependency of `st-core` (it names the keyboard encoding type `wezterm-term` returns, for `Emulator::snapshot`) / nix in `st-session` (`setsid` in `sthost`) | 0.24.0 from the same WezTerm commit as `wezterm-term` / 0.29.0 | MIT / MIT. Both were in the tree already: `wezterm-term` builds `termwiz`, `stex` uses `nix`. Spike D (`spike-d-session-host.md`) adds no package to `Cargo.lock` |
| wezterm-input-types as a direct dependency of `st-core` (its `KeyEvent::encode_kitty`, the kitty keyboard protocol's key encodings, which the engine leaves to its embedder) | 0.1.0 from the same WezTerm commit as `wezterm-term`, which already builds it | MIT |

### 13.1 Licence check of the chosen stack (2026-11-23)

Checked on crates.io: every direct dependency of `wezterm-term`, `termwiz`, `wezterm-cell`,
`wezterm-escape-parser` and `wezterm-surface` (47 crates), plus `ratatui`, `crossterm`, `tokio`,
`clap`, `serde_json` and `tracing` for the agent-pane TUI.

| Licence | Crates |
|---|---|
| MIT | crossterm, fancy-regex, filedescriptor, lru, nix, ordered-float, phf, ratatui, tokio, tracing, vtparse, wezterm-blob-leases, wezterm-color-types, wezterm-dynamic, wezterm-input-types; and the in-repo wezterm crates (repository licence MIT) |
| MIT OR Apache-2.0 | anyhow, base64, bitflags, cassowary, clap, csscolorparser, downcast-rs, fixedbitset, fnv, hex, humansize, image, lazy_static, libc, log, memmem, num-derive, num-traits, pest, pest_derive, serde, serde_json, sha2, siphasher, thiserror, ucd-trie, unicode-segmentation, url |
| MIT OR Zlib OR Apache-2.0 | miniz_oxide |
| MIT or Apache plus a Unicode data licence | wezterm-bidi, finl_unicode, unicode-normalization |
| WTFPL | terminfo |

All are permissive and compatible with shipping under MIT. Nothing copyleft appears in this subtree.

WezTerm's own workspace-wide allow-list also contains LGPL-2.1 and MPL-2.0, which come from parts of
WezTerm we do not use (its GUI); `deny.toml` in this repo rejects both, so `cargo deny check licenses`
fails if one ever enters our tree.

**Full transitive check (same day, after installing Rust 1.100).** With `st-core` depending on
`wezterm-term` at commit `89e01990`, `cargo metadata` resolves 239 packages. Every one carries a
permissive licence expression: MIT and/or Apache-2.0 (about 190), Unicode-3.0 / Unicode-DFS-2016 (ICU
and Unicode data, 22), BSD-2/3-Clause (9, the AVIF/EXR image codecs), Zlib, 0BSD, Unlicense, CC0,
WTFPL (`terminfo`), NCSA (`libfuzzer-sys`, alongside MIT/Apache). The only mention of a copyleft
licence is `r-efi`, offered as `MIT OR Apache-2.0 OR LGPL-2.1-or-later`: an either-or choice, taken
as MIT. No GPL, AGPL, MPL or LGPL-only package is present.

`cargo deny check` (cargo-deny 0.22) then passed on the workspace with `st-core` and `st-pty`:
advisories, bans, licences and sources all ok. It surfaced one thing the manual check missed:
`wezterm-term` pulls `finl_unicode` from a second git repository, `wez/finl_unicode` (the WezTerm
author's `no_std` branch; MIT OR Apache-2.0 plus the Unicode data licence). It is allowed explicitly
in `deny.toml`; `Cargo.lock` pins its exact commit.

Fonts: Cascadia Code (Windows Terminal's default) is under the SIL Open Font License **(unverified)**,
which allows bundling. Microsoft's and agent vendors' logos and names are trademarks: draw our own
icons.

## 14. Prior art

Compatible licences (code and design may be reused with attribution):

| Project | Licence | Language | Why it matters |
|---|---|---|---|
| [microsoft/intelligent-terminal](https://github.com/microsoft/intelligent-terminal) | MIT | C++, Rust | The target. `tools/wta` (Rust), prompts, hook bundles, specs. |
| [microsoft/terminal](https://github.com/microsoft/terminal) | MIT | C++ | Settings schema, actions, default schemes, behaviour reference. |
| [wezterm/wezterm](https://github.com/wezterm/wezterm) | MIT | Rust | Emulator core, image protocols, mux server, tmux control mode, SSH domains. |
| [ghostty-org/ghostty](https://github.com/ghostty-org/ghostty) | MIT | Zig | The best GTK4 terminal app to study: `src/apprt/gtk` has window, tab, split tree, command palette, search overlay, clipboard confirmation, global shortcuts, portal use. Also `libghostty-vt`. |
| [raphamorim/rio](https://github.com/raphamorim/rio) | MIT | Rust | Rust terminal with its own renderer; kitty graphics module in `rio-backend`. |
| [zellij-org/zellij](https://github.com/zellij-org/zellij) | MIT | Rust | Session persistence, layouts, plugin model. |
| [neurosnap/zmx](https://github.com/neurosnap/zmx), [shell-pool/shpool](https://github.com/shell-pool/shpool) | MIT, Apache-2.0 | Zig, Rust | Minimal attach/detach daemons. |
| [tmux/tmux](https://github.com/tmux/tmux) | ISC | C | Control-mode protocol. |
| [foot](https://codeberg.org/dnkl/foot) | MIT | C | Fast Wayland terminal; sixel, kitty keyboard, OSC 133. |
| [vikgmdev/forgetty](https://github.com/vikgmdev/forgetty) | MIT | Rust | Closest sibling: Rust + GTK4 + Pango on libghostty-vt, daemon, JSON-RPC socket, agent notifications. Beta, 8 stars. |
| [karpeleslab/cterm](https://github.com/karpeleslab/cterm) | MIT | Rust | Rust + GTK4 on Linux, own emulator, sixel + iTerm2 images, `ctermd` daemon. 10 stars. |
| Tabby, Hyper, xterm.js | MIT | TypeScript | Feature and UX reference only (Electron). |

Incompatible licences (look at behaviour, never at code): kitty (GPL-3.0; it defines the graphics and
keyboard protocols, whose *specifications* are free to implement), VTE, GNOME Terminal, Ptyxis,
GNOME Console, COSMIC Terminal (GPL-3.0), Warp (AGPL-3.0), Zed's terminal (GPL), Tilix (MPL-2.0),
Terminator (GPL-2.0), LaTeRm (no licence).

Not found: an existing Linux terminal with an ACP agent pane. That is the gap smarterterm fills.

## 15. Proposed workspace layout

```
crates/
  st-core        emulator trait + wezterm-term adapter, grid snapshots, selection, search
  st-pty         PTY spawning, process info (cwd, foreground process)
  st-proto       types shared by UI, daemon and CLI (JSON-RPC)
  st-daemon      smartertermd: panes, domains, agent pool, control socket, session MCP
  st-tmux        tmux control-mode client
  st-gtk         terminal widget (GSK renderer, input, DnD, clipboard)
  st-app         smarterterm: windows, tabs, splits, sidebar, palette, status bar, settings UI
  st-settings    settings.json model, profiles, schemes, key bindings, dynamic profile generators
  st-chat        smarterterm-chat: agent-pane TUI (ratatui), slash commands, cards
  st-agent       smarterterm-agent: built-in ACP agent with provider back ends
  st-rich        LaTeX and Markdown rendering to textures
  stctl          control CLI
shell-integration/   bash, zsh, fish, nu, python
hooks/               agent hook bundles (adapted from upstream, MIT)
```

## 16. Proposed milestones

| # | Milestone | Proves |
|---|---|---|
| M0 | Toolchain, workspace, CI, `cargo deny`, empty GTK window | Build works on 24.04 |
| M1 | One terminal: PTY + emulator + renderer, colour, Unicode, selection, copy/paste, scrollback, resize, IME | The core and rendering choices |
| M2 | Windows Terminal shell: tabs, splits, profiles, schemes, `settings.json`, actions, palette, search | Day-to-day usable terminal |
| M3 | Modern features: images, OSC 8/52/133/7, kitty keyboard, drag and drop, notifications, shell integration for bash/zsh/fish/nu/Python | Parity with current terminals |
| M4 | Daemon: control socket, `stctl`, detach/attach, keep-running tabs, restore | Persistence and the agent control plane |
| M5 | Agent pane: ACP, chat TUI, slash commands, command cards, session tools, error detection and `/fix`, status bar | The headline feature |
| M6 | Sidebar, agent management, recent sessions, hooks, OSC 7501, native agent profiles, delegation | Upstream parity |
| M7 | Built-in agent with Anthropic, OpenAI, Gemini, xAI and local back ends | Provider independence |
| M8 | tmux control mode, screen discovery, SSH domain | Multiplexer integration |
| M9 | Rich blocks: LaTeX, Markdown, Python display hooks | Rich output |
| M10 | Settings UI, `.deb` packaging, accessibility, polish | Shippable |

Three spikes should come before M1 because they can overturn a recommendation: (a) `wezterm-term`
feeding a GSK renderer at 4K with `cat` of a large file and a full-screen TUI; (b) building upstream's
`tools/wta` on Linux to see how much is reusable; (c) the two LaTeX engines on a formula corpus.

## 17. Decisions

Decided by Szymon on 2026-11-23 ("if MIT licence compatible then go ahead"; compatibility confirmed in
section 13.1):

1. **Emulator core**: `wezterm-term`.
2. **Agent pane**: a TUI inside a pane, as upstream does (ratatui + crossterm, both MIT).

3. **Reuse of upstream WTA**: fork and port `tools/wta`, pinned to one upstream commit, with the Linux
   work kept as a thin platform layer. Not Szymon's own decision: taken 2026-11-23 under the working
   agreement, on the evidence of spike B, and his to overrule
   ([spike-b-wta-on-linux.md](spike-b-wta-on-linux.md)): about 600 changed lines made it build, link and
   run on Linux; 3,025 of its 3,121 unit tests pass; its chat TUI completed a turn against a mock ACP
   agent over a Unix socket. A rewrite to the same feature set is estimated at 20,000-27,000 new lines
   and loses that test suite. The real work in either case is the terminal side: the 16 control
   requests and the event stream WTA gets from `wtcli` today, which smarterterm's daemon and `stctl`
   must provide.

Still open:

3a. **Whether to offer the Linux layer upstream.** Where the fork lives is settled: Szymon chose on
   2026-11-23 to vendor it, and it is in `vendor/intelligent-terminal/` (import commit, then the
   Linux change set; `VENDORED.md` there).
4. **Baseline**: Ubuntu 24.04 (GTK 4.14, libadwaita 1.5), or allow 26.04-only APIs?
5. **libadwaita**: settled in practice, `st-app` uses it restyled (section 19).
6. **Rich-block protocol**: a private OSC as sketched, or adopt an existing convention if one exists?
7. **Name and icon** for the binaries and the app id.

## 18. Spike A result: emulator + GTK renderer (2026-11-23)

Built as `st-core` + `st-pty` + `st-gtk` + `st-app` and run on a private Xvfb display with GTK's
software (cairo) renderer. Screenshots: `docs/screenshots/`.

What works, verified by screenshot and synthetic key input:

- Styles (bold, italic, underline, strikethrough, dim, reverse), 16/256/24-bit colour.
- Text stays on the cell grid across 80 columns (the letter-spacing correction in `st-gtk` works).
- Polish, Greek, CJK, symbols and colour emoji through Pango's font fallback.
- An interactive bash session: typing, shifted characters, history with arrow keys, backspace, Ctrl+C.
- A full-screen program (`less`): alternate screen, paging, search highlighting.
- Window resize: the shell sees the new size (24x80 to 33x111 after resizing to 1000x600).
- Window title from OSC 2; the window closes when the program exits.

Throughput, release build:

| Measurement | Result |
|---|---|
| Emulator alone (`cargo run --release -p st-core --example throughput`) | 14 MB/s short lines, 19 MB/s long lines, 26 MB/s colour-heavy, 25 MB/s Unicode |
| Whole app, 27 MB of base64 text, software renderer | 1.54 s, about 17 MB/s |
| Memory after 50 MB of output with 10,000 rows of scrollback | 138 MB resident |

Reading: painting costs little next to parsing, so the GSK + Pango approach holds at this window
size. `wezterm-term` itself is the ceiling, at roughly 15-25 MB/s; engines such as Alacritty's are
several times faster. That is enough for normal use (`seq 1 3000000` in under two seconds) but is the
number to watch, and the reason the engine sits behind `st_core::Emulator`.

Not measured: a 4K window and the GPU renderer. Xvfb has neither; this needs a run on the real desktop.

Added the same day, after Szymon ran it on the real desktop and it worked:

- Inline images are painted, through all three protocols (`docs/screenshots/m1-inline-images.png`).
  Each image becomes one texture, cached by content hash; a row draws its slice of it.
- Mouse selection by drag, word (double click) and line (triple click); Ctrl+Shift+C copies;
  selecting fills the primary selection and middle click pastes it. Verified against the real X
  clipboards with `xclip`. Positions are session-wide row numbers, so a selection stays on its text
  while output scrolls.
- Every piece of text is placed on a common baseline, which fixed the low-sitting fallback-font glyphs.

A further round the same day:

- Mouse events go to programs that ask for them (clicks, drags, wheel, pointer motion); holding Shift
  keeps them for the terminal. On the alternate screen the wheel scrolls pagers. Checked in vim with
  `set mouse=a`: a click placed the cursor on the clicked cell, the wheel scrolled, Shift+drag selected.
- Typing goes through a GTK input method, so dead keys, compose sequences and CJK input work;
  compose sequences were checked (`Multi_key ' e` gave `é`). Text being composed is shown at the cursor.
- Cursor shapes (block, bar, underline) and blinking follow the program (DECSCUSR).
- Ctrl+Plus / Ctrl+Minus / Ctrl+0 zoom; the grid refits and the program is told (24x80 became 19x65 at +3).
- Each row is built into a render node once and reused while its fingerprint is unchanged. The output
  is pixel-identical to before; the flood test takes 1.50 s (1.54 s before), still bounded by parsing.
- A selection is dropped when the program changes the text under it.

Still missing in the renderer: box-drawing characters come from the font rather than being drawn as
geometry; animated images show their first frame only; wide glyphs are not centred in their two
cells; no auto-scroll while dragging past the edge; no right-click menu; no font or colour settings.
Not verified: the hollow cursor of an unfocused window, a real CJK input method (only compose
sequences were tried), touchpad scrolling, and all of this round on a real desktop.

## 19. M2 started: tabs and panes (2026-11-23)

`st-app` is now a libadwaita application (`libadwaita` 0.9.2 bindings, MIT; API level 1.5).

- **Window**: `AdwApplicationWindow` with an `AdwToolbarView`. The title bar is our own strip, laid out as
  in Windows Terminal: an `AdwTabBar` with left-aligned tabs, "+" directly after the last tab, drag
  space, then `GtkWindowControls`. `AdwHeaderBar` was dropped because it centres its title widget.
- **Tabs**: `AdwTabView`; each page is an `AdwBin` holding a pane tree. Drag-reordering and tearing
  tabs off come with the widget (not yet tested).
- **Panes**: a tree of `GtkPaned`; splitting replaces a terminal with a `Paned` holding it and a new
  one, closing replaces a `Paned` with the sibling left over. Focus moves geometrically (nearest pane
  on that side that overlaps along the other axis).
- **Shortcuts** are read in the capture phase of a window-level key controller, before the terminal.
  Alt+Arrow is only taken when there is a pane on that side, so shells keep word movement otherwise.
- **Lifetime**: a pane closes when its program exits; closing a pane, tab or window kills the programs
  in it. Verified by counting shell processes through a scenario: 4, 3, 3, 2, 0, and the app exits
  with the last tab.
- A tab shows the title of its focused pane: the title the program set, else the name of its current
  directory, read from `/proc/<pid>/cwd`. Without a title-setting prompt it is refreshed on focus
  only, so it can lag behind a `cd`.

### 19.1 Settings, profiles and colour schemes

`st-settings` (headless, 9 tests) reads `~/.config/smarterterm/settings.json` in Windows Terminal's
format: JSON with comments and trailing commas, unknown keys ignored. It is turned into plain JSON
by blanking comments in place, so the JSON parser's line numbers still match the user's file.

- **Profiles**: generated ones for the shells in `/etc/shells` and on `$PATH` (bash, zsh, fish,
  nushell, PowerShell, xonsh, elvish, ksh) and for Python/IPython; a user entry with the same name
  adjusts or hides a generated profile; `profiles.defaults` applies to all. The default is
  `defaultProfile` (by guid or name), else the login shell.
- **Colour schemes**: Windows Terminal's 16 are bundled (taken from its `defaults.json`, MIT, noted in
  `NOTICE.md`); the user's `schemes` add to or replace them. A profile's scheme sets the 16 ANSI
  colours, foreground, background and cursor colour of its terminals.
- **Per profile**: command line (split like a shell would), starting directory (`~` expanded), font,
  cursor shape (Windows Terminal's six names mapped to bar, underline and block), history size.
- **Errors** never stop the app: the built-in defaults are used and each problem is shown as a toast
  in the window and printed to stderr.
- **In the window**: a menu next to "+" lists the profiles; Ctrl+Shift+1…9 opens one. The number keys
  are matched through their US-layout symbols, so other layouts may need the menu for now.

Not done yet: reloading the file while running, themes, per-profile padding, opacity and
background images, a settings UI.

### 19.2 Actions, key bindings and the command palette

- **Actions** (`st-settings/src/actions.rs`, headless): 27 kinds, with Windows Terminal's ids
  (`Terminal.OpenNewTab`) and command names (`newTab`, `{ "action": "splitPane", "split": "down" }`).
- **Key bindings**: Windows Terminal's defaults for those actions (57 of its 68 bindings), plus
  Shift+PageUp/PageDown and Ctrl+Shift+Plus. The `keybindings` and `actions` sections of the file
  rebind or free keys; bindings to actions smarterterm lacks are reported, not fatal.
- **Layout independence**: a key press is looked up by the first-level key of the physical key
  (`gdk_display_map_keycode`), so `ctrl+shift+1` matches whatever symbol Shift+1 types on the layout.
- **One table**: the terminal widget no longer has shortcuts of its own; copy, paste, zoom and
  scrolling are public methods the app calls. All keys go to the program unless bound.
- **Command palette** (Ctrl+Shift+P): a floating list filtered by the typed words, each row showing
  the action's key; Enter runs, Escape closes. It acts on the pane it was opened from; each tab's
  last-focused pane is remembered with a CSS class.
- "Open the settings file" creates it from a commented template when missing, then hands it to the
  desktop's default editor (the launch itself was not exercised in tests).

Missing actions worth adding next: find in scrollback, select all, clear buffer, duplicate pane with
its profile, rename tab, the `?` prompt mode of the palette (needs the agent pane).

### 19.3 Control socket and `stctl` (start of M4)

The request half of the control plane that upstream's agent orchestrator needs (spike B, section 5).

- **Socket**: `$XDG_RUNTIME_DIR/smarterterm/<pid>.sock`, mode 0600 in a 0700 directory, one JSON
  object per line each way (`st-proto`). Requests run on the GTK main loop; connections are served
  by threads that only pass lines. Dead sockets of killed processes are removed at start.
- **Shapes** follow upstream's `IProtocolServer` and `wtcli --json`, read from its sources at the
  pinned commit: windows `{window_id, title, is_focused, tab_count}`, tabs `{tab_id, window_id,
  title, is_active, pane_count}`, panes `{session_id, tab_id, window_id, title, profile, is_active,
  pid, rows, columns, cwd, shell, …}`, and the results of reading, creating, closing and typing.
- **Methods**: `get_capabilities`, `get_active_pane`, `list_windows`, `list_tabs`, `list_panes`,
  `list_profiles`, `read_pane_output`, `get_pane_context`, `get_process_status`, `create_tab`,
  `split_pane`, `close_pane`, `focus_pane`, `send_input`: 14 of the 16 requests WTA makes.
- **`stctl`** accepts `wtcli`'s subcommands and options (`list-windows`, `list-tabs`, `list-panes`,
  `list-profiles`, `active-pane`, `capture-pane`, `get-pane-context`, `pane-status`, `new-tab`,
  `split-pane`, `kill-pane`, `focus-pane`, `send-keys [--raw]`, `wait-for`, `info`) and prints the
  same JSON with `--json`, so WTA's `CliChannel` can run it in place of `wtcli.exe`.
- **Ids**: windows and tabs are numbered; a pane's `session_id` is a random GUID, also given to its
  program as `$SMARTERTERM_PANE`, next to `$SMARTERTERM_SOCKET`.

**Events** (added 2026-11-24). After `subscribe`, a connection receives one event per line, in
upstream's envelope `{"type": "event", "method": …, "params": {…}}`:

- `vt_sequence` with `sequence: "osc:133;A|B|C|D;<code>"`, `pane_id`, `tab_id`, `window_id`: every
  shell-integration mark, at the moment it arrives. `st-core` finds the marks with a small scanner
  beside the engine, because the engine keeps them as screen zones without their time or exit code.
  Throughput is unchanged (14-27 MB/s).
- `connection_state` (`connected`, `closed`) when a pane's program starts and ends; `tab_changed`,
  `tab_closed`.
- Anything a client publishes with `send_event` goes to every subscriber unchanged.

`stctl listen` prints them, with `wtcli`'s options: `--ready-token` (prints `{"_wtcli":
"listener_ready", "token": …}` once subscribed), `--parent-pid` (exits with that process),
`--event NAME|PREFIX*`, `-t PANE`. `stctl publish JSON|--stdin` and `stctl send-event -e NAME
[-p PANE] [JSON]` (wrapped as an `agent_event`) publish.

**Shell integration** (added 2026-11-24, `crates/st-app/shell-integration/`). bash and zsh started
from a profile emit OSC 133 A/B/C/D and OSC 7 without any change to the user's dotfiles:

- bash: `--rcfile` points at our script, which sources `~/.bashrc` first, then adds a
  `PROMPT_COMMAND` entry ahead of the existing ones, the B mark at the end of `PS1`, and the C mark
  in `PS0`. `PS0` also records that a command ran, through an array subscript evaluated in the
  shell itself, so no DEBUG trap is needed and an empty Enter reports no exit code.
- zsh: `ZDOTDIR` points at a directory with our `.zshenv`, which restores the user's `ZDOTDIR`,
  sources their `.zshenv`, and adds `precmd`/`preexec` hooks; zsh then reads the user's other files
  itself. The B mark is appended to `PS1` in `precmd`, since `.zshrc` sets the prompt later.
- fish (added 2026-11-24): fish 4.0 and later marks its prompts itself, fish 3.7 (Ubuntu 24.04)
  sends neither OSC 133 nor OSC 7. Our directory is put first on `XDG_DATA_DIRS`, where fish
  reads `fish/vendor_conf.d/*.fish` before the user's configuration; the script removes the
  directory from the variable again, does nothing more on fish 4, and otherwise hooks the events
  `fish_prompt` (OSC 7, then A), `fish_preexec` (C) and `fish_postexec` (D with `$status`). The B
  mark needs the prompt's end, so `fish_prompt` is wrapped, at the first prompt event, by which
  time the user's configuration has defined it. Checked in fish 3.7: `C D;0`, `C D;1`, nothing
  for an empty Enter, the prompt's `[1]` still shown, cursor in the right column.
- nushell 0.117 marks everything itself (with `ST` terminators and `A;k=i;click_events=1`), and
  draws and marks its prompt again at every key: go to the prompt's row, clear, `A`, prompt, `B`,
  the text typed so far. A prompt starting in the row of the last one is therefore not news.
- Injected only where it can work: a plain or `-i` bash (not a login shell, script or `-c`), any
  zsh not told to skip its start-up files. Per profile, `"shellIntegration": false` turns it off.
- The folder goes out percent-encoded byte by byte, for which the function switches to the C
  locale (`local LC_ALL=C`): in a UTF-8 locale the shells index strings by character and `ż`
  came out as `%17C`. Typing accented letters after the prompt is unaffected (checked in both).
- **Exit codes per command.** The cells keep the kind of text (prompt, input, output) but not how
  a command ended. `Emulator::feed` therefore stops at each `D` mark, notes the cursor's row and
  the code, and a block takes the last report above its next prompt. Reports are dropped when
  rows are reused (a report at or above an earlier one; a prompt starting above an earlier
  report; a new width), so a code can be missing but is never another command's. A snapshot
  repeats each `D` at the start of its row.
- Verified with real bash 5.2 and zsh 5.9 in a scratch home: `true`, `false`, an empty Enter and
  `(exit 7)` gave `C D;0 A B`, `C D;1 A B`, `A B`, `C D;7 A B`; the user's rc files still loaded,
  an existing `PROMPT_COMMAND` kept running, and a user-set `ZDOTDIR` came back unchanged.

Szymon then ran it on his desktop with his own bash: `stctl listen` showed `A B C D;1 A B` for a
failing command, his prompt unchanged, and the events kept the right ids after he dragged the tabs
into a different order.

**Status bar and error indicator.** A bar at the bottom of the window, as upstream has, shows
"Command failed (exit N)" with a warning icon for the active pane's last command, from the `D` mark,
and clears when the next command starts (`C`), succeeds, or another pane or tab becomes active.
What upstream attaches to it (click to open the agent pane with the error loaded, the pane toggle,
context and cost) comes with the agent pane.

fish (4.0 and later) and nushell emit the marks themselves (unverified here: neither is installed).
Not covered: login bash (`bash -l`), shells started inside the session (`ssh`, `sudo -i`, a nested
shell), and prompts that are rebuilt by a framework after ours ran.

Still missing for WTA: `agent-hook`, `get-settings`, `--last-prompt` capture by prompt marks, and
the terminal reacting to the agent-status events WTA publishes (section 19.4 covers the agent pane
and the autofix bar). Security is by file permissions only for now: any process of the user can
read panes and type into them. Per-pane capabilities and a peer-credential check are planned
(section 11.4). Unix socket paths are limited to about 107 bytes; a longer `XDG_RUNTIME_DIR` leaves
the terminal without a control socket, with a message on stderr.

### 19.4 The agent pane (2026-11-24)

Upstream's chat helper runs docked under each tab's panes.

- **Processes**: one `wta --master <name>` per smarterterm process, started on first use with
  `PR_SET_PDEATHSIG` so it cannot outlive the terminal, and one `wta --connect-master <name>
  --owner-tab-id T --owner-window-id W` per tab, running in an ordinary `TerminalView` that is the
  end child of the tab's vertical `GtkPaned`. The master gets `--allowed-agent-ids <chosen>` and,
  unless `agentSessionManagement` is on, `--no-session-management`: by default it would start every
  agent it finds, download their adapters and install hooks into `~/.claude`, `~/.codex`, `~/.gemini`.
- **Reaching the terminal**: `WT_COM_CLSID` (any value marks "inside the terminal"),
  `WT_WTCLI_PATH` = `stctl`, `SMARTERTERM_SOCKET`. Requests and the event listener worked unchanged;
  publishing needed a two-line change in the vendored crate (it looked for `wtcli.exe` beside itself).
- **Agents** (`st-settings/src/agent.rs`): Windows Terminal-style keys `acpAgent`, `acpCustomCommand`,
  `acpModel`; Claude and Codex through their npm ACP adapters, Gemini, Copilot and OpenCode natively.
  A model goes on the command line for Gemini and Copilot and over ACP (`--acp-model`) for the
  others, after upstream's `acp_model_flags` (2026-11-28).
- **Failed commands**: the helper hears `vt_sequence` events (`osc:133;D;<code>`) and publishes
  `autofix_state` (`detected`, `pending`, `review`, `cleared`) per tab; the status bar shows that
  state, falling back to its own reading of the last exit code when no helper runs. Ctrl+Alt+. or a
  click sends `autofix_execute_from_detected`, or shows the pane when an answer waits. Showing and
  hiding the pane is reported with `set_agent_state {pane_open}`, which is how the helper decides
  between answering in the pane and announcing `review`. `--no-autofix` unless `autoFixEnabled`.
- **Verified on Xvfb**: a chat turn carrying the terminal's contents with the mock agent, with
  Gemini CLI 0.68 (`gemini --acp`), Claude (`npx @agentclientprotocol/claude-agent-acp@0.65.0`), Codex
  (`npx @agentclientprotocol/codex-acp@1.1.13`) and Grok CLI 1.0.92 (`grok agent stdio`);
  the whole failed-command sequence with the mock agent (`docs/screenshots/m5-fix-flow-mock.png`);
  no `wta` process left after `kill -9` of the terminal.
- **Sides**: `agentPanePosition` docks the pane at the bottom (default), top, left or right; the tab's
  content is one `GtkPaned` whose orientation and child order follow it.
- **Where the session starts**: the helper is given the working pane's folder
  (`--agent-source-cwd`, as upstream's host does) and sends it as the `cwd` of `session/new`. Before
  that every session started in the home directory.
- **The action tools and Gemini** (found 2026-11-24 by driving `gemini --acp` by hand against a
  logging copy of the helper's MCP server): Gemini CLI 0.68 takes the tool definitions as they are
  (`pattern`, `additionalProperties` and the rest are no obstacle), names them
  `mcp_<server>_<tool>`, and calls them. It connects to the offered server only when the session's
  `cwd` is a folder it trusts, and is silent when it does not. Its permission request for an MCP
  tool is titled with the tool's arguments and names server and tool in
  `toolCall._meta["gemini-cli"].mcp`; the helper now reads that (local change 6 in `VENDORED.md`)
  and hides the call's row above its card. Because Gemini is silent about an untrusted folder,
  smarterterm reads Gemini's trust list itself (`trustedFolders.json`, or the file
  `GEMINI_CLI_TRUSTED_FOLDERS_PATH` names; the longest rule path containing the folder decides,
  `TRUST_PARENT` covers the named path's parent, `security.folderTrust.enabled: false` or
  `GEMINI_CLI_TRUST_WORKSPACE=true` trust everything) and shows a notice when the pane is opened
  in a folder Gemini will not trust.
- **Session view** (2026-11-27): the helper's list of sessions (Ctrl+Shift+/) is filled by the
  master from the agent's ACP `session/list` (sessions started in an agent pane come only from the
  running master; the agent's list is filtered against `agent-pane-sessions.jsonl`). Enter resumes
  one of two ways, and smarterterm answers both. A terminal session: the helper runs `stctl --json
  native-profile-resume --window-id W EVENT` and expects a receipt `{request_id, success, result:
  {session_id, tab_id}}` with both ids as UUIDs (smarterterm's tab number goes out as
  `00000000-0000-4000-8000-<hex>`); the new tab runs the agent's program with its resume argument
  (`KnownAgent::resume`). An agent-pane session: the helper publishes `resume_in_new_agent_tab`;
  smarterterm opens a tab in the session's folder and starts its helper with
  `--initial-load-session-id`/`--initial-load-cwd`, the boot-time load upstream prefers over a
  separate `load_session` event. Closing a tab retires its agent session (`close_tab_session`), so
  in-pane resume is mostly for sessions replaced in a pane. `stctl get-settings` gives the settings
  file as JSON, and with `--custom-acp-commands` the custom agent in use (`{"custom:grok": "grok
  agent stdio"}`); without it the master polled a failing command every 5 seconds.
- **A model on this machine** (2026-11-27, Szymon's request): `"acpAgent": "ollama"` with
  `"acpModel"` runs `stlocal` (`crates/stlocal`, no dependencies beyond `serde_json`), an ACP agent
  of our own that streams Ollama's `/api/chat` (plain HTTP/1.1 over a socket, chunked bodies) and
  offers the model only the tools of the MCP servers in `session/new`. The helper's own tool server
  is MCP over Streamable HTTP on 127.0.0.1 with an access header, so the agent must announce
  `mcpCapabilities.http` or it is given no tools at all; answers may come as JSON or as server-sent
  events, with an `Mcp-Session-Id` to send back. Tried first and dropped: Codex's ACP adapter with
  `MODEL_PROVIDER=ollama` and `CODEX_CONFIG={"model": …}` (works for chat; 13.6k tokens of prompt for
  "say pong", 35 s; MCP tools are always deferred behind Codex's tool search and namespaced, and
  `gemma4:26b` called `mcp__cua_repl.run_command_in_current_shell` or used Codex's own
  `exec_command` instead; `non_prefixed_mcp_tool_names` did not change that). With only the
  helper's four tools Gemma called the right one 3 times in 3, in about 1.5 s, and the whole
  failed-command loop ran in the app. Ollama 0.21 gave `gemma4:26b` a 32k context on a 24 GB card.
  Later the same day stlocal got six tools of its own, plain and few on purpose: reading a file
  (numbered lines, 400 at a time), listing a folder, searching (`grep -rnIE`, skipping `.git`,
  `target`, `node_modules`), and, after ACP `session/request_permission`, running a command for its
  output, writing a file and editing one (one exact replacement). The helper (client side) offers
  only `terminal` among the client capabilities, not `fs`, so stlocal does the work itself; the
  permission request is shown by the helper's generic card, which uses the call's `kind`,
  `locations` and `rawInput.command`. With "you can look up files for free, commands need
  permission" in the system prompt, Gemma read files directly instead of asking to run `ls`.
- **Agent-pane sessions in the list** (2026-11-27): upstream's session view filters by origin with
  `MVP_SESSIONS_ORIGIN_FILTER = ShellOnly` (agent-pane rows hidden; `WTA_SESSIONS_SHOW_AGENT_PANE=1`
  shows them), and `session_history::classify_and_map` subtracts every session in
  `agent-pane-sessions.jsonl` from the agent's `session/list`, so after a restart they are gone even
  with the switch. `decide_enter_action` and `dispatch_resume_in_agent_pane` refuse a `custom:` agent's
  agent-pane row. And the helper learns its pane only from `WT_SESSION`: without it the origin record
  has no pane and live rows cannot be focused. All four are handled (VENDORED change 9, `id_env` on
  `TerminalOptions`). stlocal keeps sessions as JSON files and implements `session/list` (cwd filter,
  cursor = offset) and `session/load` (history replayed as `user_message_chunk` /
  `agent_message_chunk` / completed `tool_call` updates before the answer). The list shows the first
  8 characters of an id, so ids are UUID-shaped.
- **Not done**: `agent-hook` in `stctl` (needed only for the hooks of `agentSessionManagement`). `acpModel` is passed
  to the agent as `--model` but has not been tried with a real agent.

## 20. Sources

Read directly on 2026-11-23:

- Upstream: `README.md`, `AGENTS.md`, `ARCHITECTURE.md`, `tools/wta/OVERVIEW.md`,
  `tools/wta/Cargo.toml`, `tools/wta/prompts/terminal-agent.md`, `doc/security-model.md`,
  `doc/wtcli-commands.md`, `doc/osc-7501-quickstart.md`, `doc/configuring-shell-integration-autofix.md`,
  `doc/agent-profiles.md`, `doc/specs/tab-keep-running.md`, `doc/specs/restore-after-close.md`,
  `doc/specs/hybrid-agent-session-tracking.md`, `src/cascadia/inc/AgentRegistry.h`, the seven
  screenshots under `images/`, and the full git tree for sizes.
- GitHub metadata (licence, activity) for every project named above; crates.io for every crate.
- [uzaaft/libghostty-rs README](https://github.com/uzaaft/libghostty-rs), Ghostty's
  `include/ghostty/vt/` headers and `src/apprt/gtk/` tree.
- [wezterm `term/README.md`](https://github.com/wezterm/wezterm/tree/main/term), `term/Cargo.toml`,
  `LICENSE.md`.
- [agentclientprotocol/rust-sdk README](https://github.com/agentclientprotocol/rust-sdk).
- [Pan-Maciek/LaTeRm README](https://github.com/Pan-Maciek/LaTeRm).
- [tmux wiki: Control Mode](https://github.com/tmux/tmux/wiki/Control-Mode) (search summary).
- Local machine: package versions and installed tools (section 3).
- Szymon's knowledge base: "Screen agent front end", "Test a GUI program on a private Xvfb display".
