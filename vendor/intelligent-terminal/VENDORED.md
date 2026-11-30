# Vendored: Microsoft Intelligent Terminal, `tools/wta`

This directory holds part of [microsoft/intelligent-terminal](https://github.com/microsoft/intelligent-terminal),
copied under its MIT licence (`LICENSE` here is upstream's, unchanged).

| | |
|---|---|
| Upstream commit | `0fe42594d656bc1419d3742fcad1d43b59115015` (2026-11-20, `main`, just after tag `v0.3.3213`) |
| Copied | `tools/wta/` (the Rust agent orchestrator, "WTA") and `dep/telemetry/ProjectTelemetry.h` (its `build.rs` reads it) |
| Layout | Paths are upstream's, so upstream diffs and patches apply from this directory unchanged |
| Copyright | Copyright (c) Microsoft Corporation. All rights reserved. |

## How it is kept

- The import commit is upstream's files exactly as they are at that commit. Every change made for
  Linux is a later commit, so `git log -- vendor/intelligent-terminal` is the list of local changes
  and `git diff <import commit> -- vendor/intelligent-terminal` is the whole local patch.
- It is **not** a member of the smarterterm Cargo workspace (`exclude = ["vendor"]` in the root
  `Cargo.toml`): it has its own `Cargo.lock`, and its test suite is large. Build and test it from
  `vendor/intelligent-terminal/tools/wta`.
- Re-syncing with upstream: export `tools/wta` and `dep/telemetry` at the new commit over this
  directory on a branch based on the import commit, then merge. Sync at chosen tags, not
  continuously; upstream changes this crate by tens of thousands of lines a month.

Why it is here, and what was measured before deciding: `docs/research/spike-b-wta-on-linux.md`.

## Local changes so far

1. **Linux build** (the spike's change set): `src/linux_compat.rs`, which maps Windows named pipes
   to Unix sockets and stands in for the `std::os::windows` items the code uses, plus `cfg` gates
   and small edits in 32 files. Thirty functions that call Win32 are stubbed and do nothing useful
   yet; the credential read is `todo!()`.
2. `rust-toolchain.toml`: the channel is `stable`; upstream pins a Microsoft-internal one.
3. `Cargo.toml`: `license = "MIT"` added; upstream sets no licence field.
4. `build.rs`: with `WTA_PRODUCT_NAME` set at build time, that name replaces "Intelligent Terminal"
   in the helper's texts (all locales). Unset, nothing changes, so upstream's tests still see
   upstream's strings. smarterterm builds it with `tools/build-wta.sh`, which sets the name.
5. `src/wt_protocol_events.rs`: outside Windows, events are published through the tool named in
   `WT_WTCLI_PATH` (as requests already were) instead of a `wtcli.exe` beside the helper. Without
   this no event of the helper reached the terminal.
6. `src/agent_tools/session_mcp.rs` and `src/protocol/acp/client.rs` (both `cfg(not(windows))`): the
   helper skips the agent's own permission prompt for its "run this command" tools, because its
   card asks the user anyway. Upstream recognises those requests by their title. Gemini CLI 0.68
   titles them with the command itself and names server and tool in the tool call's `_meta`
   (`gemini-cli.mcp`), so that is recognised too; without it a Gemini user was asked twice. The
   call's row in the chat is hidden then as well, as it is for the other agents (the card says the
   same).
7. `src/agent_check.rs`: outside Windows, Claude Code is looked for as `claude` on `PATH` (upstream
   looks for `claude.exe` only), and `CLAUDE_CODE_EXECUTABLE` need not end in `.exe`. Without this
   the built-in Claude agent was "not installed" on Linux, which is also the default agent.

8. smarterterm's own prompts (2026-11-27): `prompts/smarterterm/terminal-agent.md` and `auto-fix.md`
   are upstream's with "smarterterm" for Windows Terminal / Intelligent Terminal and
   `"$WT_WTCLI_PATH" --json list-profiles` (our `stctl`) for `wtcli`. `build.rs` sets
   `cfg(smarterterm_prompts)` when `WTA_PRODUCT_NAME` is set, and `src/protocol/acp/prompt.rs` then
   embeds them; `src/protocol/acp/prompt_builder.rs` then puts the user's words before the instructions
   in a session's first message (agents title a session by its start). Without the variable, as in
   upstream's tests, nothing changes.
9. A custom agent's agent-pane session is resumed in a pane (2026-11-27): in
   `src/session_mgmt.rs` (`decide_enter_action`), `#[cfg(not(windows))]`, a row of origin
   `AgentPane` whose provider is `custom:NAME` is treated like a known agent's instead of
   `UnknownCli`; upstream's test of that case asserts the new outcome off Windows. smarterterm sets
   upstream's own `WTA_SESSIONS_SHOW_AGENT_PANE=1`, so the list shows agent-pane sessions at all.
   With that variable set, `src/session_history.rs` (`classify_and_map`, `#[cfg(not(windows))]`)
   keeps an earlier run's agent-pane sessions from the agent's `session/list` as `AgentPane` rows
   instead of subtracting them, so they are still listed after a restart.
   And `src/app.rs` (`dispatch_resume_in_agent_pane`, `#[cfg(not(windows))]`) sends such a session's
   `custom:NAME` as the `agent_id` of `resume_in_new_agent_tab` instead of giving up on an agent it
   does not know.
10. Copilot and OpenCode on Linux (2026-11-28): `src/agent_check.rs` (`find_opencode_in_path`,
   `cfg(not(windows))`) looks for plain `opencode` on `PATH`; upstream looks for `opencode.exe` and
   `opencode.cmd` only, so OpenCode was "not installed" on Linux. `src/app.rs` (`spawn_login`,
   `cfg(not(windows))`) runs `copilot login --device-code`: Copilot CLI 1.0.117 signs in through the
   browser on a Linux desktop and prints no code, and the sign-in screen waits for its
   "enter code" line. A test of the first (`opencode_is_found_by_its_plain_name_outside_windows`).
11. An image pasted into the chat with Alt+V (2026-11-29): `src/clipboard_image.rs`
   (`read_clipboard_image_through_host`, `cfg(not(windows))`). Upstream opens the Windows
   clipboard itself; off Windows the function returned nothing. The helper now asks the terminal
   through its command-line tool (`"$WT_WTCLI_PATH" --json clipboard-image`, our `stctl`), which
   answers with a file: an image file that was copied, or a PNG the terminal wrote for a copied
   picture (removed once read). The rest (`image_from_path`, the attachment) is upstream's.
12. A custom model provider's API key from the Secret Service (2026-11-30): the Linux
    `read_api_key` in `src/custom_model_provider.rs` (a `todo!()` until then) asks the desktop's
    Secret Service (GNOME Keyring, KWallet) over D-Bus for the secret with the attributes
    `service` = the credential resource and `account` (or libsecret's `username`) = the
    credential's id, unlocking the keyring if it has to (`linux_compat::secret_service`; new
    dependency `zbus` 5, MIT, Linux only). An ignored test reads a key back from a private keyring
    set up by smarterterm's `tools/secret-service-check.sh`.

## Building and testing

```bash
cd vendor/intelligent-terminal/tools/wta
cargo build                      # target/debug/wta
env -i HOME=/some/scratch/dir RUSTUP_HOME=$HOME/.rustup CARGO_HOME=$HOME/.cargo \
    PATH=$HOME/.cargo/bin:/usr/bin:/bin TERM=dumb cargo test
```

Run the tests with a scratch `HOME` and **without** `XDG_CONFIG_HOME` and the other `XDG_*`
variables: the tests install agent hook bundles under the home directory and expect the default
locations (setting `XDG_CONFIG_HOME` made 19 more of them fail). The tests also leave
`wta-resume-probe-*` directories in the crate directory; they are git-ignored and safe to delete.

State on 2026-11-23, Rust 1.100: it builds with 91 warnings (unused Windows imports left by the
stubs); **3,025 tests pass, 90 fail, 6 are ignored**. (2026-11-24, with local change 6 and its test: 3,026 pass, the same 90 fail; 2026-11-28, with local change 10: 3,027 pass, the same 90 fail.) The failing ones are listed in
`linux-failing-tests.txt`; nearly all need `cmd`, PowerShell or `wtcli` fixtures, Windows path
rules, or a stubbed Win32 call. The licence and source checks pass against the repository's
`deny.toml` (copy it next to `Cargo.toml` and run `cargo deny check licenses sources`).

smarterterm runs it as its agent pane (`crates/st-app/src/agent.rs`): one `wta --master` per
terminal process and one `wta --connect-master` helper per tab, with `WT_WTCLI_PATH` pointing at
`stctl`, which speaks `wtcli`'s commands over smarterterm's control socket. Still upstream's own
strings in a few Rust sources (error texts such as "Try restarting Intelligent Terminal"), and the
helper's prompts are our own versions (local change 8).
