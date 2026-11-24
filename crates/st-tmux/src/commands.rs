//! The tmux command lines a control-mode client sends, built in one place.
//!
//! Every function returns exactly one command on one line, which is what [`crate::Handle::send`]
//! needs: tmux answers each command, not each line, so a line holding two commands gets two
//! replies. Panes, windows and sessions are always named by id (`%1`, `@2`), never by index or
//! name, so a command cannot land on the wrong one after the user renumbers or renames things.

use std::fmt::Write;

use crate::state::{PANE_FORMAT, WINDOW_FORMAT};
use crate::{PaneId, WindowId};

/// Quote `text` so that tmux reads it as one argument, unchanged.
///
/// Inside single quotes tmux takes every character as it is: no `$VARIABLE`, no `~`, no `;`
/// ending the command, no `#` starting a comment. The two things single quotes cannot hold
/// are a single quote and a line break (a command is one line), so those and the other
/// control characters are written outside the quotes as backslash escapes, which tmux joins
/// to the quoted parts around them: `it's` becomes `'it'\''s'`. A NUL cannot be passed to tmux
/// at all and is dropped.
///
/// Quoting stops tmux's command parser. It does not stop the command itself from expanding
/// `#{...}` formats where it does so, as in the argument of `display-message`.
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    let mut in_quotes = false;
    for ch in text.chars() {
        let escape = match ch {
            '\0' => continue,
            '\'' => Some("\\'".to_owned()),
            c if c.is_ascii_control() => Some(format!("\\{:03o}", u32::from(c))),
            _ => None,
        };
        match escape {
            Some(escape) => {
                if in_quotes {
                    out.push('\'');
                    in_quotes = false;
                }
                out.push_str(&escape);
            }
            None => {
                if !in_quotes {
                    out.push('\'');
                    in_quotes = true;
                }
                out.push(ch);
            }
        }
    }
    if in_quotes {
        out.push('\'');
    }
    if out.is_empty() {
        out.push_str("''");
    }
    out
}

/// Why `line` cannot be sent as a command, if it cannot.
///
/// Three kinds of line would put replies out of step with commands, and tmux gives no way to
/// notice afterwards: a line break (two lines), nothing but blanks or a comment (tmux sends no
/// reply at all, and detaches on a completely empty line), and an unquoted `;` (one reply per
/// command). The check follows tmux's quoting rules closely enough for that; it is not a
/// parser, and a line that passes may still be refused by tmux with an ordinary `%error`.
pub(crate) fn check_single_command(line: &str) -> Result<(), &'static str> {
    enum Quotes {
        None,
        Single,
        Double,
    }
    if line.contains(['\n', '\r']) {
        return Err("it contains a line break");
    }
    let mut quotes = Quotes::None;
    // Inside `{ }` or `#{ }` a semicolon belongs to the block or the format.
    let mut depth = 0usize;
    let mut at_word_start = true;
    let mut has_command = false;
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match quotes {
            Quotes::Single => {
                if ch == '\'' {
                    quotes = Quotes::None;
                }
            }
            Quotes::Double => match ch {
                '\\' => {
                    chars.next();
                }
                '"' => quotes = Quotes::None,
                _ => {}
            },
            Quotes::None => {
                match ch {
                    ' ' | '\t' => {
                        at_word_start = true;
                        continue;
                    }
                    // The rest of the line is a comment.
                    '#' if at_word_start => break,
                    ';' if depth == 0 => return Err("it holds more than one command (an unquoted `;`)"),
                    '\\' => {
                        chars.next();
                    }
                    '\'' => quotes = Quotes::Single,
                    '"' => quotes = Quotes::Double,
                    '{' => depth += 1,
                    '}' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                has_command = true;
            }
        }
        at_word_start = false;
    }
    if !has_command {
        return Err("it is empty or only a comment, which tmux does not answer");
    }
    Ok(())
}

/// How many bytes one `send-keys` command carries. tmux's command parser gives up with "yacc
/// stack overflow" somewhere past 10,000 arguments (measured on 3.6a: 9,990 pass, 12,000 do
/// not); this stays far below and keeps lines short.
const SEND_KEYS_CHUNK: usize = 1024;

/// Type `bytes` into a pane, exactly as given: `send-keys -H` with every byte in hexadecimal.
///
/// This is the one way to pass arbitrary input (control characters, escape sequences, text in
/// any encoding, pastes with line breaks) without tmux reading key names or quoting into it.
/// Long input is split over several commands, to be sent in order; no input gives none.
pub fn send_keys(pane: PaneId, bytes: &[u8]) -> Vec<String> {
    bytes
        .chunks(SEND_KEYS_CHUNK)
        .map(|chunk| {
            let mut command = format!("send-keys -t {pane} -H");
            for byte in chunk {
                let _ = write!(command, " {byte:02x}");
            }
            command
        })
        .collect()
}

