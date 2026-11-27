# Third-party notices

smarterterm is MIT-licensed (see `LICENSE`). This file lists third-party work whose code or text has
been copied or adapted into this repository, with its licence and copyright notice. Dependencies that
are only linked through Cargo are covered by `cargo about` / `cargo deny` output at release time, not
listed here by hand.

Add an entry in the same commit that brings the material in.

| Material | Source | Licence | Copyright | Where it is used here |
|---|---|---|---|---|
| The 16 built-in colour schemes (names and colour values) | `src/cascadia/TerminalSettingsModel/defaults.json` in [microsoft/terminal](https://github.com/microsoft/terminal), commit `6112babeee12` | MIT | Copyright (c) Microsoft Corporation. All rights reserved. | `crates/st-settings/src/default-schemes.json` |
| A patch against `tools/wta` (it quotes upstream source as context and changed lines) | [microsoft/intelligent-terminal](https://github.com/microsoft/intelligent-terminal), commit `0fe42594d656` | MIT | Copyright (c) Microsoft Corporation. All rights reserved. | `docs/research/spike-b/wta-linux-port.diff` (research record, not built) |
| The Rust agent orchestrator `tools/wta` and `dep/telemetry/ProjectTelemetry.h`, about 252,000 lines, then modified for Linux | [microsoft/intelligent-terminal](https://github.com/microsoft/intelligent-terminal), commit `0fe42594d656` | MIT (`vendor/intelligent-terminal/LICENSE`) | Copyright (c) Microsoft Corporation. All rights reserved. | `vendor/intelligent-terminal/` (see `VENDORED.md` there) |
| The checksum of a layout string: the three-line loop of `layout_checksum`, written again in Rust | `layout-custom.c` in [tmux/tmux](https://github.com/tmux/tmux), release `3.6a` | ISC (text in `crates/st-tmux/TMUX-LICENSE.txt`) | Copyright (c) 2010 Nicholas Marriott <nicholas.marriott@gmail.com> | `Layout::checksum` in `crates/st-tmux/src/layout.rs` |

## Design references (no code copied)

- Microsoft Intelligent Terminal and Windows Terminal (MIT): feature set, settings schema, behaviour.
- Pan-Maciek/LaTeRm (no licence): the idea of typesetting LaTeX inside a terminal. No code taken.
- Monokai (Wimer Hazenberg's colour palette): the colour values of the built-in "Monokai" scheme in
  `crates/st-settings/src/our-schemes.json`, written from the published palette; the bright colours
  are our own lighter shades. Colour values only, no code or files copied.
- Ubuntu's Terminal (GNOME Terminal, GPL): the window's layout (header bar, tab row). Behaviour and
  look only, built from libadwaita's own widgets.
- Pandoc (GPL-2.0-or-later): from its manual, the rule that a `$` followed by a digit does not close
  a formula, which `st-rich` applies to Markdown. A rule in words; no code taken.
- tmux (ISC): the control-mode protocol, from its wiki page "Control Mode" and from watching tmux 3.6a
  (`docs/research/tmux-control-mode.md`). The files in `crates/st-tmux/tests/fixtures/` are output of the
  program, recorded here. Apart from the checksum listed above, no tmux code was taken. The other
  implementations of a control-mode client (iTerm2, GPL; WezTerm, MIT) were not read for `st-tmux`.
- tmux (ISC), abduco (ISC), dtach and GNU screen (GPL: behaviour only), shpool (Apache-2.0), zmx (MIT): what a detachable session does (a host that owns the PTY, a snapshot on attach, the newest client taking over). Known from using them and from their documentation; none of their source was read for `crates/st-session`, and no code was taken.

## Bundled into binaries by a dependency

Not in this repository, but compiled into programs built from it, under a licence that is not the
code's. Ship the notice and licence named here with any binary that contains the material.

| Material | Source | Licence | Copyright | Where it ends up |
|---|---|---|---|---|
| The 20 KaTeX fonts (`KaTeX_*.ttf`, 514 KB in all) | The [KaTeX](https://github.com/KaTeX/KaTeX) project, through the crate `ratex-katex-fonts` 0.1.16 ([erweixin/RaTeX](https://github.com/erweixin/RaTeX)), which carries them in `fonts/` with `OFL.txt` and `FONT_NOTICE.txt` | SIL Open Font License 1.1 (text in `crates/st-rich/KATEX-FONTS-LICENSE.txt`) | Copyright (c) 2009-2010, Design Science, Inc. (<www.mathjax.org>); Copyright (c) 2014-2018 Khan Academy (<www.khanacademy.org>), with Reserved Font Names KaTeX_AMS, KaTeX_Caligraphic, KaTeX_Fraktur, KaTeX_Main, KaTeX_Math, KaTeX_SansSerif, KaTeX_Script, KaTeX_Size1 to KaTeX_Size4 and KaTeX_Typewriter. The crate's `OFL.txt` has no copyright line; this is the notice in each font file's name table. | Whole and unmodified in the read-only data of every binary that links `st-rich`, today `stex`: `ratex-render`'s `embed-fonts` feature includes the files with `include_bytes!`. Szymon approved bundling them on 2026-11-24. |
