# Spike B — how much of upstream `tools/wta` runs on Linux

Date: 2026-11-23 · by Claude Code (Fable 5.2) · time-boxed research spike, no code added to this repository

Question: should smarterterm (a) fork and port upstream's Rust orchestrator `tools/wta`, or (b) write a
smaller helper to the same design and borrow only pieces?

## 1. Result in brief

**Recommendation: (a) fork and port, pinned to one upstream commit, with the Linux changes kept as a thin
platform layer.** Section 8 gives the reasoning and what would change it.

The facts that drive it:

1. **The compiler-visible Windows coupling is small.** Unmodified, `cargo check` on Linux stops at 46 errors
   in 15 of 180 source files, all from two APIs (`std::os::windows`, `tokio::net::windows::named_pipe`).
   30 functions that the linker reaches (about 940 lines, 15 files) call Win32 directly. Product code is
   about 95,000 lines.
2. **A patch of about 600 lines made it build, link and run.** One new 328-line shim file plus +275/−69
   lines in 32 existing files. With it, 3,025 of 3,121 unit tests pass on Linux, and a full chat turn
   worked: helper TUI in a terminal → Unix socket → master → a mock ACP agent → rendered reply.
3. **What does not come for free is the terminal side.** WTA reaches the terminal only by running
   `wtcli.exe` (C++, COM). smarterterm must supply that control CLI and the event stream in either option.
   Master and helper start and chat without it; the features that need the terminal were not exercised.
4. **A rewrite to the same feature set is several times more code than the port touches** (estimate:
   20,000 to 27,000 new lines against 3,000 to 5,000 touched), and it gives up a 115,000-line test suite
   that already passes at 97% here.

The main cost of (a): upstream changes fast (24 commits, +25,292/−14,598 lines in `tools/wta/src` in the
last 30 days), so the fork should re-sync at chosen tags, not follow `main`.

## 2. What was examined

- Upstream: `https://github.com/microsoft/intelligent-terminal`, commit
  `0fe42594d656bc1419d3742fcad1d43b59115015` (2026-11-20, head of `main`, a few commits after tag
  `v0.3.3213`). Licence MIT.
- Shallow, sparse clone of `tools/wta`; later `dep/telemetry` and `.cargo` were added to the sparse set.
- Machine: Linux 7.0.0-43, x86_64. Toolchain: the already installed `stable` (rustc 1.100.0), selected with
  `cargo +stable`. **No toolchain was installed**, no system packages, no sudo.
- Everything ran in a scratch directory (called `$S` below) with its own Cargo target directory. Another
  build was running on the machine, so times are upper bounds.

`$S` = `/tmp/claude-1000/-home-szymon--config-Claude-scratch-workspaces-193d0363-5b6b-4b96-bdac-fb4a666e6fec-c453d47f-7ecc-435f-97cb-096106e9605f-scratch-2026-11-23-6956c5/e15239bb-801f-4511-aded-63107062008a/scratchpad/spike-b`
(temporary; logs, scripts and the patch are there, the 12 GB build output was deleted).

## 3. What was run and what happened

### 3.1 Unmodified sources: three failures, in this order

**Failure 1: the pinned toolchain.** `rust-toolchain.toml` pins `channel = "ms-prod-1.93"`, a Microsoft
internal channel that rustup cannot download.

```
$ cd tools/wta && cargo check
error: custom toolchain 'ms-prod-1.93' specified in override file '…/tools/wta/rust-toolchain.toml' is not installed
```

Upstream's own notes say local builds use the active toolchain and only CI resolves the pin. `cargo +stable …`
overrides the file without editing it. The code built with 1.100.0.

**Failure 2: `build.rs` reads a file outside the crate.**

```
$ cargo +stable check --locked
error: failed to run custom build command for `wta v0.1.0`
  thread 'main' panicked at build.rs:177:29:
  failed to read …/dep/telemetry/ProjectTelemetry.h: No such file or directory (os error 2)
```

`build.rs` generates the ETW telemetry provider from `<repo>/dep/telemetry/ProjectTelemetry.h` (a 17-line
stub in the open-source tree). The crate therefore does not build outside the repository layout. Adding
`dep/telemetry` to the sparse checkout fixed it. The same script also generates the locale tables, which is
portable.

**Failure 3: 46 compile errors, all `std::os::windows` or named pipes.**

```
$ cargo +stable check --locked --message-format=short
src/agent_check.rs:1041:18: error[E0433]: cannot find `windows` in `os`
src/master/mod.rs:58:17: error[E0433]: cannot find `windows` in `net`
src/protocol/acp/process.rs:64:17: error[E0599]: no method named `creation_flags` found for … `tokio::process::Command`
src/antigravity_acp.rs:115:25: error[E0599]: no method named `file_attributes` found for struct `std::fs::Metadata`
src/session_watcher/copilot_status.rs:159:10: error[E0599]: no method named `share_mode` found for … `OpenOptions`
…
error: could not compile `wta` (bin "wta") due to 46 previous errors; 13 warnings emitted
```

