//! What tmux prints in control mode, read back into values.
//!
//! Everything is lines. A line starting with `%` outside a reply is a notification; the lines
//! between `%begin` and the matching `%end` or `%error` are the reply to one command and are
//! kept as they are, even if one of them happens to start with `%`. The text of a pane fetched
//! with `capture-pane` may contain anything, and tmux itself puts `%pause`, `%continue` and
//! `%message` lines inside the reply to the command that caused them.

use std::borrow::Cow;

use crate::{PaneId, SessionId, WindowId};

/// The reply to one command: the lines tmux printed between `%begin` and `%end` or `%error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// When tmux ran the command, in seconds since 1970.
    pub time: u64,
    /// tmux's own number for the command. It only ever grows; nothing here depends on it
    /// beyond pairing `%begin` with its `%end`.
    pub number: u64,
    /// Bit 0 is set when the command was typed into this very client. It is clear for the
    /// block tmux prints on attaching (the outcome of `new-session` or `attach-session` from
    /// its command line) and for commands run by a hook.
    pub flags: u32,
    /// False when the block was closed by `%error`: the command failed and `lines` hold the
    /// reason.
    pub ok: bool,
    /// The lines without their line ends. Bytes, not text: `capture-pane` output carries
    /// whatever the pane holds.
    pub lines: Vec<Vec<u8>>,
}

impl Block {
    /// Whether this is the reply to a command this client sent, as opposed to the block tmux
    /// prints on attaching or one that a hook of the user's caused.
    pub fn is_reply_to_this_client(&self) -> bool {
        self.flags & 1 == 1
    }

    /// The lines as text, joined with `\n`. Bytes that are not UTF-8 become U+FFFD.
    pub fn text(&self) -> String {
        let lines: Vec<Cow<'_, str>> = self.lines.iter().map(|line| String::from_utf8_lossy(line)).collect();
        lines.join("\n")
    }
}

/// Something tmux tells every control-mode client without being asked.
///
/// Names and arguments follow tmux 3.6a. A line that is not understood, because tmux is newer
/// or the arguments are not what was expected, becomes [`Notification::Other`]; the parser
/// never fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notification {
    /// The program in a pane wrote `data` (already decoded from tmux's octal escapes).
    Output {
        pane: PaneId,
        data: Vec<u8>,
    },
    /// The same, in the form tmux uses once `pause-after` is set: `age_ms` is how long tmux
    /// held the bytes before it could send them, the measure of how far behind this client is.
    ExtendedOutput {
        pane: PaneId,
        age_ms: u64,
        data: Vec<u8>,
    },
    /// A window was added to the attached session.
    WindowAdd {
        window: WindowId,
    },
    /// A window of the attached session was closed. tmux 3.6a reports the closing of a window
    /// of the attached session as [`Notification::UnlinkedWindowClose`] instead (by the time it
    /// tells us, the window is no longer part of the session), so both have to be handled.
    WindowClose {
        window: WindowId,
    },
    WindowRenamed {
        window: WindowId,
        name: String,
    },
    /// A window was created in another session of the same server.
    UnlinkedWindowAdd {
        window: WindowId,
    },
    /// A window that is not, or no longer, part of the attached session was closed.
    UnlinkedWindowClose {
        window: WindowId,
    },
    UnlinkedWindowRenamed {
        window: WindowId,
        name: String,
    },
    /// The panes of a window were rearranged or resized, or one of them is gone: a pane that
    /// closes is not announced in any other way. `layout` is the real arrangement and
    /// `visible_layout` what is on show, which differs while a pane is zoomed. Both are layout
    /// strings for [`crate::Layout::parse`]. `flags` are the window's flags as tmux shows them
    /// in its status line: `*` for the current window, `-` for the last one, `Z` when zoomed.
    LayoutChange {
        window: WindowId,
        layout: String,
        visible_layout: String,
        flags: String,
    },
    /// This client is now attached to that session; also sent once on attaching.
    SessionChanged {
        session: SessionId,
        name: String,
    },
    /// A session got a new name. Old tmux versions sent only the name, hence the `Option`.
    SessionRenamed {
        session: Option<SessionId>,
        name: String,
    },
    /// A session was created or destroyed somewhere on the server.
    SessionsChanged,
    /// The current window of a session changed.
    SessionWindowChanged {
        session: SessionId,
        window: WindowId,
    },
    /// The active pane of a window changed.
    WindowPaneChanged {
        window: WindowId,
        pane: PaneId,
    },
    /// A pane entered or left a mode such as copy mode.
    PaneModeChanged {
        pane: PaneId,
    },
    /// tmux stopped sending a pane's output because this client fell too far behind
    /// (`pause-after`). See [`crate::commands::continue_pane`]. A pause or continue that this
    /// client asked for with `refresh-client -A` is not notified this way: tmux 3.6a prints the
    /// line inside the reply to that command.
    Pause {
        pane: PaneId,
    },
    /// A paused pane is being sent again.
    Continue {
        pane: PaneId,
    },
    /// Another client attached to a session or moved to a different one.
    ClientSessionChanged {
        client: String,
        session: SessionId,
        name: String,
    },
    /// Another client detached.
    ClientDetached {
        client: String,
    },
    /// The last line tmux sends: this client is done. A reason is given in some cases, such as
    /// `server exited unexpectedly`.
    Exit {
        reason: Option<String>,
    },
    /// Any other line outside a reply. `name` is the word after `%`, empty when the line did
    /// not start with `%`; `rest` is the remainder of the line. Lines without `%` do occur: tmux
    /// 3.6a prints what `run-shell` and some hooks write that way.
    Other {
        name: String,
        rest: String,
    },
}

