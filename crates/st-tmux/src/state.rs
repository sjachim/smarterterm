//! The state of a session as tmux reports it when asked: its windows, and for each pane where
//! the cursor is, which modes are on and what the screen holds.
//!
//! Notifications only say what changes from now on. A client that has just attached sees
//! nothing of what is already there, so it asks: `list-windows` for the windows and their
//! layouts, then per pane a line of facts and the text of the screen. [`PaneState::replay`]
//! turns the answers into bytes for a fresh terminal emulator, after which the pane's
//! `%output` can be fed to it as it comes.

use crate::commands::{self, Capture, quote};
use crate::protocol::Block;
use crate::{Error, Layout, PaneId, SessionId, WindowId};

/// What `list-windows` is asked to print. The name comes last because it may contain spaces.
pub(crate) const WINDOW_FORMAT: &str = "#{window_id} #{window_index} #{window_active} #{pane_id} \
#{window_zoomed_flag} #{window_layout} #{window_visible_layout} #{window_name}";

/// What tmux is asked to print about a pane; the title comes last for the same reason.
pub(crate) const PANE_FORMAT: &str = "#{pane_id} #{window_id} #{pane_active} #{pane_width} #{pane_height} \
#{cursor_x} #{cursor_y} #{history_size} #{alternate_on} #{alternate_saved_x} #{alternate_saved_y} \
#{cursor_flag} #{keypad_cursor_flag} #{keypad_flag} #{mouse_standard_flag} #{mouse_button_flag} \
#{mouse_all_flag} #{mouse_sgr_flag} #{mouse_utf8_flag} #{pane_title}";

pub(crate) const SESSION_FORMAT: &str = "#{session_id} #{session_name}";

/// One window of the attached session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: WindowId,
    /// The number tmux shows in its status line. Unlike the id it can change (`move-window`).
    pub index: u32,
    /// Whether this is the session's current window.
    pub active: bool,
    /// The window's active pane.
    pub active_pane: PaneId,
    /// Whether one pane is zoomed to fill the window.
    pub zoomed: bool,
    /// How the panes are arranged.
    pub layout: Layout,
    /// What is on show: the same as `layout` unless a pane is zoomed, then that pane alone.
    pub visible_layout: Layout,
    pub name: String,
}

impl WindowInfo {
    /// Read one line printed with the format of [`commands::list_windows`].
    pub fn parse(line: &str) -> Option<WindowInfo> {
        let mut fields = line.splitn(8, ' ');
        Some(WindowInfo {
            id: fields.next()?.parse().ok()?,
            index: fields.next()?.parse().ok()?,
            active: flag(fields.next()?)?,
            active_pane: fields.next()?.parse().ok()?,
            zoomed: flag(fields.next()?)?,
            layout: Layout::parse(fields.next()?).ok()?,
            visible_layout: Layout::parse(fields.next()?).ok()?,
            name: fields.next()?.to_owned(),
        })
    }
}

/// Terminal modes a program has switched on in a pane.
///
/// They matter for input more than for display: a terminal that does not know the program
/// asked for application cursor keys sends it the wrong bytes for the arrow keys, and one that
/// does not know about mouse reporting keeps the clicks to itself. tmux 3.6a has no format for
/// bracketed paste, so that one cannot be asked for; shells switch it on again at every prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneModes {
    /// DECTCEM, `CSI ? 25 h`. On unless the program hid the cursor.
    pub cursor_visible: bool,
    /// DECCKM, `CSI ? 1 h`: arrow keys send `ESC O A` instead of `ESC [ A`.
    pub application_cursor_keys: bool,
    /// DECKPAM, `ESC =`.
    pub application_keypad: bool,
    /// `CSI ? 1000 h`: clicks are reported.
    pub mouse_standard: bool,
    /// `CSI ? 1002 h`: clicks and drags.
    pub mouse_button: bool,
    /// `CSI ? 1003 h`: every movement.
    pub mouse_all: bool,
    /// `CSI ? 1006 h`: reports in the SGR form, which has no limit on coordinates.
    pub mouse_sgr: bool,
    /// `CSI ? 1005 h`: the older UTF-8 form.
    pub mouse_utf8: bool,
}