/// Where the new pane of a split goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    /// To the right of the pane being split (`split-window -h`).
    Right,
    /// Below it (`split-window -v`).
    Below,
}

/// Split a pane in two. The reply is the id of the new pane (`%5`), which becomes the active
/// one; the new sizes follow in a `%layout-change`.
pub fn split_window(pane: PaneId, split: Split) -> String {
    let flag = match split {
        Split::Right => "-h",
        Split::Below => "-v",
    };
    format!("split-window {flag} -t {pane} -P -F '#{{pane_id}}'")
}

/// Open a window in the attached session. The reply is its id and that of its one pane
/// (`@3 %7`).
pub fn new_window() -> String {
    "new-window -P -F '#{window_id} #{pane_id}'".to_owned()
}

/// Close a pane and end the program in it.
pub fn kill_pane(pane: PaneId) -> String {
    format!("kill-pane -t {pane}")
}

/// Close a window with all its panes.
pub fn kill_window(window: WindowId) -> String {
    format!("kill-window -t {window}")
}

/// Make a pane the active one of its window.
pub fn select_pane(pane: PaneId) -> String {
    format!("select-pane -t {pane}")
}

/// Make a window the current one of its session.
pub fn select_window(window: WindowId) -> String {
    format!("select-window -t {window}")
}

/// Name a window. A name set this way stays; tmux stops renaming the window after the program
/// running in it.
///
/// `rename-window` expands formats in the name, and `#(...)` in a format runs a shell command,
/// so every `#` is doubled here: the name is taken literally, wherever it came from. tmux
/// itself stores names with backslashes doubled and control characters escaped, so those do
/// not read back the way they were given.
pub fn rename_window(window: WindowId, name: &str) -> String {
    format!("rename-window -t {window} -- {}", quote(&name.replace('#', "##")))
}

/// Ask for a pane to be this many cells wide and high. tmux fits the request into the window
/// and moves the neighbours; what came of it is in the `%layout-change` that follows.
pub fn resize_pane(pane: PaneId, cols: u32, rows: u32) -> String {
    format!("resize-pane -t {pane} -x {cols} -y {rows}")
}

/// Ask for a pane to be this many cells wide, its height left alone: what moving the divider at
/// its right edge means. tmux moves that edge (the left one for the last pane of a row).
pub fn resize_pane_width(pane: PaneId, cols: u32) -> String {
    format!("resize-pane -t {pane} -x {cols}")
}

/// Ask for a pane to be this many cells high, its width left alone.
pub fn resize_pane_height(pane: PaneId, rows: u32) -> String {
    format!("resize-pane -t {pane} -y {rows}")
}

/// Tell tmux how many cells this client has room for (`refresh-client -C`).
///
/// A control-mode client has no size until it says so, and does not take part in sizing
/// windows before that. Afterwards it counts like any other client: with tmux's default
/// `window-size latest`, windows take the size of whichever client was used last.
pub fn client_size(cols: u32, rows: u32) -> String {
    format!("refresh-client -C {cols}x{rows}")
}

/// Give one window a size of its own for this client, or with `None` take it back so that the
/// window follows [`client_size`] again. For a terminal that shows the windows of a session
/// in places of different sizes, such as a tab torn off into its own window.
pub fn window_size(window: WindowId, size: Option<(u32, u32)>) -> String {
    match size {
        Some((cols, rows)) => format!("refresh-client -C {window}:{cols}x{rows}"),
        None => format!("refresh-client -C {window}:"),
    }
}

/// Which part of a pane [`capture_pane`] fetches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capture {
    /// What the pane shows now.
    Screen,
    /// Up to this many lines that have scrolled off the top, oldest first. When the pane has no
    /// history at all tmux returns the first line of the screen instead (3.6a), so check
    /// `#{history_size}` before believing the reply; [`crate::PaneState`] does.
    History(u32),
    /// The screen a full-screen program covered when it switched to the alternate screen. When
    /// the pane is not on the alternate screen the reply is a single empty line.
    SavedScreen,
}