/// One complete thing read from tmux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Block(Block),
    Notification(Notification),
}

/// Reads control-mode output a piece at a time.
///
/// Feed it whatever each read returned; lines and replies may be split anywhere. It accepts
/// both ways tmux talks: plain lines (`tmux -C` on pipes) and what `tmux -CC` writes to a
/// terminal, with `\r\n` line ends, `ESC P 1000 p` in front of the first line and `ESC \`
/// after the last.
#[derive(Debug, Default)]
pub struct Parser {
    /// The start of a line whose end has not been read yet.
    partial: Vec<u8>,
    /// The reply being collected, between its `%begin` and its `%end`.
    block: Option<Block>,
}

/// The device control string `tmux -CC` opens its output with, so that a terminal can tell a
/// control-mode client has started.
const DCS_INTRODUCER: &[u8] = b"\x1bP1000p";
/// The string terminator that closes it when the client exits.
const STRING_TERMINATOR: &[u8] = b"\x1b\\";

impl Parser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Take the next bytes and return everything they completed, in order.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Message> {
        let mut out = Vec::new();
        let mut rest = bytes;
        while let Some(end) = rest.iter().position(|&b| b == b'\n') {
            let (head, tail) = rest.split_at(end);
            rest = &tail[1..];
            if self.partial.is_empty() {
                self.line(head, &mut out);
            } else {
                self.partial.extend_from_slice(head);
                let line = std::mem::take(&mut self.partial);
                self.line(&line, &mut out);
            }
        }
        self.partial.extend_from_slice(rest);
        out
    }

    /// Whether a reply has been opened by `%begin` and not closed yet.
    pub fn in_block(&self) -> bool {
        self.block.is_some()
    }

    fn line(&mut self, line: &[u8], out: &mut Vec<Message>) {
        // A terminal in between turns every "\n" into "\r\n". Nothing tmux sends ends in a raw
        // carriage return of its own: in %output it is escaped, and capture-pane prints none.
        let line = line.strip_suffix(b"\r").unwrap_or(line);

        if let Some(block) = &mut self.block {
            let closing =
                guard(line, b"%end").map(|g| (g, true)).or_else(|| guard(line, b"%error").map(|g| (g, false)));
            match closing {
                // The time and number repeat those of %begin. Requiring that keeps a pane whose
                // text contains "%end 1 2 3" from ending the reply that carries it.
                Some(((time, number, _), ok)) if time == block.time && number == block.number => {
                    block.ok = ok;
                    out.push(Message::Block(self.block.take().expect("checked above")));
                }
                _ => block.lines.push(line.to_vec()),
            }
            return;
        }

        let line = line.strip_prefix(STRING_TERMINATOR).unwrap_or(line);
        let line = line.strip_prefix(DCS_INTRODUCER).unwrap_or(line);
        if line.is_empty() {
            return;
        }
        if let Some((time, number, flags)) = guard(line, b"%begin") {
            self.block = Some(Block { time, number, flags, ok: true, lines: Vec::new() });
            return;
        }
        out.push(Message::Notification(Notification::parse(line)));
    }
}