impl Default for PaneModes {
    /// A terminal's state before any program has touched it.
    fn default() -> Self {
        PaneModes {
            cursor_visible: true,
            application_cursor_keys: false,
            application_keypad: false,
            mouse_standard: false,
            mouse_button: false,
            mouse_all: false,
            mouse_sgr: false,
            mouse_utf8: false,
        }
    }
}

/// Facts about one pane, without its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneInfo {
    pub id: PaneId,
    pub window: WindowId,
    /// Whether this is its window's active pane.
    pub active: bool,
    /// Size in character cells.
    pub cols: u32,
    pub rows: u32,
    /// Cursor position on the screen, counted from 0.
    pub cursor_x: u32,
    pub cursor_y: u32,
    /// How many lines have scrolled off the top and are kept by tmux.
    pub history_size: u32,
    /// Whether a full-screen program has switched the pane to the alternate screen.
    pub alternate_screen: bool,
    /// Where the cursor was on the normal screen when the program left it; `None` when the pane
    /// is not on the alternate screen.
    pub saved_cursor: Option<(u32, u32)>,
    pub modes: PaneModes,
    /// The title the program set with OSC 0 or 2; tmux starts it off as the host name.
    pub title: String,
}

impl PaneInfo {
    /// Read one line printed with the format of [`commands::list_panes`].
    pub fn parse(line: &str) -> Option<PaneInfo> {
        let mut fields = line.splitn(20, ' ');
        let id = fields.next()?.parse().ok()?;
        let window = fields.next()?.parse().ok()?;
        let active = flag(fields.next()?)?;
        let cols = fields.next()?.parse().ok()?;
        let rows = fields.next()?.parse().ok()?;
        let cursor_x = fields.next()?.parse().ok()?;
        let cursor_y = fields.next()?.parse().ok()?;
        let history_size = fields.next()?.parse().ok()?;
        let alternate_screen = flag(fields.next()?)?;
        // Off the alternate screen tmux prints 4294967295 for both, its "no value".
        let saved_x: Option<u32> = fields.next()?.parse().ok();
        let saved_y: Option<u32> = fields.next()?.parse().ok();
        let saved_cursor = match (alternate_screen, saved_x, saved_y) {
            (true, Some(x), Some(y)) => Some((x, y)),
            _ => None,
        };
        let modes = PaneModes {
            cursor_visible: flag(fields.next()?)?,
            application_cursor_keys: flag(fields.next()?)?,
            application_keypad: flag(fields.next()?)?,
            mouse_standard: flag(fields.next()?)?,
            mouse_button: flag(fields.next()?)?,
            mouse_all: flag(fields.next()?)?,
            mouse_sgr: flag(fields.next()?)?,
            mouse_utf8: flag(fields.next()?)?,
        };
        let title = fields.next()?.to_owned();
        Some(PaneInfo {
            id,
            window,
            active,
            cols,
            rows,
            cursor_x,
            cursor_y,
            history_size,
            alternate_screen,
            saved_cursor,
            modes,
            title,
        })
    }
}

/// tmux prints flags as 1 or 0. One this version does not know prints as nothing, read as off.
fn flag(field: &str) -> Option<bool> {
    match field {
        "1" => Some(true),
        "0" | "" => Some(false),
        _ => None,
    }
}

fn lines_of<T>(reply: &Block, what: &str, parse: impl Fn(&str) -> Option<T>) -> Result<Vec<T>, Error> {
    reply
        .lines
        .iter()
        .map(|line| {
            let line = String::from_utf8_lossy(line);
            parse(&line).ok_or_else(|| Error::UnexpectedReply(format!("not a {what} line: {line}")))
        })
        .collect()
}

/// Read the reply to [`commands::list_windows`].
pub fn parse_windows(reply: &Block) -> Result<Vec<WindowInfo>, Error> {
    lines_of(reply, "window", WindowInfo::parse)
}

