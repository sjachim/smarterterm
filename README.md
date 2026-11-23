# smarterterm

A terminal emulator for Linux (Ubuntu first) with native AI-agent integration: a GTK4 + Rust
counterpart of Microsoft's [Intelligent Terminal](https://github.com/microsoft/intelligent-terminal),
which is a Windows-only fork of Windows Terminal.

**Status: early.** The terminal-emulation core and the PTY layer exist and are tested headlessly;
there is no window yet. Background and plan:
[docs/research/initial-research.md](docs/research/initial-research.md).

```bash
cargo test --workspace
```

Planned:

- Windows-Terminal-style tabs, panes, profiles, colour schemes, command palette and `settings.json`
- Docked agent pane speaking the Agent Client Protocol (Claude, Codex, Gemini, Copilot, OpenCode, custom)
- Sidebar with tab and agent status, error detection with suggested fixes, agent session management
- Modern terminal features: 24-bit colour, full Unicode, inline images (iTerm2, kitty, sixel),
  hyperlinks, shell integration, clipboard and drag and drop
- Session persistence: built-in detach/attach, tmux control-mode integration, GNU screen discovery
- Rich output: LaTeX and Markdown rendered inline
- First-class bash, zsh, fish, nushell and Python REPL profiles

Not affiliated with or endorsed by Microsoft.

## Licence

MIT, see [LICENSE](LICENSE).