/// The three numbers of a `%begin`, `%end` or `%error` line, if `line` is one.
fn guard(line: &[u8], name: &[u8]) -> Option<(u64, u64, u32)> {
    let rest = line.strip_prefix(name)?.strip_prefix(b" ")?;
    let mut words = rest.split(|&b| b == b' ');
    let time = number(words.next()?)?;
    let command = number(words.next()?)?;
    let flags = number(words.next()?)?;
    if words.next().is_some() {
        return None;
    }
    Some((time, command, flags))
}

fn number<T: std::str::FromStr>(word: &[u8]) -> Option<T> {
    if word.is_empty() || !word.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(word).ok()?.parse().ok()
}

fn id<T: std::str::FromStr>(word: &[u8]) -> Option<T> {
    std::str::from_utf8(word).ok()?.parse().ok()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Split at the first space: the word before it and everything after it.
fn word(bytes: &[u8]) -> (&[u8], &[u8]) {
    match bytes.iter().position(|&b| b == b' ') {
        Some(at) => (&bytes[..at], &bytes[at + 1..]),
        None => (bytes, &[]),
    }
}

impl Notification {
    /// The pane and the bytes, if this is output of a pane in either of its two forms.
    pub fn pane_output(&self) -> Option<(PaneId, &[u8])> {
        match self {
            Notification::Output { pane, data } | Notification::ExtendedOutput { pane, data, .. } => {
                Some((*pane, data))
            }
            _ => None,
        }
    }

    /// Read one line found outside a reply.
    pub fn parse(line: &[u8]) -> Notification {
        Self::known(line).unwrap_or_else(|| match line.strip_prefix(b"%") {
            Some(named) => {
                let (name, rest) = word(named);
                Notification::Other { name: text(name), rest: text(rest) }
            }
            None => Notification::Other { name: String::new(), rest: text(line) },
        })
    }

    /// `None` when the name is not known or the arguments do not fit it.
    fn known(line: &[u8]) -> Option<Notification> {
        let (name, rest) = word(line.strip_prefix(b"%")?);
        let (first, after_first) = word(rest);
        Some(match name {
            b"output" => Notification::Output { pane: id(first)?, data: unescape_output(after_first) },
            b"extended-output" => {
                // "%extended-output %0 1234 : data": more fields may be added before the colon.
                let colon = after_first.windows(3).position(|w| w == b" : ")?;
                let (age, _reserved) = word(&after_first[..colon]);
                Notification::ExtendedOutput {
                    pane: id(first)?,
                    age_ms: number(age)?,
                    data: unescape_output(&after_first[colon + 3..]),
                }
            }
            b"window-add" => Notification::WindowAdd { window: only(first, after_first)? },
            b"window-close" => Notification::WindowClose { window: only(first, after_first)? },
            b"window-renamed" => Notification::WindowRenamed { window: id(first)?, name: text(after_first) },
            b"unlinked-window-add" => Notification::UnlinkedWindowAdd { window: only(first, after_first)? },
            b"unlinked-window-close" => Notification::UnlinkedWindowClose { window: only(first, after_first)? },
            b"unlinked-window-renamed" => {
                Notification::UnlinkedWindowRenamed { window: id(first)?, name: text(after_first) }
            }
            b"layout-change" => {
                let mut words = after_first.split(|&b| b == b' ').filter(|w| !w.is_empty());
                let layout = text(words.next()?);
                // tmux before 2.2 sent the layout alone.
                let visible_layout = words.next().map(text).unwrap_or_else(|| layout.clone());
                let flags = words.next().map(text).unwrap_or_default();
                Notification::LayoutChange { window: id(first)?, layout, visible_layout, flags }
            }
            b"session-changed" => Notification::SessionChanged { session: id(first)?, name: text(after_first) },
            b"session-renamed" => match id(first) {
                Some(session) if !after_first.is_empty() => {
                    Notification::SessionRenamed { session: Some(session), name: text(after_first) }
                }
                _ if !rest.is_empty() => Notification::SessionRenamed { session: None, name: text(rest) },
                _ => return None,
            },
            b"sessions-changed" if rest.is_empty() => Notification::SessionsChanged,
            b"session-window-changed" => {
                Notification::SessionWindowChanged { session: id(first)?, window: id(after_first)? }
            }
            b"window-pane-changed" => Notification::WindowPaneChanged { window: id(first)?, pane: id(after_first)? },
            b"pane-mode-changed" => Notification::PaneModeChanged { pane: only(first, after_first)? },
            b"pause" => Notification::Pause { pane: only(first, after_first)? },
            b"continue" => Notification::Continue { pane: only(first, after_first)? },
            b"client-session-changed" => {
                let (session, name) = word(after_first);
                Notification::ClientSessionChanged { client: text(first), session: id(session)?, name: text(name) }
            }
            b"client-detached" if !first.is_empty() => Notification::ClientDetached { client: text(rest) },
            b"exit" => Notification::Exit { reason: (!rest.is_empty()).then(|| text(rest)) },
            _ => return None,
        })
    }
}

/// An id that must be the only argument.
fn only<T: std::str::FromStr>(first: &[u8], after: &[u8]) -> Option<T> {
    if !after.is_empty() {
        return None;
    }
    id(first)
}

/// Decode the data of an `%output` line.
///
/// tmux writes every byte below 32 and the backslash as a backslash and three octal digits
/// (`\033`, `\015`, `\134`) and everything else as it is, bytes above 127 included. The result
/// is exactly what the program wrote, which need not be UTF-8: a multi-byte character can be
/// cut in two between one `%output` line and the next.
pub fn unescape_output(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut at = 0;
    while at < data.len() {
        if data[at] == b'\\'
            && let Some(&[a, b, c]) = data.get(at + 1..at + 4).and_then(|d| <&[u8; 3]>::try_from(d).ok())
            && (b'0'..=b'3').contains(&a)
            && (b'0'..=b'7').contains(&b)
            && (b'0'..=b'7').contains(&c)
        {
            out.push((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0'));
            at += 4;
        } else {
            // A backslash that does not start an escape is not something tmux sends; keep it
            // rather than lose data.
            out.push(data[at]);
            at += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // What tmux 3.6a printed on this machine (2026-11-24), byte for byte. Each file is one
    // control-mode client from start to exit; docs/research/tmux-control-mode.md says what was
    // typed to produce it.
    const NEW_SESSION: &[u8] = include_bytes!("../tests/fixtures/new-session-split-capture.bin");
    const NOTIFICATIONS: &[u8] = include_bytes!("../tests/fixtures/notifications.bin");
    const SECOND_CLIENT: &[u8] = include_bytes!("../tests/fixtures/second-client.bin");
    const CC_ON_A_PTY: &[u8] = include_bytes!("../tests/fixtures/cc-on-a-pty.bin");

    fn parse(bytes: &[u8]) -> Vec<Message> {
        Parser::new().feed(bytes)
    }

    fn notifications(bytes: &[u8]) -> Vec<Notification> {
        parse(bytes)
            .into_iter()
            .filter_map(|m| match m {
                Message::Notification(n) => Some(n),
                Message::Block(_) => None,
            })
            .collect()
    }

    fn blocks(bytes: &[u8]) -> Vec<Block> {
        parse(bytes)
            .into_iter()
            .filter_map(|m| match m {
                Message::Block(b) => Some(b),
                Message::Notification(_) => None,
            })
            .collect()
    }

    fn output(pane: u32, data: &[u8]) -> Notification {
        Notification::Output { pane: PaneId(pane), data: data.to_vec() }
    }

    #[test]
    fn a_new_session_starts_with_an_unasked_block_and_its_first_notifications() {
        let messages = parse(NEW_SESSION);
        assert_eq!(
            messages[..5],
            [
                Message::Block(Block { time: 1795482548, number: 272, flags: 0, ok: true, lines: vec![] }),
                Message::Notification(Notification::WindowAdd { window: WindowId(0) }),
                Message::Notification(Notification::SessionsChanged),
                Message::Notification(Notification::SessionChanged { session: SessionId(0), name: "exp1".into() }),
                Message::Notification(output(0, b"$ ")),
            ]
        );
        let Message::Block(first) = &messages[0] else { unreachable!() };
        assert!(!first.is_reply_to_this_client(), "nobody typed the command that attached us");
        assert_eq!(messages.last(), Some(&Message::Notification(Notification::Exit { reason: None })));
    }

    #[test]
    fn replies_keep_their_lines_and_say_whether_the_command_failed() {
        let blocks = blocks(NEW_SESSION);
        // list-windows -F '#{window_id} #{window_layout}'
        assert_eq!(blocks[1].text(), "@0 a87d,100x30,0,0,0");
        assert!(blocks[1].ok && blocks[1].is_reply_to_this_client());
        assert_eq!((blocks[1].time, blocks[1].number, blocks[1].flags), (1795482548, 278, 1));
        // "list-windows ; list-panes" on one line: one reply for each command.
        assert!(blocks[2].text().starts_with("0: sh* (1 panes)"));
        assert!(blocks[3].text().starts_with("0: [100x30] [history"));
        // A command tmux does not know.
        assert!(!blocks[4].ok);
        assert_eq!(blocks[4].text(), "parse error: unknown command: nosuchcommand");
        // send-keys says nothing; split-window -P -F '#{pane_id}' names the new pane.
        assert_eq!(blocks[5].lines, Vec::<Vec<u8>>::new());
        assert_eq!(blocks[6].text(), "%1");
    }

    #[test]
    fn a_captured_screen_comes_back_row_by_row_blank_rows_included() {
        let blocks = blocks(NEW_SESSION);
        let capture = &blocks[blocks.len() - 2];
        assert_eq!(capture.lines.len(), 40, "the window was 40 rows high by then");
        assert_eq!(capture.lines[0], b"$ echo hi \\\\ there");
        assert_eq!(capture.lines[1], b"hi \\ there");
        assert_eq!(capture.lines[2], b"$ ");
        assert!(capture.lines[3..].iter().all(|line| line.is_empty()));
    }

    #[test]
    fn output_is_decoded_to_the_bytes_the_program_wrote() {
        let all = notifications(NEW_SESSION);
        // The shell echoing the typed command, then the command's own output and a new prompt.
        assert!(all.contains(&output(0, b"echo hi \\\\ there\r\n")));
        assert!(all.contains(&output(0, b"hi \\ there\r\n$ ")));

        let all = notifications(NOTIFICATIONS);
        // Bytes above 127 arrive as they are: "zażółć" in UTF-8, echoed by the terminal and by cat.
        let word = "za\u{17c}\u{f3}\u{142}\u{107}\r\n";
        assert!(all.contains(&output(0, format!("{word}{word}").as_bytes())));
        // printf "\033[31mred\033[0m\t\\\n": escape, tab and backslash come as octal escapes.
        assert!(all.contains(&output(0, b"\x1b[31mred\x1b[0m\t\\\r\n$ ")));
    }

    #[test]
    fn every_kind_of_notification_tmux_sent_is_recognised() {
        let all = notifications(NOTIFICATIONS);
        for expected in [
            Notification::SessionChanged { session: SessionId(0), name: "exp1".into() },
            Notification::SessionRenamed { session: Some(SessionId(0)), name: "renamed".into() },
            Notification::WindowRenamed { window: WindowId(0), name: "win-one".into() },
            Notification::SessionWindowChanged { session: SessionId(0), window: WindowId(1) },
            Notification::WindowAdd { window: WindowId(1) },
            Notification::UnlinkedWindowAdd { window: WindowId(2) },
            Notification::SessionsChanged,
            Notification::UnlinkedWindowRenamed { window: WindowId(2), name: "unlinked-name".into() },
            Notification::UnlinkedWindowClose { window: WindowId(2) },
            Notification::PaneModeChanged { pane: PaneId(0) },
            Notification::ExtendedOutput { pane: PaneId(0), age_ms: 0, data: b"after-continue\r\n$ ".to_vec() },
            // kill-window on a window of our own session, reported as unlinked.
            Notification::UnlinkedWindowClose { window: WindowId(1) },
            Notification::Exit { reason: None },
        ] {
            assert!(all.contains(&expected), "missing {expected:?}");
        }
        assert!(!all.iter().any(|n| matches!(n, Notification::Other { .. })), "{all:?}");
    }

    #[test]
    fn pausing_by_command_is_reported_inside_the_reply() {
        // "refresh-client -A %0:pause" and ":continue": tmux 3.6a prints %pause and %continue
        // between %begin and %end, where they are indistinguishable from command output.
        let blocks = blocks(NOTIFICATIONS);
        assert!(blocks.iter().any(|b| b.text() == "%pause %0"));
        assert!(blocks.iter().any(|b| b.text() == "%continue %0"));
        assert!(!notifications(NOTIFICATIONS).iter().any(|n| matches!(n, Notification::Pause { .. })));
    }

    #[test]
    fn layout_changes_carry_both_layouts_and_the_zoom_flag() {
        let all = notifications(SECOND_CLIENT);
        let layouts: Vec<_> = all
            .iter()
            .filter_map(|n| match n {
                Notification::LayoutChange { window, layout, visible_layout, flags } => {
                    assert_eq!(*window, WindowId(0));
                    Some((layout.as_str(), visible_layout.as_str(), flags.as_str()))
                }
                _ => None,
            })
            .collect();
        let wide = "f91d,120x40,0,0{60x40,0,0,0,59x40,61,0,1}";
        let narrow = "8205,80x24,0,0{40x24,0,0,0,39x24,41,0,1}";
        assert_eq!(
            layouts,
            [
                (wide, wide, "*"),
                // A second, smaller client attached and typed: the window follows it...
                (narrow, narrow, "*"),
                // ...and comes back when that client leaves.
                (wide, wide, "*"),
                // resize-pane -Z: the real layout stays, one pane fills what is shown.
                (wide, "aafd,120x40,0,0,0", "*Z"),
                (wide, wide, "*"),
            ]
        );
        assert!(all.contains(&Notification::ClientSessionChanged {
            client: "client-2650134".into(),
            session: SessionId(0),
            name: "renamed".into()
        }));
        assert!(all.contains(&Notification::ClientDetached { client: "client-2650134".into() }));
        assert!(all.contains(&Notification::WindowPaneChanged { window: WindowId(0), pane: PaneId(0) }));
    }

    #[test]
    fn the_terminal_form_of_control_mode_reads_the_same() {
        // tmux -CC on a PTY: ESC P 1000 p first, "\r\n" line ends, ESC \ after %exit.
        assert!(CC_ON_A_PTY.starts_with(b"\x1bP1000p%begin") && CC_ON_A_PTY.ends_with(b"%exit\r\n\x1b\\"));
        let messages = parse(CC_ON_A_PTY);
        assert_eq!(messages.len(), 5);
        assert!(matches!(&messages[0], Message::Block(b) if b.flags == 0 && b.lines.is_empty()));
        assert_eq!(
            messages[1],
            Message::Notification(Notification::SessionChanged { session: SessionId(0), name: "renamed".into() })
        );
        assert!(matches!(&messages[2], Message::Block(b) if b.text() == "hi"));
        assert_eq!(messages[4], Message::Notification(Notification::Exit { reason: None }));
    }

    #[test]
    fn the_bytes_can_be_cut_anywhere() {
        for fixture in [NEW_SESSION, NOTIFICATIONS, SECOND_CLIENT, CC_ON_A_PTY] {
            let whole = parse(fixture);
            for size in [1, 2, 3, 7, 64, 1000] {
                let mut parser = Parser::new();
                let pieces: Vec<Message> = fixture.chunks(size).flat_map(|piece| parser.feed(piece)).collect();
                assert_eq!(pieces, whole, "in pieces of {size}");
            }
        }
    }

    #[test]
    fn a_line_is_held_until_its_end_arrives() {
        let mut parser = Parser::new();
        assert_eq!(parser.feed(b"%output %3 abc"), []);
        assert_eq!(parser.feed(b"\\0"), []);
        assert_eq!(parser.feed(b"12"), []);
        assert_eq!(parser.feed(b"\n%begin 1 2 1\nhalf"), [Message::Notification(output(3, b"abc\n"))]);
        assert!(parser.in_block());
        let done = parser.feed(b" line\n%end 1 2 1\n");
        assert_eq!(
            done,
            [Message::Block(Block { time: 1, number: 2, flags: 1, ok: true, lines: vec![b"half line".to_vec()] })]
        );
        assert!(!parser.in_block());
    }

    #[test]
    fn text_that_looks_like_protocol_stays_inside_its_reply() {
        // A pane showing a transcript of control mode, fetched with capture-pane.
        let stream = b"%begin 100 7 1\n%output %1 not real\n%end 100 6 1\n%end 99 7 1\n%error 100 8 1\n\
%begin 5 5 5\n\n%end 100 7 1\n%window-add @4\n";
        let messages = parse(stream);
        let Message::Block(block) = &messages[0] else { panic!("{messages:?}") };
        assert_eq!(block.text(), "%output %1 not real\n%end 100 6 1\n%end 99 7 1\n%error 100 8 1\n%begin 5 5 5\n");
        assert_eq!(messages[1..], [Message::Notification(Notification::WindowAdd { window: WindowId(4) })]);
    }

    #[test]
    fn unknown_or_malformed_lines_are_kept_not_refused() {
        let cases: [(&[u8], &str, &str); 8] = [
            (b"%subscription-changed name $1 @2 3 %4 : value", "subscription-changed", "name $1 @2 3 %4 : value"),
            (b"%paste-buffer-changed buffer0", "paste-buffer-changed", "buffer0"),
            (b"%config-error /dev/null:1: no", "config-error", "/dev/null:1: no"),
            (b"%window-add", "window-add", ""),
            (b"%window-add 4", "window-add", "4"),
            (b"%output @1 data", "output", "@1 data"),
            (b"%begin 1 2", "begin", "1 2"),
            (b"no percent sign", "", "no percent sign"),
        ];
        for (line, name, rest) in cases {
            assert_eq!(Notification::parse(line), Notification::Other { name: name.into(), rest: rest.into() });
        }
        // A stray %end outside a reply is one more unknown line, not a crash.
        assert!(matches!(parse(b"%end 1 2 1\n")[..], [Message::Notification(Notification::Other { .. })]));
    }

    #[test]
    fn notifications_from_other_tmux_versions() {
        // Before 3.x: the new name only.
        assert_eq!(
            Notification::parse(b"%session-renamed my session"),
            Notification::SessionRenamed { session: None, name: "my session".into() }
        );
        // Before 2.2: the layout only.
        assert_eq!(
            Notification::parse(b"%layout-change @1 b25d,80x24,0,0,2"),
            Notification::LayoutChange {
                window: WindowId(1),
                layout: "b25d,80x24,0,0,2".into(),
                visible_layout: "b25d,80x24,0,0,2".into(),
                flags: String::new(),
            }
        );
        // Sent when tmux gives up on a client that does not read; the wording is tmux's.
        assert_eq!(
            Notification::parse(b"%exit too far behind"),
            Notification::Exit { reason: Some("too far behind".into()) }
        );
        assert_eq!(Notification::parse(b"%pause %7"), Notification::Pause { pane: PaneId(7) });
        assert_eq!(Notification::parse(b"%continue %7"), Notification::Continue { pane: PaneId(7) });
        assert_eq!(Notification::parse(b"%window-close @7"), Notification::WindowClose { window: WindowId(7) });
        // More fields may appear before the colon; the data may itself contain " : ".
        assert_eq!(
            Notification::parse(b"%extended-output %2 1500 future : a : b\\012"),
            Notification::ExtendedOutput { pane: PaneId(2), age_ms: 1500, data: b"a : b\n".to_vec() }
        );
    }

    #[test]
    fn names_may_contain_spaces_and_output_may_be_empty_or_not_text() {
        assert_eq!(
            Notification::parse("%window-renamed @2 my  w\u{f3}z %1".as_bytes()),
            Notification::WindowRenamed { window: WindowId(2), name: "my  w\u{f3}z %1".into() }
        );
        assert_eq!(Notification::parse(b"%output %0 "), output(0, b""));
        assert_eq!(Notification::parse(b"%output %0"), output(0, b""));
        // Leading spaces are data, and half a UTF-8 character is passed on untouched.
        assert_eq!(Notification::parse(b"%output %0   x\xc5"), output(0, b"  x\xc5"));
    }

    #[test]
    fn octal_escapes() {
        assert_eq!(unescape_output(b"a\\033[1m\\015\\012\\134\\000\\377"), b"a\x1b[1m\r\n\\\x00\xff");
        // Not escapes: too short, not octal, or too large for a byte.
        assert_eq!(unescape_output(b"\\"), b"\\");
        assert_eq!(unescape_output(b"\\01"), b"\\01");
        assert_eq!(unescape_output(b"\\018x"), b"\\018x");
        assert_eq!(unescape_output(b"\\400"), b"\\400");
        assert_eq!(unescape_output(b""), b"");
    }
}