/// Fetch the text of a pane, colours and attributes included (`capture-pane -p -e -J`).
///
/// The reply has one line per line of text, with escape sequences for colours. `-J` joins
/// rows that the pane wrapped back into one line and keeps trailing spaces, so that feeding
/// the lines to an emulator of the same width wraps them again the same way, and spaces that
/// only carry a background colour are not lost.
pub fn capture_pane(pane: PaneId, what: Capture) -> String {
    match what {
        Capture::Screen => format!("capture-pane -p -e -J -t {pane}"),
        Capture::History(lines) => format!("capture-pane -p -e -J -t {pane} -S -{lines} -E -1"),
        Capture::SavedScreen => format!("capture-pane -p -e -J -a -q -t {pane}"),
    }
}

/// List the windows of the attached session, in the form [`crate::parse_windows`] reads.
pub fn list_windows() -> String {
    format!("list-windows -F {}", quote(WINDOW_FORMAT))
}

/// List the panes of all windows of the attached session, in the form [`crate::parse_panes`]
/// reads.
pub fn list_panes() -> String {
    format!("list-panes -s -F {}", quote(PANE_FORMAT))
}

/// Turn flow control on or off (`refresh-client -f pause-after`).
///
/// With `Some(seconds)`, a pane whose output this client has not taken for that long is paused
/// instead of the client being thrown out: tmux sends `%pause`, drops what it had buffered for
/// the pane, and sends nothing more for it until [`continue_pane`]. Output then arrives as
/// `%extended-output`.
pub fn pause_after(seconds: Option<u32>) -> String {
    match seconds {
        Some(seconds) => format!("refresh-client -f pause-after={seconds}"),
        None => "refresh-client -f '!pause-after'".to_owned(),
    }
}

/// Resume a paused pane. What it printed while paused is not sent again: fetch its screen
/// anew (see [`crate::Session::pane_state`]). tmux 3.6a answers with a line `%continue %N`
/// inside the reply rather than as a notification.
pub fn continue_pane(pane: PaneId) -> String {
    format!("refresh-client -A '{pane}:continue'")
}

