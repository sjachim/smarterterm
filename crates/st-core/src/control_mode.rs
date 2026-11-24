//! Telling a tmux control-mode client apart from ordinary output.
//!
//! `tmux -CC`, typed in a pane (also at the end of `ssh -t host`), does not draw a screen. It
//! opens its output with the device control string `ESC P 1000 p`, speaks the control protocol
//! line by line, and closes with the string terminator `ESC \` when it exits. A terminal that
//! knows this shows the session as its own tabs instead of printing the protocol, as iTerm2
//! does. [`Gate`] cuts a pane's output into what is for the terminal and what is for the tmux
//! client, whatever way the reads split the two sequences.
//!
//! Inside the protocol tmux never prints a raw ESC: pane output is escaped (`\033`). So the
//! first `ESC \` after the opening is the end.

/// The opening `tmux -CC` prints.
const OPENING: &[u8] = b"\x1bP1000p";
/// What closes it.
const CLOSING: &[u8] = b"\x1b\\";

/// One piece of output, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece<'a> {
    /// For the terminal's emulator.
    Terminal(&'a [u8]),
    /// A tmux client has started; what follows is the protocol.
    Started,
    /// Protocol, for the tmux client.
    Control(&'a [u8]),
    /// The tmux client has exited; what follows is for the terminal again.
    Ended,
}

/// Splits a pane's output stream. Feed it every read with [`Gate::split`].
#[derive(Debug, Default)]
pub struct Gate {
    /// Between the opening and the closing.
    control: bool,
    /// How much of the opening (in terminal mode) or of the closing (in control mode) the end
    /// of the previous read was.
    matched: usize,
    /// The opening was cut by a read, and the terminal was given its first part; it is
    /// closed for it when control mode ends, so its parser does not stay inside a string.
    opening_was_cut: bool,
}

impl Gate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the output is going to a tmux client.
    pub fn in_control_mode(&self) -> bool {
        self.control
    }

    /// Leave control mode without having seen its end, as when the connection behind it broke.
    /// Returns whether it was in control mode.
    pub fn abandon(&mut self) -> bool {
        let was = std::mem::take(&mut self.control);
        self.matched = 0;
        was
    }

    /// Cut `bytes`, the next read, into pieces. Bytes that might begin the opening are passed
    /// to the terminal at once rather than held back: a program waiting after printing a lone
    /// ESC must not have it stuck here.
    pub fn split<'a>(&mut self, bytes: &'a [u8]) -> Vec<Piece<'a>> {
        let mut pieces = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            rest = if self.control { self.control_part(rest, &mut pieces) } else { self.terminal_part(rest, &mut pieces) };
        }
        pieces
    }

    fn terminal_part<'a>(&mut self, bytes: &'a [u8], pieces: &mut Vec<Piece<'a>>) -> &'a [u8] {
        let matched_before = self.matched;
        for (at, &byte) in bytes.iter().enumerate() {
            self.matched = advance(OPENING, self.matched, byte);
            if self.matched == OPENING.len() {
                // The opening began `OPENING.len()` bytes back, possibly in an earlier read.
                let opening_here = (at + 1).min(OPENING.len());
                let before = &bytes[..at + 1 - opening_here];
                if !before.is_empty() {
                    pieces.push(Piece::Terminal(before));
                }
                self.opening_was_cut = at + 1 < OPENING.len() && matched_before > 0;
                self.control = true;
                self.matched = 0;
                pieces.push(Piece::Started);
                return &bytes[at + 1..];
            }
        }
        pieces.push(Piece::Terminal(bytes));
        &[]
    }

    fn control_part<'a>(&mut self, bytes: &'a [u8], pieces: &mut Vec<Piece<'a>>) -> &'a [u8] {
        // An ESC that ended the previous read, and was held back, and is not followed by `\`
        // here, was protocol after all.
        if self.matched == 1 && bytes[0] != CLOSING[1] {
            pieces.push(Piece::Control(&CLOSING[..1]));
            self.matched = 0;
        }
        if self.matched == 1 {
            self.end(pieces);
            return &bytes[1..];
        }
        match bytes.windows(2).position(|pair| pair == CLOSING) {
            Some(at) => {
                if at > 0 {
                    pieces.push(Piece::Control(&bytes[..at]));
                }
                self.end(pieces);
                &bytes[at + 2..]
            }
            None => {
                // An ESC at the very end may be the first half of the closing: hold it back.
                let held = usize::from(bytes.last() == Some(&CLOSING[0]));
                let body = &bytes[..bytes.len() - held];
                if !body.is_empty() {
                    pieces.push(Piece::Control(body));
                }
                self.matched = held;
                &[]
            }
        }
    }

    fn end<'a>(&mut self, pieces: &mut Vec<Piece<'a>>) {
        self.control = false;
        self.matched = 0;
        pieces.push(Piece::Ended);
        if std::mem::take(&mut self.opening_was_cut) {
            pieces.push(Piece::Terminal(CLOSING));
        }
    }
}