By kind: 21 × E0433 (unresolved `std::os::windows::…` or `tokio::net::windows::named_pipe`), 21 × E0599
(a Windows-only method: `creation_flags`, `raw_handle`, `as_raw_handle`, `file_attributes`, `share_mode`,
`from_wide`, `encode_wide`, or a method on a value whose type failed to resolve), 3 × E0277 (follow-on).

Two things did **not** fail, which matters for reading the numbers:

- `windows-sys` and `tracelogging` are unconditional dependencies, and both compile on Linux. `windows-sys`
  is only declarations there, so its 105 uses pass `cargo check` and fail later, at link time.
- All of the roughly 290 packages in the Linux dependency graph resolved and compiled. Run against this project's
  `deny.toml`, `cargo deny check licenses bans sources` reports one error only: the `wta` package itself has
  no `license` field (the repository licence is MIT). Every dependency passes our allow-list.

### 3.2 Smallest change set that compiles, links and runs

Done on a scratch branch. Four steps, each measured with `git diff --shortstat`.

| Step | Change | Result |
|---|---|---|
| 1. Type-check | New `src/linux_compat.rs` (288 lines): a look-alike of `tokio::net::windows::named_pipe` backed by Unix sockets, and of the used parts of `std::os::windows` (`fs`, `process`, `ffi`, `io`). A `sed` over 27 files swaps the two paths for `crate::named_pipe` and `crate::os_ext` (+53/−41 lines). | `cargo check` passes (42 s). |
| 2. Link | `cargo build` then fails in the linker: first `unable to find library -lkernel32` (one explicit `#[link]`), then 41 undefined Win32 symbols. 30 functions in 15 files gated with `#[cfg(windows)]` and given a non-Windows stub; one real Unix replacement (process group in place of a Job object). Tracked files now +271/−69 in 32 files. | Binary links (393 MB debug). `wta --help` prints all subcommands. |
| 3. Tests | Shim +40 lines: `raw_arg`, `AsHandle`, and link-time dummies for 18 Win32 functions that only Windows-specific tests call. | Test binaries build. |
| 4. Run | +4 lines: `coordinator::needs_cmd_wrapper` returns `false` off Windows (found at run time, see 3.4). | A chat turn works. |

Final size: **33 files, +603/−69; 328 of the added lines are the new shim, so 32 existing files changed by
+275/−69.** The patch is `$S/logs/final.diff`.

The 41 Win32 functions reached from `main` at link time, by purpose:

| Purpose | Functions | Where |
|---|---|---|
| Process containment (Job objects, suspended start, thread resume) | `CreateJobObjectW`, `SetInformationJobObject`, `AssignProcessToJobObject`, `TerminateJobObject`, `QueryInformationJobObject`, `CreateToolhelp32Snapshot`, `Thread32First/Next`, `OpenThread`, `ResumeThread`, `GetProcessIdOfThread`, `GetCurrentProcess` | `protocol/acp/process.rs`, `agent_hooks_installer/opencode.rs`, `cli/native_agent.rs` |
| Pipe access control (SID, SDDL) | `OpenProcessToken`, `GetTokenInformation`, `ConvertSidToStringSidW`, `ConvertStringSecurityDescriptorToSecurityDescriptorW`, `LocalFree` | `master/mod.rs`, `agent_tools/action_proposal/pipe_security.rs` |
| Cross-process locks | `CreateMutexW`, `WaitForSingleObject`, `ReleaseMutex`, `CloseHandle` | `agent_check.rs`, `agent_hooks_installer.rs` |
| Master shutdown signal | `OpenEventW`, `RegisterWaitForSingleObject`, `UnregisterWaitEx` | `master/shutdown.rs` |
| Registry (fresh `PATH`, group policy) | `RegOpenKeyExW`, `RegQueryValueExW`, `RegCloseKey`, `RegGetValueW`, `ExpandEnvironmentStringsW` | `agent_check.rs`, `cli/native_agent/policy.rs` |
| Packaged-app identity | `GetCurrentPackageFamilyName`, `GetCurrentPackageId` | `runtime_paths.rs`, `logging.rs` |
| Credential Manager | `CredReadW`, `CredFree`, `GetLastError` | `custom_model_provider.rs` |
| Process probe | `OpenProcess`, `GetExitCodeProcess`, `GetProcessTimes`, `QueryFullProcessImageNameW` | `session_watcher/copilot_status.rs` |
| Console and locale | `SetConsoleCtrlHandler`, `GetLocaleInfoEx`, `GetDateFormatEx` | `logging.rs`, `cli/native_agent.rs`, `rtl.rs`, `ui/agents_view.rs` |

