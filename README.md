# smarterterm

A terminal emulator for Linux (Ubuntu first) with native AI-agent integration: a GTK4 + Rust
counterpart of Microsoft's [Intelligent Terminal](https://github.com/microsoft/intelligent-terminal),
which is a Windows-only fork of Windows Terminal.

**Status: early.** A terminal with tabs and split panes: colours, Unicode, inline images (iTerm2,
kitty and sixel protocols), keyboard input with input methods and compose sequences, mouse
selection, copy and paste, mouse support for programs such as vim, scrollback, zoom and resize work.
Profiles, colour schemes and key bindings come from a Windows-Terminal-style `settings.json`, and
there is a command palette. The agent pane is there too: a chat with Claude, Codex, Gemini or
another agent, docked under the terminal, that knows what is on screen and can be asked about a
failed command. A settings UI, the sidebar and agent session management are still to come. Background and plan:
[docs/research/initial-research.md](docs/research/initial-research.md).

![Test pattern rendered by smarterterm](docs/screenshots/m1-test-pattern.png)
![Inline images through three protocols](docs/screenshots/m1-inline-images.png)
![Two tabs, the second split into three panes](docs/screenshots/m2-tabs-panes.png)
![The agent pane answering, with the error indicator in the status bar](docs/screenshots/m5-agent-pane-gemini.png)
![The sidebar listing three tabs with their states](docs/screenshots/m6-sidebar.png)

```bash
sudo apt install libgtk-4-dev libadwaita-1-dev build-essential
cargo build --release -p stctl -p st-session -p stlocal && tools/build-wta.sh --release   # agent pane, session host, local models
cargo run --release -p st-app            # runs $SHELL
cargo run --release -p st-app -- -e htop # runs a program
cargo test --workspace
tools/gui-smoke.sh                       # the whole app on a private display, 156 checks
tools/a11y-check.sh                      # what a screen reader reads, on a private display and bus
```

To have it in the applications menu, `tools/install-local.sh` copies the release programs into
`~/.local/bin` and a launcher entry and icon into `~/.local/share` (`--uninstall` removes them).
`tools/build-deb.sh` builds a Debian package from the same programs instead
(`target/deb/smarterterm_VERSION_ARCH.deb`, installed with `sudo apt install ./target/deb/smarterterm_*.deb`):
the commands go to `/usr/bin` and the agent helper to `/usr/libexec/smarterterm`. Its documentation folder
carries the licence of every Rust crate built into the programs (`tools/crate-licences.py` lists them, from
the sources cargo has downloaded).

Keys are Windows Terminal's defaults, and can be changed in the settings file:

| Keys | Action |
|---|---|
| Ctrl+Shift+P | Command palette: type to find any action, Enter to run it; `?` and a task hands the task to the agent in a new tab |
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
| Ctrl+Shift+A / Ctrl+Shift+K | Select everything / clear the screen and the history |
| Ctrl+Plus / Ctrl+Minus / Ctrl+0 | Font size up / down / reset |
| Shift+PageUp/PageDown, Ctrl+Shift+Home/End | Scroll the history |
| Ctrl+Shift+F | Find in the screen and history: Enter goes to the previous match, Shift+Enter to the next; `Aa` matches case, `.*` reads a regular expression |
| Ctrl+Shift+Z / Ctrl+Shift+X | Scroll to the previous / next prompt (needs shell integration) |
| Ctrl+Shift+O / Ctrl+Shift+L | Select what the previous / next command printed (needs shell integration) |
| Ctrl+Shift+S | Sidebar: the tabs as a list at the left, each with its state (running, failed, idle, what the agent is doing), directory and git branch |
| Ctrl+, | Settings window: start-up, appearance, the agent, each profile's own settings, and a list of all keys |
| Ctrl+Shift+, | Open the settings file (created from a template if missing) |
| Ctrl+Shift+. | Show or hide the agent pane (also the button at the left of the status bar) |
| Ctrl+Shift+I | Move the keyboard between the agent pane and the terminal |
| Ctrl+Alt+. | Ask the agent about the failed command, or show its answer (also a click on the warning) |
| Ctrl+Shift+/ | Switch the agent pane between the chat and its list of the agent's sessions |

