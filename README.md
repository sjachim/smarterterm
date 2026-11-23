# smarterterm

A terminal emulator for Linux (Ubuntu first) with native AI-agent integration: a GTK4 + Rust
counterpart of Microsoft's [Intelligent Terminal](https://github.com/microsoft/intelligent-terminal),
which is a Windows-only fork of Windows Terminal.

**Status: early.** A single-window terminal runs your shell: colours, Unicode, keyboard input,
scrollback, paste and resize work. Tabs, panes, images on screen, selection and all agent features
are still to come. Background and plan:
[docs/research/initial-research.md](docs/research/initial-research.md).

![Test pattern rendered by smarterterm](docs/screenshots/m1-test-pattern.png)

```bash
sudo apt install libgtk-4-dev libadwaita-1-dev build-essential
cargo run --release -p st-app            # runs $SHELL
cargo run --release -p st-app -- -e htop # runs a program
cargo test --workspace
```

Keys the terminal keeps for itself: Ctrl+Shift+V pastes, Shift+PageUp/PageDown and the mouse wheel
scroll the history.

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