The clipboard code (`win32.rs`, `clipboard_image.rs`) does not appear: upstream already gates it and ships
non-Windows stubs that return `Unsupported`. `helper/runtime.rs` likewise already has a non-Windows branch.

What the stubs mean: these 30 functions do nothing useful on Linux yet. Locks are not taken, the pipe has
socket mode 0600 instead of an ACL, the credential read is `todo!()`, the process probe returns
"unavailable", dates fall back to ISO format.

### 3.3 Unit tests on Linux

Run directly from the test binary, with `env -i`, `PATH=/usr/bin:/bin` (so no real agent CLI could be
started) and `HOME`, `USERPROFILE`, `LOCALAPPDATA`, `APPDATA`, `XDG_RUNTIME_DIR`, `TMPDIR` pointing into `$S`.

```
test result: FAILED. 3025 passed; 90 failed; 6 ignored; 0 measured; 0 filtered out; finished in 10.77s
```

The 90 failures, classified by their panic message (pattern match, so approximate):

| Count | Cause |
|---:|---|
| 34 | The test needs `cmd.exe`, PowerShell, `pwsh`, Git Bash or `wtcli`, or executes a `.cmd` shim |
| 33 | Windows path semantics: `C:\…` treated as absolute, backslash basenames, `;` in `PATH`, `.exe`/`.cmd` search |
| 13 | A stubbed or dummy Win32 call (job, event, locale, date, credential, process probe, file-sharing lease) |
| 7 | Artefact of the sparse checkout (tests read C++ sources or the hook bundle through the repository layout) |
| 2 | Artefact of the shim (socket path longer than `SUN_LEN` in the very long scratch path) |
| 1 | Unclassified (a timing assertion in `cli::sessions`) |

The two integration test files under `tests/` compile to zero tests on Linux: they are gated on Windows.

### 3.4 Live run

A 50-line mock ACP agent (Python, stdio JSON-RPC: `initialize`, `session/new`, `session/prompt`) stood in
for a real agent, because real ones need network access the spike did not have. The helper TUI ran inside a
private `tmux` server (no display involved).

```
$ wta --master spikemaster --agent "python3 mock_acp_agent.py" --agent-id custom:mock
$ wta --connect-master spikemaster --agent "python3 mock_acp_agent.py" --agent-id custom:mock --no-autofix
```

Master log (trimmed):

```
WARN master: master WT event channel unavailable; chat remains available … error=WT_COM_CLSID not set. Must run inside an Intelligent Terminal pane.
INFO master: named pipe listening; awaiting helper connections pipe_name=spikemaster secured=false
INFO session_mcp: master session MCP HTTP endpoint listening address=127.0.0.1:34357
WARN wt_protocol: failed to start wtcli publish error=No such file or directory (os error 2) … event_method="session_registry_changed"
INFO master: agent CLI spawned program=python3 …
INFO master: session bound to helper … session_id=SessionId("mock-session-1")
```

First attempt failed with `ACP Spawn Failed … No such file or directory`: `needs_cmd_wrapper` decides that
any program without an `.exe` on `PATH` is an npm shim and launches it as `cmd /c <program>`. The compiler
cannot see this kind of coupling. After the 4-line fix, the screen showed:

```
 ▼ > hello from linux
 ● MOCK-REPLY: hello from a Linux mock agent. Prompt had 6751 characters.
┌ / commands ──────────────────────────────────────────────────────────────────────────────┐
│>  /help     Show this command list                                                       │
│   /clear    Clear the chat scrollback (keeps session)                                    │
│   /new      Start a fresh ACP session (drops history)                                    │
│   /fix      Diagnose the active terminal and suggest a fix (/fix <hint>)                 │
│   /restart  Restart agent                                                                │
│   /stop     Cancel the in-flight prompt                                                  │
└──────────────────────────────────────────────────────────────────────────────────────────┘
```

So on Linux, with the patch: ratatui UI, input, slash-command popup, Markdown rendering (the reply's
`**Linux**` was rendered, not printed), prompt templating (6,751 characters of prompt and context around a
16-character message), helper ↔ master ACP over a socket, agent pooling and spawn in master, logging and
runtime prompt files all work.

## 4. Size and coupling per module

Lines are counted with a script that treats `*_tests.rs`, `tests.rs`, modules declared under
`#[cfg(test)]` and inline `#[cfg(test)]` blocks as test code (rustfmt indentation heuristic, so ±1%).
`src` + `tests` hold 180 `.rs` files, 210,723 lines, 8.1 MB: **94,950 product lines and 115,773 test lines.**

Columns: *check* = errors from unmodified `cargo check`; *Win32 fns* = functions calling Win32 that the
linker reached; *gates* = existing `cfg(windows)`/`cfg(not(windows))` attributes; *tests* = unit tests
passed / failed on Linux with the patch.

