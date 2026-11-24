# smarterterm

A terminal emulator for Linux (Ubuntu first) with native AI-agent integration: a GTK4 + Rust
counterpart of Microsoft's [Intelligent Terminal](https://github.com/microsoft/intelligent-terminal),
which is a Windows-only fork of Windows Terminal.

**Status: early.** A terminal with tabs and split panes: colours, Unicode, inline images (iTerm2,
kitty and sixel protocols), keyboard input with input methods and compose sequences, mouse
selection, copy and paste, mouse support for programs such as vim, scrollback, zoom and resize work.
Profiles, colour schemes and key bindings come from a Windows-Terminal-style `settings.json`, and
there is a command palette. A settings UI and all agent features are still to come. Background and plan:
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

Keys are Windows Terminal's defaults, and can be changed in the settings file:

| Keys | Action |
|---|---|
| Ctrl+Shift+P | Command palette: type to find any action, Enter to run it |
| Ctrl+Shift+T / Ctrl+Shift+N | New tab / new window |
| Ctrl+Shift+1 … 9 | New tab with that profile (also the menu next to "+") |
| Ctrl+Shift+W | Close the pane; the last pane closes its tab |
| Ctrl+Tab, Ctrl+Shift+Tab, Ctrl+PageDown/PageUp | Next / previous tab |
| Ctrl+Alt+1 … 9 | Go to tab by number |
| Alt+Shift+Plus / Alt+Shift+Minus | Split the pane to the right / downwards |
| Alt+Arrow | Move focus to the pane on that side |
| Alt+Shift+Arrow | Move the pane's edge |
| F11, Alt+Enter | Full screen |
| Ctrl+Shift+C / Ctrl+Shift+V | Copy / paste (also Ctrl+Insert / Shift+Insert) |
| Ctrl+Plus / Ctrl+Minus / Ctrl+0 | Font size up / down / reset |
| Shift+PageUp/PageDown, Ctrl+Shift+Home/End | Scroll the history |
| Ctrl+Shift+, | Open the settings file (created from a template if missing) |

New tabs and panes start in the directory of the pane you were in. A pane closes when its program exits.

## Controlling it from the command line

A running smarterterm listens on a per-user Unix socket, and `stctl` talks to it. Its commands,
options and `--json` output follow `wtcli`, the control tool of Microsoft's Intelligent Terminal.

```bash
cargo build --release -p stctl          # target/release/stctl
stctl list-panes                        # panes with their ids, sizes, programs, directories
stctl send-keys 'make test' Enter       # type into the active pane
stctl capture-pane -l 50                # read the last 50 lines of it
stctl new-tab -c htop -n monitor        # open a tab running a command
stctl split-pane -d down -p Zsh         # split with a profile
stctl --json active-pane                # machine-readable
stctl listen                            # print events as they happen, one JSON object per line
```

Events include every shell-integration mark (`vt_sequence` with `osc:133;D;<exit code>` when a
command ends), panes starting and ending, and tabs changing. `stctl
publish` and `stctl send-event` hand an event to everyone listening.

Inside a pane, `$SMARTERTERM_SOCKET` and `$SMARTERTERM_PANE` tell programs which smarterterm and
which pane they are in. Any program running as you can use the socket, including to type into
your shells; finer-grained permissions are planned.

## Shell integration

bash and zsh started from a profile tell the terminal where each prompt starts, where a command's
output starts, how the command ended and which directory the shell is in. smarterterm loads its
script through the shell's own start-up options (`bash --rcfile`, `ZDOTDIR` for zsh), then your
own start-up files as usual: nothing in your home directory is edited. Set
`"shellIntegration": false` in a profile to turn it off. fish 4 and nushell report these by themselves.

When a command fails, the status bar at the bottom of the window shows a warning with its exit
code, until the next command in that pane starts.

![A failed command shown in the status bar](docs/screenshots/m3-error-indicator.png)

## Formulas in the terminal

`stex` typesets a LaTeX formula and prints it as an inline image, in the iTerm2 image protocol
that smarterterm displays. It is a small program of its own; the terminal needs no change for it.

```bash
cargo build --release -p stex                         # target/release/stex
stex 'E = mc^2'                                       # inline: sits in the line of text
stex --display '\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}'   # display style, on a line of its own
echo '\int_0^\infty e^{-x^2}\,dx' | stex --display    # the formula can come from a pipe
stex --size 28 --color ffcc00 '\nabla \times \mathbf{B}'
stex --png formula.png '\sum_{k=1}^n k^2'             # a PNG file instead, transparent background
```

Put the formula in single quotes so that the shell leaves its backslashes alone. `stex` asks the
terminal for the height of a text row and sizes the formula to fit (it assumes 18 pixels when the
terminal does not answer); `--size` gives the font size in pixels instead. The default colour is
light, for a dark background. A mistake in the TeX is reported on standard error with the place
where it was noticed, the exit code is 1, and nothing is printed.

The engine is RaTeX with the KaTeX fonts built in: it knows KaTeX's commands, not every LaTeX
package. Letters those fonts lack, such as ł, ę and ą inside `\text{…}`, are taken from a font of
the system and left out if it has none; name a font that has them with
`RATEX_UNICODE_FONT=/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf`.

## Settings

`~/.config/smarterterm/settings.json` uses Windows Terminal's format (JSON with comments). Without
the file, smarterterm offers a profile for each shell it finds (bash, zsh, fish, nushell, …) and
for Python, with your login shell as the default. A minimal file:

```jsonc
{
    "defaultProfile": "Zsh",
    "profiles": {
        "defaults": { "font": { "face": "JetBrains Mono", "size": 12 }, "colorScheme": "One Half Dark" },
        "list": [
            { "name": "Bash", "hidden": true },          // adjusts or hides a detected profile
            { "name": "Build box", "commandline": "ssh -t build 'tmux new -A -s main'",
              "startingDirectory": "~/src", "cursorShape": "filledBox", "historySize": 20000 }
        ]
    },
    "schemes": [ /* your own colour schemes, in Windows Terminal's format */ ]
}
```

Keys read so far: `defaultProfile`; per profile `name`, `guid`, `commandline`, `startingDirectory`,
`colorScheme`, `font.face`, `font.size`, `cursorShape`, `historySize`, `shellIntegration`, `hidden`;
`schemes`; and
`keybindings` / `actions`, for example `{ "keys": "ctrl+t", "id": "Terminal.OpenNewTab" }`
(`"id": null` frees a key).
Windows Terminal's 16 colour schemes are built in (Campbell is the default). The file is read at
start; a mistake in it is reported in the window and the built-in defaults are used.

Mouse in a terminal:

- Drag selects; double click selects a word, path or URL; triple click a line. Selecting also fills
  the primary selection, and middle click pastes it.
- The wheel scrolls the history.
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