/// Read the reply to [`commands::list_panes`].
pub fn parse_panes(reply: &Block) -> Result<Vec<PaneInfo>, Error> {
    lines_of(reply, "pane", PaneInfo::parse)
}

pub(crate) fn session_command() -> String {
    format!("display-message -p {}", quote(SESSION_FORMAT))
}

pub(crate) fn parse_session(reply: &Block) -> Result<(SessionId, String), Error> {
    let text = reply.text();
    text.split_once(' ')
        .and_then(|(id, name)| Some((id.parse().ok()?, name.to_owned())))
        .ok_or_else(|| Error::UnexpectedReply(format!("not a session line: {text}")))
}

/// A pane as it is at one moment: the facts and the text.
///
/// The text is kept as tmux printed it, one entry per line of `capture-pane -p -e -J` output:
/// bytes with escape sequences for colours and attributes, rows that the pane had wrapped
/// joined back into one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneState {
    pub info: PaneInfo,
    /// Lines that have scrolled off the top, oldest first, as many as were asked for.
    pub history: Vec<Vec<u8>>,
    /// What the pane shows now. On the alternate screen, that screen.
    pub screen: Vec<Vec<u8>>,
    /// The normal screen underneath, when the pane is on the alternate screen.
    pub saved_screen: Option<Vec<Vec<u8>>>,
}

impl PaneState {
    /// The commands that fetch a pane's state, to be sent together and in this order.
    ///
    /// Sent in one write (see [`crate::Handle::send_all`]) they are in practice run by tmux back
    /// to back, so that the cursor position belongs to the text that was captured. The screen
    /// is fetched last: every `%output` of the pane that arrives before that reply is already
    /// part of the captured text, and everything after it is not.
    pub fn commands(pane: PaneId, history_lines: u32) -> Vec<String> {
        let mut all = vec![format!("display-message -p -t {pane} {}", quote(PANE_FORMAT))];
        if history_lines > 0 {
            all.push(commands::capture_pane(pane, Capture::History(history_lines)));
        }
        all.push(commands::capture_pane(pane, Capture::SavedScreen));
        all.push(commands::capture_pane(pane, Capture::Screen));
        all
    }

    /// Put together the replies to [`PaneState::commands`], called with the same arguments.
    pub fn from_replies(pane: PaneId, history_lines: u32, replies: &[Block]) -> Result<PaneState, Error> {
        let sent = Self::commands(pane, history_lines);
        if replies.len() != sent.len() {
            return Err(Error::UnexpectedReply(format!("{} replies to {} commands", replies.len(), sent.len())));
        }
        for (command, reply) in sent.iter().zip(replies) {
            if !reply.ok {
                return Err(Error::Command { command: command.clone(), message: reply.text() });
            }
        }
        let info_line = replies[0].text();
        let info = PaneInfo::parse(&info_line)
            .ok_or_else(|| Error::UnexpectedReply(format!("not a pane line: {info_line}")))?;
        // Asked for history where there is none, tmux 3.6a answers with the top row of the
        // screen. That row is in the screen capture already.
        let history = match replies.len() {
            4 if info.history_size > 0 => replies[1].lines.clone(),
            _ => Vec::new(),
        };
        let saved_screen = info.alternate_screen.then(|| replies[replies.len() - 2].lines.clone());
        let screen = replies[replies.len() - 1].lines.clone();
        Ok(PaneState { info, history, screen, saved_screen })
    }