/// How much of `pattern` is matched after `byte`, given `matched` before it. The opening has
/// no part that repeats its own start other than ESC, so a mismatch starts again from there.
fn advance(pattern: &[u8], matched: usize, byte: u8) -> usize {
    if pattern[matched] == byte {
        matched + 1
    } else if pattern[0] == byte {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything the pieces say, as (terminal bytes, control bytes, starts, ends).
    fn run(gate: &mut Gate, reads: &[&[u8]]) -> (Vec<u8>, Vec<u8>, Vec<&'static str>) {
        let (mut terminal, mut control, mut events) = (Vec::new(), Vec::new(), Vec::new());
        for read in reads {
            for piece in gate.split(read) {
                match piece {
                    Piece::Terminal(bytes) => terminal.extend_from_slice(bytes),
                    Piece::Control(bytes) => control.extend_from_slice(bytes),
                    Piece::Started => events.push("started"),
                    Piece::Ended => events.push("ended"),
                }
            }
        }
        (terminal, control, events)
    }

    const SESSION: &[u8] = b"$ tmux -CC\r\n\x1bP1000p%begin 1 2 0\r\n%end 1 2 0\r\n%output %1 a\\033b\r\n%exit\r\n\x1b\\[exited]\r\n$ ";

    #[test]
    fn a_whole_session_in_one_read() {
        let (terminal, control, events) = run(&mut Gate::new(), &[SESSION]);
        assert_eq!(terminal, b"$ tmux -CC\r\n[exited]\r\n$ ");
        assert_eq!(control, b"%begin 1 2 0\r\n%end 1 2 0\r\n%output %1 a\\033b\r\n%exit\r\n");
        assert_eq!(events, ["started", "ended"]);
    }

    #[test]
    fn cut_anywhere_it_reads_the_same() {
        let whole = run(&mut Gate::new(), &[SESSION]);
        for cut in 1..SESSION.len() {
            for second in cut..SESSION.len() {
                let reads = [&SESSION[..cut], &SESSION[cut..second], &SESSION[second..]];
                let (terminal, control, events) = run(&mut Gate::new(), &reads);
                // A cut opening leaves its first part with the terminal, closed again at the end.
                let starts = b"$ tmux -CC\r\n";
                let ends: &[u8] = b"\x1b\\[exited]\r\n$ ";
                let cut_opening = (1..OPENING.len()).any(|k| terminal == [&starts[..], &OPENING[..k], ends].concat());
                assert!(terminal == whole.0 || cut_opening, "{cut} {second}: {terminal:?}");
                assert_eq!(control, whole.1, "{cut} {second}");
                assert_eq!(events, whole.2, "{cut} {second}");
            }
        }
    }

    #[test]
    fn ordinary_output_passes_untouched() {
        let output: &[u8] = b"\x1b[31mred\x1b[0m \x1bP1000q not ours \x1bPq#0;2;0;0;0\x1b\\ \x1b";
        let (terminal, control, events) = run(&mut Gate::new(), &[output]);
        assert_eq!(terminal, output);
        assert!(control.is_empty() && events.is_empty());
    }

    #[test]
    fn a_lone_esc_at_the_end_of_protocol_is_held_only_until_the_next_byte() {
        let mut gate = Gate::new();
        let (_, control, _) = run(&mut gate, &[b"\x1bP1000p%output %1 x\x1b", b"y\r\n"]);
        assert_eq!(control, b"%output %1 x\x1by\r\n");
        assert!(gate.in_control_mode());
    }

    #[test]
    fn a_second_client_after_the_first_is_seen_too() {
        let twice = [SESSION, SESSION].concat();
        let (_, _, events) = run(&mut Gate::new(), &[&twice]);
        assert_eq!(events, ["started", "ended", "started", "ended"]);
    }

    #[test]
    fn abandoning_returns_to_the_terminal() {
        let mut gate = Gate::new();
        run(&mut gate, &[b"\x1bP1000p%begin 1 2 0\r\n"]);
        assert!(gate.abandon());
        let (terminal, control, events) = run(&mut gate, &[b"Connection closed.\r\n"]);
        assert_eq!(terminal, b"Connection closed.\r\n");
        assert!(control.is_empty() && events.is_empty());
        assert!(!gate.abandon());
    }
}