The window looks like Ubuntu's own Terminal: a header bar with the new-tab button and the profile
menu at the left, the tab's title in the middle, search and a main menu at the right, and under it
a row of tabs that share its width, shown once there are two. `"showTabsInTitlebar": true` puts
the tabs in the title bar instead, as Windows Terminal does.

![The window with three tabs](docs/screenshots/ubuntu-layout.png)

"Rename tab" (command palette or right-click menu) gives a tab a name that stays.
New tabs and panes start in the directory of the pane you were in. If a profile's program cannot
be started, the window says why and opens your shell instead. A pane closes when its program
exits; if the program failed, the pane stays with the exit code until you press Enter
(`"closeOnExit": "always"` in a profile closes it regardless, `"never"` always keeps it).
A screen reader (Orca) sees the terminal as a terminal and reads its screen, with the cursor as
its caret; it is told what is selected and how text looks: bold, italic, underlined, struck through
and in which colours (GTK's accessible text interface; `tools/a11y-check.sh` reads it all over AT-SPI
on a private display and bus). Animated images (a GIF or APNG sent through the iTerm2 protocol, or kitty's animation frames) play
while they are on screen. Box-drawing characters and block elements (U+2500 to U+259F: lines, corners, double and rounded
frames, shades, quadrants) are drawn by the terminal rather than taken from the font, so frames
join without gaps at any font and size.

## The agent pane

Ctrl+Shift+. opens a chat with an AI agent under the terminal of the current tab. Each tab has its
own conversation; hiding the pane keeps it. The agent is given what the terminal shows, so "what
failed?" needs no copying. The pane is upstream's own chat program (`wta`, vendored in
`vendor/intelligent-terminal/` and ported to Linux), talking to the agent over the Agent Client
Protocol and to smarterterm through `stctl`.

| Setting | Meaning |
|---|---|
| `"acpAgent"` | `"claude"`, `"codex"`, `"gemini"`, `"grok"`, `"copilot"`, `"opencode"`, `"ollama"` (a model on this machine, below), or `"custom:<name>"`. Without it, the first of these found installed, never `"ollama"`. Claude and Codex run through their ACP adapters with `npx`; the others speak ACP themselves. |
| `"acpCustomCommand"` | The command line of a custom agent that speaks ACP on its standard input and output. |
| `"acpModel"` | The model the agent uses. Gemini and Copilot get it as `--model` on their command line; Claude, Codex, Grok and OpenCode get it over ACP once the session is open, as upstream does (OpenCode names models `provider/model`, such as `ollama/gemma4:26b`). With `"ollama"` it is needed: the Ollama model to run (`ollama list`), also chosen in the settings window from the models Ollama has. |
| `"agentPanePosition"` | `"bottom"` (default), `"top"`, `"left"` or `"right"`: the side of the tab the pane docks on. |
| `"autoErrorDetectionEnabled"` | `true` (default): a failed command shows a warning in the status bar. |
| `"autoFixEnabled"` | `false` (default): the agent is asked about a failure only when you press Ctrl+Alt+. or click the warning. `true`: it is asked about every failed command by itself. |
| `"agentSessionManagement"` | `false` (default). `true` lets the helper install its hooks into the agents' own configuration (`~/.claude`, `~/.codex`, `~/.gemini`) to track their sessions. |

Failures are noticed through shell integration (below), so this works in bash and zsh, and in fish
and nushell, which emit the marks themselves. Checked so far, with one prompt each on a private
test display: Gemini CLI 0.68, Claude and Codex through their adapters, and Grok CLI 1.0.92.
With Claude and with Gemini the whole loop was run, down to the suggested command running in the
shell.

