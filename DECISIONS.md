# DECISIONS — smarterterm

Decisions Szymon made or accepted that outlive the current work. Newest first.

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
