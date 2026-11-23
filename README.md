# smarterterm

A terminal emulator for Linux (Ubuntu first) with native AI-agent integration: a GTK4 + Rust
counterpart of Microsoft's [Intelligent Terminal](https://github.com/microsoft/intelligent-terminal),
which is a Windows-only fork of Windows Terminal.

**Status: early.** A terminal with tabs and split panes: colours, Unicode, inline images (iTerm2,
kitty and sixel protocols), keyboard input with input methods and compose sequences, mouse
selection, copy and paste, mouse support for programs such as vim, scrollback, zoom and resize work.
Settings, profiles, the command palette and all agent features are still to come. Background and plan:
[docs/research/initial-research.md](docs/research/initial-research.md).

![Test pattern rendered by smarterterm](docs/screenshots/m1-test-pattern.png)
![Inline images through three protocols](docs/screenshots/m1-inline-images.png)
![Two tabs, the second split into three panes](docs/screenshots/m2-tabs-panes.png)

```bash
sudo apt install libgtk-4-dev libadwaita-1-dev build-essential
cargo run --release -p st-app            # runs $SHELL
cargo run --release -p st-app -- -e htop # runs a program
cargo test --workspace
```

Tabs and panes use Windows Terminal's default keys:

| Keys | Action |
|---|---|
| Ctrl+Shift+T / Ctrl+Shift+N | New tab / new window |
| Ctrl+Shift+W | Close the pane; the last pane closes its tab |
| Ctrl+Tab, Ctrl+Shift+Tab, Ctrl+PageDown/PageUp | Next / previous tab |
| Ctrl+Alt+1 … 9 | Go to tab by number |
| Alt+Shift+Plus / Alt+Shift+Minus | Split the pane to the right / downwards |
| Alt+Arrow | Move focus to the pane on that side |
| Alt+Shift+Arrow | Move the pane's edge |
| F11 | Full screen |

New tabs and panes start in the directory of the pane you were in. A pane closes when its program exits.

Keys and mouse each terminal keeps for itself:

- Ctrl+Shift+C copies the selection, Ctrl+Shift+V pastes.
- Drag selects; double click selects a word, path or URL; triple click a line. Selecting also fills
  the primary selection, and middle click pastes it.
- Shift+PageUp/PageDown and the mouse wheel scroll the history.
- Ctrl+Plus and Ctrl+Minus change the font size, Ctrl+0 restores it.
- While a program uses the mouse itself (vim, htop, tmux), hold Shift to select text instead.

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