The agent's session starts in the folder the tab's terminal pane is in when the agent pane is first
opened. With Gemini that folder matters: Gemini CLI uses the "run this command" card only in a
folder it trusts (`~/.gemini/trustedFolders.json`; Gemini asks about a folder when it is started
there). Elsewhere it still explains the failure, but says the tool is unavailable and no card
appears; smarterterm says so when the agent pane is opened in such a folder.

![Gemini's suggestion for a mistyped command, ready to run](docs/screenshots/m5-fix-flow-gemini.png)

A task can also go to the agent's own program, in a tab of its own behind the one you are in:
open the command palette and type `?` and the task (`?why does the build fail`). The agent
(`"acpAgent"`, or the first of Claude, Codex, Gemini and Grok that is installed) starts in the
folder your pane is in, with the task as its first prompt; nothing of the pane's contents is
sent along. The tab is named by the task and stays for you to go and look.

![A task typed after a question mark in the command palette](docs/screenshots/palette-task.png)

The right end of the status bar names the tab's agent, its version and model, and, for agents
that report it, how full the model's context is and what the session has cost so far.

![The agent's name, model, context use and cost in the status bar](docs/screenshots/m5-agent-usage.png)

### A model on your own machine

The agent pane can run a model on your own GPU through [Ollama](https://ollama.com), with no
account and nothing sent off the machine:

```json
{ "acpAgent": "ollama", "acpModel": "gemma4:26b" }
```

The model needs to be able to call tools (`ollama show MODEL` lists `tools`). smarterterm's own
small agent, `stlocal`, talks to Ollama (`OLLAMA_HOST`, by default 127.0.0.1:11434) and gives the
model a few plain tools: the agent pane's own (putting a command into the terminal, opening a tab,
asking you a question) and its own for looking around — reading a file, listing a folder,
searching files (`grep -E`), all without asking. To run a command for its output
(`git status`, a build) or to create or change a file, it asks first on the pane's permission card:
`y` allows, `n` refuses, and a command can be allowed for the rest of the session. A command runs
in the session's folder for at most a minute, out of sight of your shell.
With `gemma4:26b` on an RTX 3090 a short answer takes a second or two, a question about the code
that needs a file read or a search a few seconds, and the failed-command loop works as with the
cloud agents: Ctrl+Alt+., the card, Enter, the command runs.
`--num-ctx N`, `--think` and `--read-only` (no commands, no changes to files) can be added through
`"acpAgent": "custom:local"` with `"acpCustomCommand": "stlocal --model gemma4:26b --num-ctx 16384"`.

![Gemma on the local GPU suggesting the fix for a mistyped command](docs/screenshots/local-model-fix.png)

![Gemma asking before it runs git to answer a question about the code](docs/screenshots/local-model-tools.png)

Ctrl+Shift+/ switches the agent pane to a list of the agent's sessions, newest first, with a
search (`/`); Esc goes back to the chat. Enter on a session resumes it in a new tab. A session
that ran in a terminal opens there under the agent's own program (`claude --resume ID`, `codex
resume ID`). A session from an agent pane ("Agent pane session …" in the list, also after a
restart) opens in the new tab's agent pane, which loads it. The list is the agent's own (Claude and
the others that can list their sessions), so it holds every session of that agent on the machine,
not only smarterterm's. The local model's conversations are kept in
`~/.local/state/smarterterm/stlocal/sessions/` and come back the same way.

![A conversation with Gemma resumed after a restart](docs/screenshots/local-model-resume.png)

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
stctl listen --time                     # the same, each with the time it arrived
stctl screenshot -o window.png          # a picture of the window as it is drawn now
```

Events include every shell-integration mark (`vt_sequence` with `osc:133;D;<exit code>` when a
command ends), panes starting and ending, and tabs changing. `stctl
publish` and `stctl send-event` hand an event to everyone listening.

To follow what someone does in a running terminal (to help find a problem, or in a test), listen
and take pictures. `user_action` names each action asked for by key, menu or palette
(`Terminal.OpenNewTab`, with whether it applied), `toast` carries each message the window showed,
and `tab_changed` says which tab is in front. What is typed is not among the events. The picture
is drawn by the terminal itself, so it works on Wayland, where no other program may look at a
window; menus and other popups are not in it, and a window that is hidden (behind another one,
minimised, on another workspace) cannot be pictured until it is in front again. With several smarterterms running, name one with
`SMARTERTERM_SOCKET=$XDG_RUNTIME_DIR/smarterterm/<pid>.sock`.

Inside a pane, `$SMARTERTERM_SOCKET` and `$SMARTERTERM_PANE` tell programs which smarterterm and
which pane they are in. Any program running as you can use the socket, including to type into
your shells, read them and take pictures of the window; finer-grained permissions are planned.

## Shell integration

bash, zsh and fish started from a profile tell the terminal where each prompt starts, where a
command's output starts, how the command ended and which directory the shell is in. smarterterm
loads its script through the shell's own start-up options (`bash --rcfile`, `ZDOTDIR` for zsh, one
more directory on `XDG_DATA_DIRS` for fish), then your own start-up files as usual: nothing in your
home directory is edited. Set `"shellIntegration": false` in a profile to turn it off. nushell
and fish from 4.0 on report these by themselves; the fish script is for older ones, such as the
fish 3.7 of Ubuntu 24.04, which say nothing.

When a command fails, the status bar at the bottom of the window shows a warning with its exit
code, until the next command in that pane starts.

![A failed command shown in the status bar](docs/screenshots/m3-error-indicator.png)

Every command that failed also keeps a thin red bar along the left edge, from its prompt to the
end of its output, for as long as it is in the history. Pointing at the bar shows the exit code.
"Scroll to the previous failed command" and "…next failed command" in the command palette jump
between them; they have no keys of their own, and the settings window's Keys page gives them
some. Turn the bars off with `"markFailedCommands": false` in a profile or in
`profiles.defaults`, or with the switch in the settings window.

A scrollbar runs down the right edge, as in Windows Terminal, with a red tick on its track where
each failed command is, so one far back in the history can be found and clicked to.
`"scrollbarState": "hidden"` leaves the scrollbar out (`"visible"`, the default, and `"always"`
both show it) and `"showMarksOnScrollbar": false` leaves out the ticks; the settings window has a
switch for the scrollbar. The agent pane has none: its program scrolls itself.

As in Windows Terminal, the text keeps 8 pixels clear of the pane's edges, and the bar sits in
that margin. `"padding"` changes it per profile or in `profiles.defaults`: `"0"`, one number for
every side, `"8, 4"` for left and right then top and bottom, or `"left, top, right, bottom"`. The
settings window has a field for it. Panes of a tmux session have none, since tmux places them cell
by cell.

![Two failed commands, marked](docs/screenshots/failed-command-marks.png)

Because the terminal knows where each command's output starts and ends, it can select it:
Ctrl+Shift+O selects what the last command printed, and again the one before it (Ctrl+Shift+L
goes back down); a right click on a command's output offers "Select this command's output". In
`settings.json` the action is `{ "action": "selectOutput", "direction": "prev" }` (or `"next"`).

![The output of one command selected from the right-click menu](docs/screenshots/select-output.png)

A tab whose program sets no title of its own is named by the folder its shell is in, and follows
it as you `cd`, also for a shell on another machine that reports its folder. `stctl capture-pane
--last-prompt --json` says how the command it shows ended (`exit_code`).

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

### Markdown

![A Markdown document shown by stmd](docs/screenshots/m9-stmd-markdown.png)

`stmd` shows a Markdown document in the terminal: headings, lists, quotes, tables with borders and
code blocks laid out for the width of the window, links as clickable hyperlinks (OSC 8), and the
formulas in it (`$…$` in a line, `$$…$$` or a `math` code block on lines of their own) as inline
images, typeset as `stex` does.

```bash
cargo build --release -p stmd        # target/release/stmd
stmd README.md                       # the file, or standard input without one
stmd --width 72 notes.md             # wrap to 72 columns instead of the window's width
stmd --no-images notes.md            # formulas as their TeX source
stmd notes.md > notes.txt            # into a file or a pipe: plain text, wrapped to 80 columns
stmd --color=always notes.md | less -R
```

`--no-color`, or `NO_COLOR` in the environment, keeps bold, underline and links and leaves the
colours out; `--light` picks colours for a light background. A `$` is taken for the start of a
formula only where it cannot be a price: "from $5 to $10", "$5-$6" and "US$5" stay text, and `\$`
is always a dollar sign. Code blocks are shown as written, without syntax highlighting, and a long
line of code is left for the terminal to wrap, so that it can still be copied in one piece.

## tmux

"Attach to tmux" in the command palette (Ctrl+Shift+P) shows a tmux session as tabs and panes of
the window. If tmux has sessions you choose one (or a new one); if it has none, a session named
`smarterterm` is created. In the window each tmux window is a tab, each
tmux pane a pane, laid out and sized as tmux has them. Splitting (Alt+Shift+Plus / Minus) and
closing a pane (Ctrl+Shift+W) are done by tmux, and so is a new tab opened from one of these tabs
(Ctrl+Shift+T): it is a new window of the session. Dragging the divider between two panes asks
tmux to resize them. Windows made or renamed elsewhere appear and are renamed here. A pane that
prints faster than the connection carries (over a slow SSH link, say) is paused by tmux after ten
seconds behind and then shown afresh from its current screen, instead of tmux dropping the
whole session; what it printed in between is skipped. Closing such a tab, or the window, only leaves the session: its programs keep
running in tmux, and attaching again shows them with their history. This is tmux's control mode,
the same mechanism iTerm2 uses.

The other way in is to type `tmux -CC` in a pane, with whatever else you would give tmux
(`tmux -CC new -A -s work`, `tmux -CC attach`), also on another machine: `ssh -t host tmux -CC attach`.
The session opens as tabs as above, and the pane you typed it in says so; Escape in that pane
detaches, and the shell is back once tmux has gone.

![A tmux session as a tab with two panes](docs/screenshots/m8-tmux-tabs.png)

`"tmuxControlMode": false` turns this off: `tmux -CC` is then left alone, as in a terminal that
knows nothing of it (its protocol comes inside an escape sequence, so little or nothing shows).

GNU screen has no such mode: "Attach to screen" in the command palette lists its sessions
(`screen -ls`) and opens the one chosen in a new tab, with `screen -r`, or `screen -x` for one attached
elsewhere, which then shows in both places.

Several tmux sessions can be shown at once, each in tabs of its own: "Attach to tmux" again for another
session (one already shown is only selected), or `tmux -CC` in another pane. Escape in a session's
pane, or closing one of its tabs, leaves that session alone. Limits: no copy mode. Inline images and shell-integration marks pass through tmux
only as far as tmux lets them.

## SSH hosts

Every host named in `~/.ssh/config` is a profile, as in Windows Terminal: "SSH - build" in the
new-tab menu and the command palette runs `ssh build`. A `Host` line gives one profile per name
on it; patterns (`*.example.org`, `web?`) and negations (`!bastion`) give none, and files brought
in with `Include` are read too. The file is only ever read, when smarterterm starts and whenever
its settings are reloaded. An entry of the same name in `profiles.list` adjusts such a profile
(a colour scheme of its own, `"hidden": true`), and
`"disabledProfileSources": ["Windows.Terminal.SSH"]` turns them all off, with the name Windows
Terminal uses for the same switch.

The panes and tabs of a host share one connection. The first one logs in; a split
(Alt+Shift+Plus / Minus) or a new tab (Ctrl+Shift+T) made from a pane on a host opens on that
host at once, with no second login, the way a new tab from a tmux tab is a new tmux window. The
"+" button and a profile named outright (the new-tab menu, Ctrl+Shift+1…) still open what they
say, so a local shell is one click or key away. If the shell on the host reports its folder
(OSC 7, as the shells of most distributions can be set up to), the new pane starts in that
folder: `ssh -t build "cd '/srv/www'; exec \"$SHELL\" -l"`, which bash, zsh, sh, fish and csh
read alike. A folder with a quote, a backslash, an exclamation mark or a line break in its name
is not asked for, and the pane starts in the home directory there.

This is OpenSSH's own connection sharing: `ssh` is run with `-o ControlMaster=auto`, a
`ControlPath` in `$XDG_RUNTIME_DIR/smarterterm/ssh` (a directory only you can enter) and
`-o ControlPersist=30`, so the shared connection is a process of its own that closing the first
pane does not end, and that ends by itself 30 seconds after the last pane on the host has
closed. If your SSH configuration already sets `ControlMaster`, `ControlPath` or `ControlPersist`
where the host can be reached by it (its own `Host` block, a pattern that matches it, `Host *`,
the top of the file, any `Match` block, or `/etc/ssh/ssh_config`), smarterterm adds none of
these options and `ssh` shares, or does not, as you configured it. A host with a `RemoteCommand`
is never given a folder to start in.

A profile of your own is a host too when its `commandline` only opens a shell there: `ssh`,
options and one destination, as in `"commandline": "ssh -p 2222 -i ~/.ssh/box me@box"`. Its
panes share a connection the same way and keep the options you wrote, and so does a generated
profile whose `commandline` you replace with such a line. Anything else runs exactly as written
and a split beside it opens the default profile: a command to run on the host
(`ssh build tmux new -A`), port forwarding (`-L`, `-R`, `-D`, which a second pane could not
repeat), a session without a terminal or a shell (`-N`, `-T`, `-f`, `-W`), options after the
destination. With `-F` (a configuration file of its own) or sharing options of your own (`-M`,
`-S`, `-o ControlPath=…`) the line is repeated for a split without our sharing options.

`stctl split-pane` beside a pane on a host opens on that host as well; with `-p PROFILE` or
`-c COMMAND` it opens what it names.

### Sessions that outlive the connection

A shell at the end of `ssh` ends when the connection does. "Attach to tmux on this host" (command
palette, main menu; `Terminal.AttachTmuxOnHost` for a key of your own) keeps the work on the
host instead: from a pane on a host it runs `tmux -CC new-session -A -s smarterterm` there, over
the host's shared connection, and the session shows as tabs and panes of the window exactly as a
local one does (see [tmux](#tmux)). The programs run in tmux on the host.

The connection itself is a tab only while it logs in (it may ask for a password); once the
session's tabs are there it goes out of view. When the connection is lost, or the lid is
closed, the session's tabs go and the window says so, with an "Attach Again" button; the
command itself, from any pane on the host, does the same. The tabs come back with what they
showed. Asked for while the session is already shown, the command only goes to it. To leave on
purpose, close the session's tabs (the × of a tab, or "Close tab"): the session runs on, and
nothing is said. Ctrl+Shift+W in such a tab closes the pane in tmux, as in any tmux tab.

It needs tmux on the host and nothing of ours. A host whose SSH configuration gives it a
`RemoteCommand` cannot be asked to run tmux this way, and with `"tmuxControlMode": false` the
command is off.

Limits: a profile you write yourself (`"commandline": "ssh build"`) is run as written, without
connection sharing, and a split from it is a local shell. A login shell on the host that reads
neither sh's nor csh's language (nushell, xonsh) cannot run the line above: if it reports its
folder, a split from its pane fails with that shell's error. The shared connection is one TCP
connection, so if it drops, every pane on that host ends together. Only `~/.ssh/config` is read
for hosts (not `/etc/ssh/ssh_config`), and a change to it shows after the next settings reload.

## The Python prompt

A profile that runs `python3` or `ipython3` gets the same treatment as a shell, through
`PYTHONSTARTUP` (your own start-up file still runs first): prompts are marked, so a statement that raises lights the
error indicator and can be handed to the agent, and values that have a picture are shown as one:

- `plt.show()` draws the figures inline (a small matplotlib backend, unless `MPLBACKEND` is set);
- images (Pillow, anything with `_repr_png_`) appear inline;
- sympy expressions, and anything else with `_repr_latex_`, are typeset with `stex`.

![A formula, a plot and an exception at the Python prompt](docs/screenshots/m9-python-prompt.png)

In IPython the same is done through its events and renderers. `"shellIntegration": false` in the
profile turns it off.

## Settings

Ctrl+, opens a settings window for what is changed most often. It writes to the same file, one
value at a time, and leaves the rest of the file, your comments included, exactly as it was.

![The settings window](docs/screenshots/m10-settings-window.png)

Its "Profiles" page has, for every profile, the command line, the starting directory, a colour
scheme, font, font size and cursor of its own, what happens when the program ends, and shell
integration. A profile that
smarterterm found by itself gets an entry in the file's `profiles.list` the first time you change
it. "Add" at the top makes a new profile, which runs your login shell until it is given a command
line, and puts the keyboard in its name. "Duplicate" copies a profile with what the file says
about it (and, for one smarterterm found, its command line). Your own profiles can be renamed
and deleted; the ones smarterterm found would only be found again, so they are hidden instead
(`"hidden": true`) and listed at the top with a "Show" button. The default profile can be neither
deleted nor hidden. The "Keys" page lists every action with its keys (the list can be searched). Choosing one
opens a dialog that takes the next key you press: "Set" makes it the action's key, optionally
keeping its others, "No key" leaves it without one, and "Default" brings back Windows Terminal's.
A key that did something else is said so first and then does this instead. Keys without Ctrl or
Alt are refused, apart from the function keys and Shift with Insert, Home, End and the page keys:
on their own they would no longer reach the terminal. Changes go to the end of `"keybindings"`
in the file as `{ "id": ..., "keys": ... }` entries; what the file said about that key before is
taken out, so a key put back as it was leaves no trace.

![Choosing a key](docs/screenshots/settings-keys.png)

The Colours page shows every colour scheme with a preview and its 20 colours. As in Windows
Terminal, the built-in schemes are not changed: "Duplicate" writes a full copy under a name of
your choice to `"schemes"`, and the copy's colours are then changed with the colour buttons,
taking effect at once. "Delete" takes one of your schemes out of the file, unless a profile still
uses it. "Rename" gives one of your schemes another name, and the profiles that use it (in
`"defaults"` or their own entry, a light or dark side included) follow it. A copy written under a
built-in name stands in for the built-in scheme until deleted or renamed.

![The Colours page](docs/screenshots/settings-colours.png)

![The Profiles page](docs/screenshots/settings-profiles.png)

`~/.config/smarterterm/settings.json` uses Windows Terminal's format (JSON with comments). Without
the file, smarterterm offers a profile for each shell it finds (bash, zsh, fish, nushell, …), for
Python and IPython, for the agent programs it finds (Claude Code, Codex, Gemini CLI, Grok,
GitHub Copilot, OpenCode), and for the hosts of your `~/.ssh/config` (see "SSH hosts"), with your
login shell as the default. A minimal file:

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

With `"firstWindowPreference": "persistedWindowLayout"` a window opens the way the last one was
closed: its tabs and their names, how each is split, and every pane's profile and directory. The
programs themselves start afresh; their output is not kept (that comes with detach and attach).

A single tab can be kept running too: "Keep Running in the Background" in the tab's right-click
menu (or the main menu, or the command palette) marks it, and its tab shows a ↻ icon. Closing that
tab, or a window holding it, then takes it off the screen with its programs still running. It is
listed in the sidebar under "In the background", and one click puts it back, with the same shell
and everything in it. Such tabs live as long as smarterterm does, so its last window asks before
closing while one is kept. "Close Background Tabs" ends them all. Closing a kept tab's last pane
still ends it, as does turning the mark off again.

Experimental: with `"keepSessionsRunning": true` the programs themselves survive. Each pane then
runs under a small session host (`sthost`), closing the window only lets go of it, and the next
window is attached to the same programs, with what they printed in the meantime. Closing a pane
or its tab still ends its program; `sthost list` shows what is running and `sthost kill ID` ends
one. Programs no window shows (from a window whose layout was not kept, say) are listed in the
sidebar under "In the background", and one chosen there opens in a new tab. A pane whose session
another window took says so and waits for Enter. SIGTERM, SIGINT or SIGHUP to a host ends its
program and removes its socket. A kept tab whose programs run under session hosts is simply let
go when closed, and shows up among these background sessions. Inline images come back with the text
(up to 32 MiB of them per pane), and a program that leaves the alternate screen after a
re-attach gets its normal screen back without the history from before.

Keys read so far: `defaultProfile`, `firstWindowPreference`, `keepSessionsRunning`, `disabledProfileSources`
(the found profiles to leave out, by where they come from: `Windows.Terminal.SSH`, `smarterterm.shells`,
`smarterterm.interpreters`, `smarterterm.agents`); per profile `name`, `guid`, `commandline`, `startingDirectory`,
`colorScheme`, `font.face`, `font.size`, `cursorShape`, `historySize`, `shellIntegration`, `closeOnExit`, `hidden`;
`schemes`; and
`keybindings` / `actions`, for example `{ "keys": "ctrl+t", "id": "Terminal.OpenNewTab" }`
(`"id": null` frees a key).
Windows Terminal's 16 colour schemes are built in, and Monokai, which is the default. The file is read at
start and again whenever it is saved: open terminals take the new colours, fonts and cursors, and
the keys, profile menu and palette follow. A mistake in it is reported in the window; a file that
does not parse at start means the built-in defaults, and later leaves things as they were.

Programs can put text on the clipboard (OSC 52, as vim and tmux do over SSH) but cannot read it,
and can send notifications (OSC 9, OSC 777): shown in the window while you are using it, on the
desktop when it is in the background, with the tab marked until you return to it. The bell marks the tab too.

A program can also say what it is doing with the Program Status Protocol (OSC 7501:
`printf '\033]7501;state=working\a'`, then `state=blocked:kind=question`, `state=done` or
`state=error`), over SSH too. The sidebar shows it as Working, Waiting for input, Completed or
Failed, and a tab you are not looking at is marked when its program stops to wait or finishes.

Mouse in a terminal:

- Drag selects; double click selects a word, path or URL; triple click a line. Selecting also fills
  the primary selection, and middle click pastes it.
- The wheel scrolls the history.
- Ctrl+click opens a link: a hyperlink a program printed (they are underlined) or a web or file
  address in the text.
- The right button opens a menu: copy, paste, split, close, the agent pane, the command palette.
- Files dragged onto a terminal are pasted as their paths, quoted where a shell needs it; dragged
  text is pasted as it is.
- While a program uses the mouse itself (vim, htop, tmux), hold Shift to select text instead.

Planned:

- Windows-Terminal-style tabs, panes, profiles, colour schemes, command palette and `settings.json`
- Agent session management, the sidebar's "agents only" filter and recent sessions
- Modern terminal features: 24-bit colour, full Unicode, inline images (iTerm2, kitty, sixel),
  hyperlinks, shell integration, clipboard and drag and drop
- Session persistence: choosing among tmux sessions and tmux over SSH, a list of background sessions, GNU screen discovery
- Rich output: LaTeX and Markdown rendered inline
- First-class bash, zsh, fish, nushell and Python REPL profiles

Not affiliated with or endorsed by Microsoft.

## Licence

MIT, see [LICENSE](LICENSE).