/// Leave the session running and end this client. tmux replies, sends `%exit` and closes.
pub fn detach() -> String {
    "detach-client".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_wrapped_in_single_quotes() {
        assert_eq!(quote("editor"), "'editor'");
        assert_eq!(quote("two words; $HOME ~ #{pane_id} \"x\" \\n"), "'two words; $HOME ~ #{pane_id} \"x\" \\n'");
        assert_eq!(quote("za\u{17c}\u{f3}\u{142}\u{107}"), "'za\u{17c}\u{f3}\u{142}\u{107}'");
        assert_eq!(quote(""), "''");
    }

    #[test]
    fn quotes_and_control_characters_go_outside_the_quotes() {
        assert_eq!(quote("it's"), "'it'\\''s'");
        assert_eq!(quote("'"), "\\'");
        assert_eq!(quote("a\nb\tc"), "'a'\\012'b'\\011'c'");
        assert_eq!(quote("\x1b[0m\x7f"), "\\033'[0m'\\177");
        assert_eq!(quote("a\0b"), "'ab'");
    }

    #[test]
    fn every_quoted_text_is_one_command_word() {
        for text in ["", "a;b", "a ; b", "# no comment", "'", "a\nb", "{", "}", "\\", "\"", "x\ry"] {
            let line = format!("rename-window {}", quote(text));
            assert_eq!(check_single_command(&line), Ok(()), "{line}");
        }
    }

    #[test]
    fn single_commands_pass() {
        for line in [
            "list-windows",
            "  list-windows  ",
            "display-message -p 'a;b'",
            "display-message -p \"a;b # c\"",
            "display-message -p a\\;b",
            "display-message -p \"quote \\\" ; still inside\"",
            "list-windows -F '#{window_id};#{window_name}'",
            "bind-key x { split-window ; select-layout tiled }",
            "display-message -p a#b",
            // A comment after the command hides the semicolon from tmux as well.
            "list-windows # then ; nothing",
            "send-keys -t %1 -H 3b",
        ] {
            assert_eq!(check_single_command(line), Ok(()), "{line}");
        }
    }

    #[test]
    fn lines_tmux_would_answer_more_or_less_than_once_are_refused() {
        for line in [
            "",
            "   ",
            "\t",
            "# only a comment",
            "  # indented comment",
            "list-windows\n",
            "list-windows\nlist-panes",
            "list-windows\r",
            "list-windows ; list-panes",
            "list-windows;list-panes",
            "list-windows ;",
            ";",
            "display-message -p 'a' ; display-message -p \"b\"",
        ] {
            assert!(check_single_command(line).is_err(), "{line:?}");
        }
    }

    #[test]
    fn bytes_are_typed_as_hexadecimal() {
        assert_eq!(send_keys(PaneId(3), b"ls\r"), ["send-keys -t %3 -H 6c 73 0d"]);
        assert_eq!(send_keys(PaneId(3), &[0x00, 0x1b, 0xc5, 0xbc, 0xff]), ["send-keys -t %3 -H 00 1b c5 bc ff"]);
        assert_eq!(send_keys(PaneId(3), b""), Vec::<String>::new());
    }

    #[test]
    fn long_input_is_split_into_commands_tmux_can_parse() {
        let paste = vec![b'x'; 2500];
        let commands = send_keys(PaneId(0), &paste);
        assert_eq!(commands.len(), 3);
        let typed: usize = commands.iter().map(|c| c.matches(" 78").count()).sum();
        assert_eq!(typed, 2500);
        assert!(commands.iter().all(|c| c.split(' ').count() <= 1024 + 4 && check_single_command(c).is_ok()));
    }

    #[test]
    fn commands_name_their_target_by_id() {
        assert_eq!(split_window(PaneId(2), Split::Right), "split-window -h -t %2 -P -F '#{pane_id}'");
        assert_eq!(split_window(PaneId(2), Split::Below), "split-window -v -t %2 -P -F '#{pane_id}'");
        assert_eq!(new_window(), "new-window -P -F '#{window_id} #{pane_id}'");
        assert_eq!(kill_pane(PaneId(4)), "kill-pane -t %4");
        assert_eq!(kill_window(WindowId(1)), "kill-window -t @1");
        assert_eq!(select_pane(PaneId(4)), "select-pane -t %4");
        assert_eq!(select_window(WindowId(1)), "select-window -t @1");
        assert_eq!(rename_window(WindowId(1), "-n it's"), "rename-window -t @1 -- '-n it'\\''s'");
        // Formats in a name would be expanded, and `#(...)` runs a program.
        assert_eq!(
            rename_window(WindowId(1), "#(reboot) #{pane_id}"),
            "rename-window -t @1 -- '##(reboot) ##{pane_id}'"
        );
        assert_eq!(resize_pane(PaneId(4), 80, 24), "resize-pane -t %4 -x 80 -y 24");
        assert_eq!(resize_pane_width(PaneId(4), 33), "resize-pane -t %4 -x 33");
        assert_eq!(resize_pane_height(PaneId(4), 7), "resize-pane -t %4 -y 7");
        assert_eq!(client_size(120, 40), "refresh-client -C 120x40");
        assert_eq!(window_size(WindowId(1), Some((60, 15))), "refresh-client -C @1:60x15");
        assert_eq!(window_size(WindowId(1), None), "refresh-client -C @1:");
        assert_eq!(capture_pane(PaneId(4), Capture::Screen), "capture-pane -p -e -J -t %4");
        assert_eq!(capture_pane(PaneId(4), Capture::History(500)), "capture-pane -p -e -J -t %4 -S -500 -E -1");
        assert_eq!(capture_pane(PaneId(4), Capture::SavedScreen), "capture-pane -p -e -J -a -q -t %4");
        assert_eq!(pause_after(Some(5)), "refresh-client -f pause-after=5");
        assert_eq!(pause_after(None), "refresh-client -f '!pause-after'");
        assert_eq!(continue_pane(PaneId(4)), "refresh-client -A '%4:continue'");
        assert_eq!(detach(), "detach-client");
    }

    #[test]
    fn every_built_command_is_a_single_command() {
        let mut all = vec![
            split_window(PaneId(2), Split::Right),
            new_window(),
            kill_pane(PaneId(4)),
            kill_window(WindowId(1)),
            select_pane(PaneId(4)),
            select_window(WindowId(1)),
            rename_window(WindowId(1), "a; b\n# c"),
            resize_pane(PaneId(4), 80, 24),
            client_size(120, 40),
            window_size(WindowId(1), Some((60, 15))),
            window_size(WindowId(1), None),
            capture_pane(PaneId(4), Capture::Screen),
            capture_pane(PaneId(4), Capture::History(10)),
            capture_pane(PaneId(4), Capture::SavedScreen),
            list_windows(),
            list_panes(),
            pause_after(Some(1)),
            pause_after(None),
            continue_pane(PaneId(4)),
            detach(),
        ];
        all.extend(send_keys(PaneId(1), b";#\n'"));
        all.extend(crate::PaneState::commands(PaneId(1), 100));
        for command in all {
            assert_eq!(check_single_command(&command), Ok(()), "{command}");
        }
    }
}