    /// Bytes that bring a new terminal emulator of this pane's size (`info.cols` by
    /// `info.rows`) to the state the pane is in.
    ///
    /// Feed them to the emulator before any of the pane's `%output`. They write the history and
    /// the screen, switch to the alternate screen and write that one if the pane is on it, put
    /// the cursor where it is, and switch on the modes in [`PaneModes`]. Lines the pane had
    /// wrapped are written whole and wrap again in the emulator, so they still reflow when the
    /// pane is resized.
    ///
    /// Not restored, because tmux does not report them or because they are rare: bracketed
    /// paste, scroll regions, insert and origin mode, tab stops, and the colours and attributes
    /// in force for the next character (they are reset).
    pub fn replay(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for line in &self.history {
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
        }
        // No line break after the last row: it would scroll the top row away.
        write_rows(&mut out, self.saved_screen.as_ref().unwrap_or(&self.screen));
        if self.saved_screen.is_some() {
            if let Some((x, y)) = self.info.saved_cursor {
                move_cursor(&mut out, x, y);
            }
            // Saves that cursor, switches to the alternate screen and clears it.
            out.extend_from_slice(b"\x1b[?1049h\x1b[H");
            write_rows(&mut out, &self.screen);
        }
        move_cursor(&mut out, self.info.cursor_x, self.info.cursor_y);
        let modes = &self.info.modes;
        for (on, sequence) in [
            (modes.application_cursor_keys, &b"\x1b[?1h"[..]),
            (modes.application_keypad, b"\x1b="),
            (modes.mouse_standard, b"\x1b[?1000h"),
            (modes.mouse_button, b"\x1b[?1002h"),
            (modes.mouse_all, b"\x1b[?1003h"),
            (modes.mouse_utf8, b"\x1b[?1005h"),
            (modes.mouse_sgr, b"\x1b[?1006h"),
            (!modes.cursor_visible, b"\x1b[?25l"),
        ] {
            if on {
                out.extend_from_slice(sequence);
            }
        }
        out
    }
}

/// Rows separated by line breaks, then back to plain attributes: tmux carries colours over
/// from one captured line to the next and does not reset them at the end.
fn write_rows(out: &mut Vec<u8>, rows: &[Vec<u8>]) {
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(row);
    }
    out.extend_from_slice(b"\x1b[0m");
}

/// Cursor to a cell counted from 0, as tmux reports it; the escape sequence counts from 1.
fn move_cursor(out: &mut Vec<u8>, x: u32, y: u32) {
    out.extend_from_slice(format!("\x1b[{};{}H", u64::from(y) + 1, u64::from(x) + 1).as_bytes());
}

/// A session as it was found on attaching. See [`crate::Session::snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub session: SessionId,
    pub session_name: String,
    /// The windows in tmux's order (by index).
    pub windows: Vec<WindowInfo>,
    /// Every pane of every window, in the order of the windows and, within a window, of its
    /// layout. A pane that closed while the snapshot was taken is missing here though its
    /// window's layout still names it; a `%layout-change` saying so is on its way.
    pub panes: Vec<PaneState>,
}

impl Snapshot {
    pub fn pane(&self, id: PaneId) -> Option<&PaneState> {
        self.panes.iter().find(|pane| pane.info.id == id)
    }

