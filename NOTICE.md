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

## Design references (no code copied)

- Microsoft Intelligent Terminal and Windows Terminal (MIT): feature set, settings schema, behaviour.
- Pan-Maciek/LaTeRm (no licence): the idea of typesetting LaTeX inside a terminal. No code taken.
