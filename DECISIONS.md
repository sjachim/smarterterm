# DECISIONS — smarterterm

Decisions Szymon made or accepted that outlive the current work. Newest first.

- 2026-12-13 — **Open questions of 2026-11-29/30 answered; all but one as defaulted.** Kept: the
  questions before closing several tabs and before a multi-line or large paste are on; smarterterm's
  own defaults for bold, the bell, double-click words and the tab row win over Windows Terminal's;
  a reopened pane comes back in a tab of its own; Ctrl+Tab goes to the next tab at once; a restored
  window's scrollback is written to disk (only with `persistedWindowLayout`); a `tmuxSession` host
  is looked for for a day; Ctrl+wheel changes the font size. Changed: "Search the web" uses
  Google (`https://www.google.com/search?q=%22%s%22`) when the settings name no engine.
  Why: Szymon's answers.

- 2026-11-30 — **A tab dragged out of the window opens where GNOME puts it**, not under the
  pointer. Under Wayland with GNOME 46 a program cannot place its own windows, and Mutter 46 lacks
  xdg-toplevel-drag; a GNOME Shell extension that moves the window was offered and declined.
  Revisit when the baseline's Mutter supports xdg-toplevel-drag (smarterterm would then need its
  own code for it, since GTK does not use it).
  Why: Szymon chose to leave it rather than ask users to enable an extension.

- 2026-11-29 — **Nothing specific to Szymon's own setup goes into what may be shared**: no names
  or addresses of his machines, key files, home paths or his own settings in code, tests,
  scripts, the README or commit messages; the notes (`STATE.md`, `docs/`) speak of "a host", "a
  Raspberry Pi". Such facts live in his knowledge base, outside this repository.
  Why: he may share smarterterm with others.

- 2026-11-27 — **The window looks like Ubuntu's own Terminal by default**, not Windows Terminal: a
  header bar (new tab and profiles at the left, the tab's title, search and a main menu at the
  right), tabs in a row under it that share its width and hide with one tab, rounded corners, an
  opaque window. Windows Terminal's tabs-in-title-bar stays available as `"showTabsInTitlebar": true`.
  Why: Szymon prefers the standard Ubuntu look; the narrow tabs and the far-away "+" of the
  Windows-Terminal layout bothered him.
- 2026-11-27 — **Monokai is the default colour scheme**, not Windows Terminal's black Campbell.
  Why: Szymon did not like the all-black default.
- 2026-11-23 — **MIT licence; no code from incompatible licences** (see CLAUDE.md for the list).