    pub fn window(&self, id: WindowId) -> Option<&WindowInfo> {
        self.windows.iter().find(|window| window.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LayoutKind;

    fn reply(lines: &[&[u8]]) -> Block {
        Block { time: 1, number: 1, flags: 1, ok: true, lines: lines.iter().map(|l| l.to_vec()).collect() }
    }

    // Lines printed by tmux 3.6a on this machine (2026-11-24) for the formats above: a pane at a
    // shell prompt, a pane whose program went full screen and asked for the mouse, and their
    // window with the second pane zoomed.
    const SHELL_PANE: &str = "%0 @0 1 90 20 2 0 0 0 4294967295 4294967295 1 0 0 0 0 0 0 0 black";
    const FULL_SCREEN_PANE: &str = "%1 @0 1 44 20 20 4 15 1 0 19 0 1 1 1 0 0 1 0 vim: notes about tmux";
    const ZOOMED_WINDOW: &str = "@0 0 1 %1 1 af65,90x20,0,0{45x20,0,0,0,44x20,46,0,1} a29e,90x20,0,0,1 sleep";

    #[test]
    fn a_window_line_is_read_with_both_layouts() {
        let window = WindowInfo::parse(ZOOMED_WINDOW).unwrap();
        assert_eq!((window.id, window.index, window.active, window.active_pane), (WindowId(0), 0, true, PaneId(1)));
        assert!(window.zoomed);
        assert_eq!(window.layout.panes().len(), 2);
        assert_eq!(window.visible_layout.kind, LayoutKind::Pane(PaneId(1)));
        assert_eq!(window.name, "sleep");
        // The name is the rest of the line, spaces and all.
        let renamed = ZOOMED_WINDOW.replace("sleep", "my  own window");
        assert_eq!(WindowInfo::parse(&renamed).unwrap().name, "my  own window");
    }

    #[test]
    fn a_list_of_windows() {
        let block = reply(&[
            b"@0 0 0 %0 0 a29d,90x20,0,0,0 a29d,90x20,0,0,0 sleep",
            b"@3 1 1 %5 0 a2a2,90x20,0,0,5 a2a2,90x20,0,0,5 ",
        ]);
        let windows = parse_windows(&block).unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!((windows[1].id, windows[1].index, windows[1].active_pane), (WindowId(3), 1, PaneId(5)));
        assert_eq!(windows[1].name, "", "a window may have an empty name");
        assert_eq!(parse_windows(&reply(&[])).unwrap(), []);
    }

    #[test]
    fn a_window_line_that_does_not_fit_is_an_error_naming_the_line() {
        let error =
            parse_windows(&reply(&[b"@0 0 1 %0 0 a29d,90x21,0,0,0 a29d,90x20,0,0,0 damaged layout"])).unwrap_err();
        assert!(matches!(&error, Error::UnexpectedReply(what) if what.contains("damaged layout")), "{error}");
        assert!(WindowInfo::parse("0: sh* (1 panes) [100x30]").is_none());
        assert!(WindowInfo::parse("").is_none());
    }

    #[test]
    fn a_pane_at_a_shell_prompt() {
        assert_eq!(
            PaneInfo::parse(SHELL_PANE),
            Some(PaneInfo {
                id: PaneId(0),
                window: WindowId(0),
                active: true,
                cols: 90,
                rows: 20,
                cursor_x: 2,
                cursor_y: 0,
                history_size: 0,
                alternate_screen: false,
                saved_cursor: None,
                modes: PaneModes::default(),
                title: "black".into(),
            })
        );
    }

    #[test]
    fn a_pane_running_a_full_screen_program() {
        let pane = PaneInfo::parse(FULL_SCREEN_PANE).unwrap();
        assert!(pane.alternate_screen);
        assert_eq!(pane.saved_cursor, Some((0, 19)));
        assert_eq!((pane.cursor_x, pane.cursor_y, pane.history_size), (20, 4, 15));
        assert_eq!(
            pane.modes,
            PaneModes {
                cursor_visible: false,
                application_cursor_keys: true,
                application_keypad: true,
                mouse_standard: true,
                mouse_button: false,
                mouse_all: false,
                mouse_sgr: true,
                mouse_utf8: false,
            }
        );
        assert_eq!(pane.title, "vim: notes about tmux");
    }

    #[test]
    fn pane_lines_from_list_panes() {
        let panes = parse_panes(&reply(&[SHELL_PANE.as_bytes(), FULL_SCREEN_PANE.as_bytes()])).unwrap();
        assert_eq!(panes.iter().map(|p| p.id).collect::<Vec<_>>(), [PaneId(0), PaneId(1)]);
        assert!(matches!(parse_panes(&reply(&[b"%0 @0 1 90"])), Err(Error::UnexpectedReply(_))));
    }

    fn state(history_lines: u32, replies: &[Block]) -> Result<PaneState, Error> {
        PaneState::from_replies(PaneId(0), history_lines, replies)
    }

    #[test]
    fn the_state_commands_end_with_the_screen() {
        let with_history = PaneState::commands(PaneId(7), 2000);
        assert_eq!(with_history.len(), 4);
        assert!(with_history[0].starts_with("display-message -p -t %7 '#{pane_id} "));
        assert_eq!(with_history[1], "capture-pane -p -e -J -t %7 -S -2000 -E -1");
        assert_eq!(with_history[2], "capture-pane -p -e -J -a -q -t %7");
        assert_eq!(with_history[3], "capture-pane -p -e -J -t %7");
        let without = [with_history[0].as_str(), with_history[2].as_str(), with_history[3].as_str()];
        assert_eq!(PaneState::commands(PaneId(7), 0), without);
    }

    #[test]
    fn a_shell_pane_replays_as_its_rows_and_cursor() {
        let pane = state(0, &[reply(&[SHELL_PANE.as_bytes()]), reply(&[]), reply(&[b"$ ", b"", b""])]).unwrap();
        assert_eq!(pane.saved_screen, None);
        assert_eq!(pane.replay(), b"$ \r\n\r\n\x1b[0m\x1b[1;3H");
    }

    #[test]
    fn history_goes_in_front_of_the_screen() {
        let info = SHELL_PANE.replace(" 2 0 0 0 ", " 2 0 2 0 ");
        let replies = [reply(&[info.as_bytes()]), reply(&[b"old 1", b"old 2"]), reply(&[]), reply(&[b"$ ", b""])];
        let pane = state(100, &replies).unwrap();
        assert_eq!(pane.history, [b"old 1".to_vec(), b"old 2".to_vec()]);
        assert_eq!(pane.replay(), b"old 1\r\nold 2\r\n$ \r\n\x1b[0m\x1b[1;3H");
    }

    #[test]
    fn the_row_tmux_sends_in_place_of_no_history_is_ignored() {
        let replies = [reply(&[SHELL_PANE.as_bytes()]), reply(&[b"$ "]), reply(&[]), reply(&[b"$ ", b""])];
        let pane = state(100, &replies).unwrap();
        assert_eq!(pane.history, Vec::<Vec<u8>>::new());
        assert_eq!(pane.replay(), b"$ \r\n\x1b[0m\x1b[1;3H");
    }

    #[test]
    fn a_full_screen_program_replays_over_the_screen_it_covered() {
        // Asked without history, so the 15 lines tmux holds are not part of it.
        let replies = [
            reply(&[FULL_SCREEN_PANE.as_bytes()]),
            reply(&[b"$ ls", b"$ vim"]),
            reply(&[b"\x1b[7mnotes\x1b[0m", b"~"]),
        ];
        let pane = state(0, &replies).unwrap();
        assert_eq!(pane.saved_screen, Some(vec![b"$ ls".to_vec(), b"$ vim".to_vec()]));
        let expected: &[u8] =
            b"$ ls\r\n$ vim\x1b[0m\x1b[20;1H\x1b[?1049h\x1b[H\x1b[7mnotes\x1b[0m\r\n~\x1b[0m\x1b[5;21H\
\x1b[?1h\x1b=\x1b[?1000h\x1b[?1006h\x1b[?25l";
        assert_eq!(pane.replay(), expected);
    }

    #[test]
    fn a_failed_command_fails_the_state_and_says_which() {
        let gone = Block { ok: false, ..reply(&[b"can't find pane: %0"]) };
        let error = state(0, &[gone.clone(), gone.clone(), gone]).unwrap_err();
        assert!(
            matches!(&error, Error::Command { command, message }
                if command.starts_with("display-message") && message == "can't find pane: %0"),
            "{error}"
        );
        assert!(matches!(state(0, &[reply(&[])]), Err(Error::UnexpectedReply(_))));
        assert!(matches!(state(0, &[reply(&[b"nonsense"]), reply(&[]), reply(&[])]), Err(Error::UnexpectedReply(_))));
    }

    #[test]
    fn the_session_line() {
        assert_eq!(parse_session(&reply(&[b"$3 my session"])).unwrap(), (SessionId(3), "my session".into()));
        assert!(parse_session(&reply(&[b"nothing"])).is_err());
        assert_eq!(session_command(), "display-message -p '#{session_id} #{session_name}'");
    }
}
