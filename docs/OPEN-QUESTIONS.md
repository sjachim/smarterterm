# Open questions

Questions that came up while Szymon was away, each with the default that was taken so work could
go on. Newest first. Answer by editing this file or telling the next session; delete an entry once
it is settled and recorded in `STATE.md`.

| Date | Question | Default taken | What changes if you choose otherwise |
|---|---|---|---|
| 2026-11-24 | Name and icon are still placeholders. I drew an icon (`data/dev.smarterterm.Smarterterm.svg`, a prompt with a spark) so that the launcher entry has one. | Kept the name `smarterterm` and the application id `dev.smarterterm.Smarterterm`. | Replace the SVG; renaming touches the id, the state and config directory names and the socket directory. |
| 2026-11-24 | Syntax highlighting in `stmd` code blocks? `syntect` passes the licence check but compiles Sublime Text's syntax definitions and themes into the binary without their licence texts (3.5 MB, 48 packages). | Left out: code blocks are shown plain. | Add the dependency and a NOTICE entry for the bundled definitions, as was done for the KaTeX fonts. |
| 2026-11-24 | Keys for "previous / next prompt": Windows Terminal binds none. | Ctrl+Shift+Z / Ctrl+Shift+X, as kitty does. | Two lines in `st-settings/src/actions.rs`, or your own `keybindings`. |
| 2026-11-24 | When several agents are installed and none is chosen, which is used? | The first found in this order: Claude, Codex, Gemini, Grok, Copilot, OpenCode. On this machine that is Claude, through `npx`. | The order of `KNOWN_AGENTS`, or set `"acpAgent"`. |
| 2026-11-24 | Should the agent be asked about every failed command by itself (`autoFixEnabled`)? Upstream's default was not checked. | Off: a failure shows a warning, and the agent is asked on Ctrl+Alt+. or a click. Each automatic question costs agent quota. | One default in `st-settings/src/agent.rs`. |
| 2026-11-24 | May the agent helper install its hooks into `~/.claude`, `~/.codex`, `~/.gemini` (upstream does, to track agent sessions started in shell panes)? | No: `agentSessionManagement` is off, and the helper is started with `--no-session-management`. It was never run against your real home directory with it on. | The sidebar's session list needs it; turning it on means the helper edits those agents' settings files. |
| 2026-11-24 | The helper is upstream's program showing our name ("Welcome to smarterterm!"). Its texts still say "AI" things upstream wrote, and a few error messages in its Rust sources still say "Intelligent Terminal". Replace those too? | Left: the build-time rename covers the 90 locale files; the rest would be edits spread over upstream sources. | A handful of `cfg`-free string edits in the vendored crate, which make re-syncing with upstream harder. |
| 2026-11-24 | Should the Linux layer of the WTA port be offered upstream? | Not offered; nothing is pushed anywhere. | Nothing in the code; it is a matter of opening a pull request. |