| Module | Product lines | Test lines | check | Win32 fns | gates | tests | Portability |
|---|---:|---:|---:|---:|---:|---:|---|
| `app` (TUI state machine, events, prompt queue, autofix, slash commands, Markdown) | 21,761 | 37,488 | 0 | 0 | 11 | 1012 / 3 | Portable |
| `master` (ACP multiplexer, agent pool, history, session MCP, shutdown) | 15,003 | 25,812 | 7 | 4 | 3 | 376 / 12 | Portable core. Windows at the edges: pipe ACL, shutdown event, WSL relay |
| `protocol/acp` (client, connection, prompts, spawn, process, model select, auth) | 13,325 | 16,499 | 5 | 4 | 6 | 356 / 7 | Portable protocol code. `process.rs` (Job objects) and parts of `spawn.rs` are Windows |
| session tracking (`session_registry`, `agent_sessions`, `session_watcher`, `session_mgmt`, `agent_lifecycle`, …) | 10,398 | 13,291 | 2 | 1 | 0 | 413 / 15 | Portable logic. Assumes Windows paths for working directories; `copilot_status.rs` is Windows |
| `ui` (ratatui views, theme, selection, RTL) | 8,180 | 4,841 | 0 | 2 | 0 | 189 / 4 | Portable. Two OS calls (RTL lookup, long date format) |
| `agent_hooks_installer` | 6,204 | 6,141 | 7 | 5 | 6 | 220 / 16 | Logic portable (drives each agent's own plugin commands). Named mutex and probe job are Windows |
| `cli` (arguments, subcommands, `native_agent`, hooks, sessions) | 4,138 | 3,201 | 6 | 3 | 0 | 125 / 9 | Mixed. `native_agent` (job, console handler, group policy) is Windows; `wt.rs` wraps `wtcli` |
| `coordinator` (delegate launches) | 3,287 | 1,086 | 0 | 0 | 0 | 84 / 5 | Compiles, but written for Windows command lines (`cmd /c`, PowerShell, `.cmd` shims) |
| `agent_tools` (MCP tool schema, action proposals, command resolution) | 3,161 | 2,023 | 5 | 3 | 4 | 74 / 3 | Portable except `pipe_security.rs`; command resolution knows PowerShell best |
| `shell` + `wt_protocol_events` (`ShellManager`, `WtChannel`, `CliChannel`) | 2,319 | 760 | 0 | 0 | 2 | 26 / 3 | Compiles, but is a client of `wtcli.exe`: the seam to replace |
| `agent_registry` + `agent_check` + `agent_source` | 1,992 | 961 | 4 | 4 | 5 | 51 / 4 | Registry table portable. `agent_check` is Windows (registry `PATH`, winget, mutex) |
| `helper` | 1,329 | 156 | 0 | 0 | 2 | 7 / 0 | Portable (already has a non-Windows branch) |
| `telemetry` + `logging` | 1,178 | 850 | 0 | 2 | 0 | 24 / 0 | ETW is Windows-only (compiles; a no-op off Windows, unverified). Logging portable |
| `antigravity_acp` (download and verify one vendor's ACP server) | 810 | 427 | 7 | 0 | 2 | 14 / 4 | Windows-specific |
| `usage` | 578 | 332 | 0 | 0 | 0 | 13 / 0 | Portable |
| `win32` + `clipboard_image` | 538 | 240 | 0 | 0 | 24 | 6 / 0 | Windows-only, already gated with stubs |
| `custom_model_provider` | 349 | 367 | 0 | 1 | 0 | 10 / 1 | Portable except the Credential Manager read |
| `runtime_paths` + `cwd_util` | 222 | 221 | 2 | 1 | 0 | 9 / 4 | Windows-specific (`LOCALAPPDATA`, package family, drive letters) |
| other small modules | 178 | 562 | 0 | 0 | 0 | 16 / 0 | Portable |
| `tests/` (integration) | 0 | 515 | 0 | 0 | 2 | 0 / 0 | Windows-only |
| **Total** | **94,950** | **115,773** | **45** | **30** | **67** | **3025 / 90** | |

(45 errors carry a file location; cargo's own count is 46.)

Windows assumptions the compiler does not see, counted in product code (comment lines excluded):

| Pattern | Lines | Files |
|---|---:|---:|
| `wtcli` | 161 | 6 |
| `wsl` (any case; WSL is modelled as a second "agent source") | 425 | 29 |
| `.exe` / `.cmd` / `.bat` literals | 104 | 20 |
| `powershell` / `pwsh` | 69 | 7 |
| `USERPROFILE` / `LOCALAPPDATA` / `APPDATA` | 20 | 9 |
| `cmd.exe` / `"cmd"` | 18 | 5 |

Two large files dominate: `master/mod.rs` (12,917 product lines) and `app.rs` (7,850).

## 5. The seams, and what smarterterm would put there

**Helper ↔ master transport.** There is no transport trait, but the ACP layer is already generic:
`protocol/acp/conn.rs` builds connections with `byte_streams<O, I>(outgoing, incoming)` over any
`AsyncWrite`/`AsyncRead`. The named-pipe types are named at 8 places in 7 files: `master/mod.rs`
(`create_master_pipe_instance`, `serve_helper`), `protocol/acp/client.rs` (connect with retry on Win32
error codes 2 and 231), `cli/mod.rs`, `cli/sessions.rs`, `cli/agent_tools.rs`, and the helper-owned
action-proposal pipe in `agent_tools/action_proposal/pipe.rs` and `pipe_security.rs`. The pipe name arrives
on the command line (`--master <name>`, `--connect-master <name>`).
*Replacement:* Unix sockets under `$XDG_RUNTIME_DIR/smarterterm/`, mode 0600, with a peer-credential check
(`SO_PEERCRED`) where upstream builds an SDDL descriptor. The spike's adapter is about 170 lines.

**Terminal control.** A real abstraction exists, in `shell/wt_channel/mod.rs`:

```rust
pub trait WtChannel: Send + Sync {
    async fn request(&self, method: &str, params: serde_json::Value) -> anyhow::Result<serde_json::Value>;
    fn is_available(&self) -> bool;
}
```

Its only implementation, `CliChannel` (`cli_channel.rs`, 1,379 product lines), starts one `wtcli.exe`
process per request and maps 16 method names to subcommands: `list_windows`, `list_tabs`, `list_panes`,
`get_active_pane`, `get_pane_context`, `read_pane_output`, `get_process_status`, `get_settings`,
`get_custom_acp_commands`, `get_capabilities`, `create_tab`, `split_pane`, `close_pane`, `focus_pane`,
`send_input`, `publish`. A separate path sends a native-profile resume request. It finds the terminal
through `WT_COM_CLSID`.
Three things bypass the trait: event subscription (`CliChannel::subscribe_events` and `start_reader` keep a
`wtcli listen` child alive and parse its JSON lines; an upstream comment says "the `WtChannel` trait surface
doesn't expose event subscription"), the free functions `spawn_wtcli_*`, and the publish queue in
`wt_protocol_events.rs` (`wtcli publish --existing-only <json>`).
*Replacement, two ways:* (1) make smarterterm's control CLI (`stctl`) accept `wtcli`'s subcommands and
print the same JSON, so that only `resolve_wtcli_path` changes; or (2) write a `SocketChannel` that
implements the trait and the event stream over the control socket. smarterterm needs `stctl` anyway; (1)
keeps the fork's diff smallest, (2) avoids a process per request.

The event vocabulary is the larger part of the contract. WTA publishes 13 event methods to the terminal
(`autofix_state`, `agent_state_changed`, `agent_status`, `session_registry_changed`,
`pane_agent_session_changed`, `agent_sessions_retired`, `resume_in_new_agent_tab`, `switch_agent`,
`set_agent_chip_target`, `restart_agent_stack`, `request_default_paste`, `close_agent_pane`,
`agent_availability_changed`) and reacts to roughly 25 to 30 from it (grep count, approximate:
`vt_sequence`, `connection_state`,
`agent_event`, `tab_changed`, `tab_closed`, `tab_renamed`, `agent_prompt`, `agent_paste_text`,
`autofix_execute`, `autofix_dismiss_suggestion`, `set_agent_state`, `load_session`, `rebind_agent`, …).
The other half lives in upstream's C++: `src/tools/wtcli/main.cpp` (1,570 lines),
`TerminalProtocolComServer.cpp` (1,891 lines), `TerminalProtocol.idl` (21 methods on `IProtocolServer`),
and the agent-pane code in `TerminalApp`. smarterterm writes that half in GTK and Rust in either option.

**Agent launch and registration.** `agent_registry::KNOWN_AGENTS` is a plain table: Copilot
`copilot --acp --stdio`; Claude `npx -y @agentclientprotocol/claude-agent-acp@0.65.0`; Codex
`npx -y @agentclientprotocol/codex-acp@1.1.13`; Gemini `gemini --acp`; OpenCode `opencode acp`;
Antigravity `agy_acp_server.exe`. It also holds model flags, resume flags, auth flow and install hints.
(Upstream's C++ `AcpModelUtils.h` holds the same commands and is called authoritative.) Master receives its
default agent as `--agent`/`--agent-id`; `resolve_agent_selection` only chooses among known ids and never
runs a command string that arrived over the pipe. The spawn path is
`protocol/acp/spawn.rs::spawn_host_agent_process` → `process.rs::AgentProcess::spawn` →
`ProcessJob::spawn` (Job object: create suspended, assign, resume).
*Replacement:* a process group or a systemd scope with kill-on-parent-death. The WSL branch of the same
file already uses the POSIX technique (`setsid`, `kill -KILL -- -$pgid`, start-time check against PID
reuse). Also to change: the `cmd /c` wrapper, `agent_check::spawn_path` (registry `PATH`, `;` separator),
`exe_search_order: [".exe", ".cmd"]`, and `WTA_CLI_PATH=…/wta.exe`.

**Session MCP endpoint.** `master/session_mcp.rs` (1,482 product lines): hand-written HTTP/1.1 on
`tokio::net::TcpListener`, `127.0.0.1`, path `/mcp`, one bearer capability per ACP session (looked up by
its hash), MCP versions 2024-11-05 to 2025-06-18. Tool definitions and dispatch are in
`agent_tools/session_mcp.rs` (318) and `agent_tools/action_proposal/schema.rs` (902). Requests are forwarded
to the owning helper as ACP extension methods (`_intellterm.wta/request_terminal_actions`,
`…/request_user_input`). Portable; the listener started on Linux. The WSL relay (an embedded Python and
PowerShell script) is the only Windows part. It was not exercised end to end: the session was created with
`mcp_servers=0`, apparently because the mock agent did not advertise HTTP MCP support (unverified).

**Autofix.** The helper subscribes to terminal events. `app_events.rs` handles `vt_sequence` events whose
payload is a FinalTerm mark (`osc:133;A`, `osc:133;C`, `osc:133;D;<exit code>`) with pane and tab ids,
plus `connection_state` and the chrome's commands (`autofix_execute`, `autofix_execute_from_detected`,
`autofix_dismiss_suggestion`, `shell_command_failed`). The per-tab state machine is `app/autofix.rs` (652
lines), the prompt is `prompts/auto-fix.md`, pane text comes through `get_pane_context` and
`read_pane_output`, and the result goes back as an `autofix_state` event for the bottom bar.
*Replacement:* smarterterm publishes OSC 133 marks as the same JSON events and draws the bar from
`autofix_state`.

**Agent lifecycle hooks.** Every bundle calls `wtcli.exe agent-hook --cli-source <agent> --event agent.*`.
That command is C++ in `wtcli`, not part of WTA; it relays an `agent_event` to subscribers (that it reads
the agent's hook JSON from standard input is unverified).
*Replacement:* `stctl agent-hook`, written new.

**Smaller seams.**

| Upstream | smarterterm |
|---|---|
| `custom_model_provider::read_api_key` → `CredReadW` | Secret Service lookup (`oo7`) |
| `runtime_paths.rs` → `%LOCALAPPDATA%\[Packages\<family>\…]\IntelligentTerminal` | `~/.local/state/smarterterm`, `~/.cache/smarterterm` |
| Named mutexes (hook mutation, Copilot install) | `flock` on a lock file |
| `WTA_MASTER_SHUTDOWN_EVENT` named event | `SIGTERM`, or the control socket closing |
| Registry group policy (`cli/native_agent/policy.rs`) | None |
| `agent_check` winget install of Copilot | Install instructions only |
| `win32.rs` clipboard, `clipboard_image.rs` (DIB → PNG) | Clipboard read through the terminal's control socket |
| `rtl.rs` `GetLocaleInfoEx`, `agents_view.rs` `GetDateFormatEx` | Language table; ISO or ICU date |
| `copilot_status.rs`: liveness by Windows sharing violation on a lease file | `/proc/<pid>` and `flock` probe (behaviour to verify) |

## 6. Reusable as-is under MIT, whatever is decided

Copying any of this needs the upstream copyright notice in `NOTICE.md`. Product names in strings are
trademarks and must be replaced.

| What | Path (under `tools/wta/`) | Size | Notes |
|---|---|---:|---|
| Agent system prompt | `prompts/terminal-agent.md` | 4,533 B | Says "Windows Terminal" and names `wtcli --json list-profiles`: 3 lines to edit |
| Autofix prompt | `prompts/auto-fix.md` | 4,106 B | One product-name line |
| Hook bundle, Claude | `wt-agent-hooks/claude/` | 2,798 B | POSIX `sh` commands (`command -v wtcli.exe && …; exit 0`). Portable after renaming the command. 7 events |
| Hook bundle, Codex | `wt-agent-hooks/codex/` | 2,319 B | Has a POSIX `command` and a separate `commandWindows`. Portable after renaming |
| Hook bundle, Copilot | `wt-agent-hooks/copilot/` | 2,735 B | `exec` + `args`, no shell. Portable after renaming |
| Hook bundle, Gemini | `wt-agent-hooks/gemini-extension/` | 3,659 B | PowerShell syntax (`try { … } catch { }`): Windows-specific, rewrite the commands |
| Hook bundles, Antigravity | `wt-agent-hooks/antigravity/`, `antigravity-wsl/` | 3,314 B | Call `powershell.exe`: Windows/WSL-specific |
| Hook bundle, OpenCode | `wt-agent-hooks/opencode/` | 41,574 B | JavaScript plugin. Returns early unless `process.platform === "win32"`, backslash log path: needs edits |
| Hook debug logger | `wt-agent-hooks/hook-debug/state-logger.ps1` | 5,510 B | PowerShell only |
| Hook contract description | `wt-agent-hooks/README.md` | 36,461 B | Documents the event names and payloads |
| UI strings | `locales/*.yml` | 89 files, 2.78 MB | `en-US.yml` is 32,783 B, 231 keys, 20 lines with product or vendor names. Loaded by `rust-i18n` through `build.rs` |
| Markdown rendering | `src/app/agent_markdown.rs` | 655 lines + 1,121 test lines | Depends only on `theme`; uses `tui-markdown` 0.3.11 |
| Self-contained UI pieces | `src/ui/line_diff.rs` (382), `shimmer.rs` (64), `command_format.rs` (131), `card.rs` (107), `popup.rs` (52), `src/theme.rs` (90), `src/text_selection.rs` (444) | 1,270 lines | No dependency on application state |
| UI layout code | rest of `src/ui/` (23 files, 7,334 product lines in the directory) | | Renders from `&mut App` (`chat.rs` alone refers to `crate::app` 48 times). Reusable together with `app` (21,761 lines), otherwise as a layout reference |
| ACP connection wrapper | `src/protocol/acp/conn.rs` | 603 lines | Depends only on `agent-client-protocol` 1.3.0 |
| Agent table | `src/agent_registry.rs` | 659 lines | Launch commands, pinned adapter versions, flags |
| Slash commands | `src/commands.rs` | 357 lines | |
| Transcript classifiers | `src/session_watcher/classify_{claude,codex,copilot,gemini}.rs` | 433 lines | Read each agent's own session files |
| Session MCP tools | `src/agent_tools/session_mcp.rs`, `action_proposal/schema.rs` | 1,220 lines | Schema refers to `coordinator` in 6 places |
| Design documents | `OVERVIEW.md`, `terminal-acp-shell-integration.md`, `acp-multi-session-concurrency.md`; repository `doc/wtcli-commands.md`, `doc/security-model.md` | | The control-CLI reference is the specification for `stctl` |
| Test suite | `src/**/*_tests.rs` and inline tests | 115,773 lines | 3,025 tests pass on Linux with the spike patch |

## 7. Effort: porting against rewriting

These are estimates. The measured inputs are the counts in sections 3 and 4; the rest is judgement and is
marked.

**Port (a).** Work on the WTA side:

| Item | Basis | Size (estimate) |
|---|---|---|
| Platform layer in place of the spike's shim and stubs: socket transport with peer check, process groups, file locks, shutdown, Secret Service, XDG paths, locale and date, process probe | 30 Win32-calling functions, about 940 lines of Windows code; spike stubbed them in 275 lines | 800 to 1,200 new lines |
| Behaviour fixes the compiler cannot find: executable lookup and `PATH`, working-directory identity, delegate command lines, shell kinds beyond PowerShell | 67 of the 90 failing tests point at these; about 250 lines of Windows literals in 20 files | 1,500 to 3,000 lines touched in about 25 files (unverified) |
| Control channel: `wtcli`-compatible `stctl`, or a `SocketChannel` | `cli_channel.rs` 1,379 lines as reference | 0 to 500 lines in WTA |
| Names, strings, hook bundles, build script (drop the telemetry header, make `windows-sys` and `tracelogging` Windows-only dependencies) | 20 string lines, 8 bundles, `build.rs` 264 lines | A few hundred lines |

Total: **about 3,000 to 5,000 lines touched or added on a base of 95,000**, with a passing test suite to
steer by. The first step is already demonstrated: build, link and one chat turn took one session and 600
lines.

**Rewrite (b).** A helper with the same visible features has to contain the same subsystems. Mapping
upstream's product lines to a leaner new implementation (all estimates, unverified):

| Subsystem | Upstream product lines | New, leaner |
|---|---:|---:|
| ACP client, spawn, prompts, auth, model selection | 13,325 | 4,000 to 5,000 |
| TUI and its state (chat, input, permission, popups, queue) | 29,941 | 6,000 to 8,000 |
| Master: pooling, routing, history | 15,003 | 3,000 to 5,000 |
| Session MCP endpoint and tool schema | 2,702 | about 2,000 |
| Session tracking for the sidebar | 10,398 | 2,000 to 3,000 |
| Hook installer | 6,204 | 1,000 to 1,500 |
| CLI and delegation (`cli`, `coordinator`) | 7,425 | about 2,000 |
| **Total** | | **20,000 to 27,000, plus tests** |

That is five to eight times the port's touched lines. A deliberately smaller helper (chat, permission
prompts, autofix; no session sidebar, delegation or session MCP) would be about 8,000 to 10,000 lines, but
then it is no longer the same feature set, which is the project's stated goal.

**Needed in both options, so not a difference:** the terminal-side protocol server and event bus in the
GTK app, `stctl` including `agent-hook`, and shell integration that emits OSC 133.

**Ongoing cost, port only.** Upstream changed +25,292/−14,598 lines in `tools/wta/src` in the 30 days to
2026-11-23 (24 commits; 11 touched `master/mod.rs`). A fork that follows `main` would rebase against that
every week. A fork that re-syncs at chosen tags pays once per sync, and the cost depends on how local the
Linux changes stay: the spike's patch is one new file plus one-line substitutions and `cfg` attributes,
which is the shape that rebases cheaply. Deleting unused subsystems (WSL, Antigravity installer, group
policy, telemetry) would shrink the code we own but end cheap re-syncs; that choice can wait.

## 8. Recommendation

**Fork and port (a).** Vendor `tools/wta` at a pinned upstream commit as a crate in this workspace, keep the
MIT notice, and confine the Linux work to a `platform` module, `cfg` attributes and a small number of
behaviour fixes. Do not prune Windows code in the first pass. Re-sync with upstream at tags when a feature
is wanted, not continuously.

Reasoning, tied to the evidence:

- The port's first milestone is not hypothetical: the unmodified TUI, master and ACP path ran here after
  600 lines.
- The agent pane is upstream's ratatui TUI. Reusing it gives the "near-identical look" goal directly; the
  rewrite would have to reproduce 7,300 lines of view code that only works with its 21,800-line state.
- The pieces smarterterm must write anyway (control socket, `stctl`, events, OSC 133) are the same in both
  options, and WTA tolerates their absence, so they can arrive one at a time: chat first, then pane context,
  then autofix, then the session sidebar.
- 3,025 passing tests are an executable description of behaviour; the 90 failures are a to-do list.

Suggested order if accepted: (1) vendor at a tag and land the platform layer with real implementations;
(2) decide `stctl`-compatible-with-`wtcli` or `SocketChannel`; (3) fix the behaviour clusters from 3.3,
executable lookup first; (4) rename and replace product strings and hook bundles.

What would change the recommendation:

- A decision to drop the master/helper process model or the TUI pane in favour of something structurally
  different. Then little of the 95,000 lines applies and (b) with the assets of section 6 is right.
- A wish for a codebase small enough to read in full. The fork is 95,000 lines with two files over 7,000.
- Upstream moving the helper ↔ terminal contract into something Windows-only (for example direct COM from
  Rust). Today it is a child process and JSON, which is why the port is cheap.

## 9. Not verified, and limits of this spike

- No real agent was run (network was limited to GitHub and crates.io). Copilot, Claude, Codex, Gemini and
  OpenCode over ACP on Linux through this build are untested. Authentication flows are untested.
- Nothing that needs the terminal was exercised: pane context, `create_terminal` in a pane, autofix,
  delegation, the session sidebar, hook installation, the session MCP tools end to end, permission prompts.
- The 30 stubbed functions have no Linux behaviour yet (see 3.2). The process-group replacement kills with
  an external `kill` command and was only seen to start a child, not to clean up descendants.
- The shim's socket path is derived from the pipe name and breaks when the directory path is longer than
  `SUN_LEN`; fine under `/run/user/<uid>`.
- Test-failure classification is by message pattern; 7 of the 90 failures come from the sparse checkout and
  would likely pass in a full clone (unverified).
- Product/test line split is a heuristic (±1%).
- That `tracelogging` emits nothing on Linux is the crate's documented design, not something checked here.
- The effort figures in section 7 are estimates.
- Upstream's willingness to take a Linux `cfg` patch is unknown.
- Built with rustc 1.100.0, not the pinned 1.93; behaviour differences are not expected but unchecked.

## 10. Reproducing

```
git clone --depth 1 --filter=blob:none --sparse https://github.com/microsoft/intelligent-terminal.git upstream
cd upstream && git sparse-checkout set tools/wta dep/telemetry .cargo
cd tools/wta && . ~/.cargo/env
cargo +stable check --locked --message-format=short            # the 46 errors
git apply $S/logs/final.diff                                    # spike patch (scratch only, temporary)
cargo +stable rustc --locked -- -C link-arg=-Wl,--error-limit=0 # lists every undefined Win32 symbol when stubs are removed
cargo +stable test --locked --no-run                            # then run the test binary with a clean environment
```

Scratch contents: `$S/logs/` (all command output, `final.diff`, `module-table.md`, `failed-tests.txt`),
`$S/scripts/` (`loc.py` line counter, `stub.py` stub table, `mock_acp_agent.py`), `$S/upstream/` (the clone
on branch `linux-spike` with the patch applied). The scratch directory is temporary. The patch contains
upstream code and was deliberately not copied into this repository.
