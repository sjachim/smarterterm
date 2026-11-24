//! Talking to the terminal a command-line program runs in: asking it how large a character cell
//! is, and making text safe to print on it. Shared by `stex` and `stmd`.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::time::{Duration, Instant};

use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::termios::{LocalFlags, SetArg, SpecialCharacterIndices, tcgetattr, tcsetattr};

/// How long to wait for the terminal's answer about its cell size. A terminal on the same
/// machine answers within a few milliseconds; this is for the ones that never do.
const QUERY_TIMEOUT: Duration = Duration::from_millis(200);

/// The size of one character cell in pixels, as the terminal reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellSize {
    pub width: u32,
    pub height: u32,
}

/// Text that is safe to print on a terminal: it may come from anywhere, and parts of it are
/// quoted in error messages. Control characters other than the line break are replaced.
pub fn printable(text: &str) -> String {
    text.chars().map(|c| if c.is_control() && c != '\n' { '\u{fffd}' } else { c }).collect()
}

/// How many columns the terminal behind `output` has; `None` if it is not a terminal or does not
/// know its size.
pub fn columns(output: impl AsFd) -> Option<usize> {
    let mut size = nix::libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: TIOCGWINSZ writes one `winsize` through the pointer, which points at a live,
    // writable `winsize` for the whole call; the descriptor is borrowed and stays open.
    let answered = unsafe { nix::libc::ioctl(output.as_fd().as_raw_fd(), nix::libc::TIOCGWINSZ, &mut size) } == 0;
    (answered && size.ws_col > 0).then_some(usize::from(size.ws_col))
}

/// Ask the terminal we are running in for the size of a character cell in pixels.
///
/// Sends `CSI 16 t` (report the cell size) followed by `CSI c` (report device attributes). Every
/// terminal answers the second, so a terminal that does not know the first is recognised by its
/// second answer arriving alone, without waiting for the timeout. Both answers are read here so
/// that they do not end up as typed input in the shell.
///
/// `None` when there is no terminal, the program runs in the background, or the terminal does
/// not answer the question.
pub fn query_cell_size() -> Option<CellSize> {
    let tty = OpenOptions::new().read(true).write(true).open("/dev/tty").ok()?;
    // A background job that reads from or reconfigures the terminal is stopped by the kernel.
    if nix::unistd::tcgetpgrp(&tty).ok()? != nix::unistd::getpgrp() {
        return None;
    }
    // The answer is not a line and must not be echoed: switch line editing and echo off for
    // the moment of the exchange.
    let saved = tcgetattr(&tty).ok()?;
    let mut quiet = saved.clone();
    quiet.local_flags.remove(LocalFlags::ICANON | LocalFlags::ECHO);
    quiet.control_chars[SpecialCharacterIndices::VMIN as usize] = 0;
    quiet.control_chars[SpecialCharacterIndices::VTIME as usize] = 0;
    tcsetattr(&tty, SetArg::TCSANOW, &quiet).ok()?;
    let reply = exchange(&tty, b"\x1b[16t\x1b[c", QUERY_TIMEOUT);
    let _ = tcsetattr(&tty, SetArg::TCSANOW, &saved);
    cell_size_from_reply(&reply)
}

/// Write `query` to the terminal and collect what comes back until the device attributes
/// report has arrived or the time is up.
fn exchange(mut tty: &File, query: &[u8], timeout: Duration) -> Vec<u8> {
    let mut reply = Vec::new();
    if tty.write_all(query).is_err() {
        return reply;
    }
    let deadline = Instant::now() + timeout;
    let mut chunk = [0u8; 64];
    while !has_device_attributes(&reply) {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(left) = PollTimeout::try_from(left) else { break };
        let mut fds = [PollFd::new(tty.as_fd(), PollFlags::POLLIN)];
        match poll(&mut fds, left) {
            Ok(ready) if ready > 0 => match tty.read(&mut chunk) {
                Ok(count) if count > 0 => reply.extend_from_slice(&chunk[..count]),
                _ => break,
            },
            // A signal (the window was resized, say) cut the wait short: wait for the rest.
            Err(nix::errno::Errno::EINTR) => continue,
            // Nothing within the time, or the wait failed: go on without an answer.
            _ => break,
        }
    }
    reply
}

/// Whether the terminal's device attributes report (`CSI ? … c`) is in `reply`.
fn has_device_attributes(reply: &[u8]) -> bool {
    let start = reply.windows(3).position(|window| window == b"\x1b[?");
    start.is_some_and(|start| reply[start..].contains(&b'c'))
}

/// The cell size out of the terminal's answer to `CSI 16 t`, which is `CSI 6 ; height ; width t`.
/// `None` if the answer is not there or the terminal reports a height of zero (it does not know).
fn cell_size_from_reply(reply: &[u8]) -> Option<CellSize> {
    let start = reply.windows(4).position(|window| window == b"\x1b[6;")? + 4;
    let report = &reply[start..];
    let end = report.iter().position(|byte| *byte == b't')?;
    let mut fields = std::str::from_utf8(&report[..end]).ok()?.split(';');
    let height: u32 = fields.next()?.parse().ok()?;
    let width: u32 = fields.next()?.parse().ok()?;
    (fields.next().is_none() && height > 0).then_some(CellSize { width, height })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_in_a_message_do_not_reach_the_terminal() {
        assert_eq!(
            printable("got '\x1b[31m\x07\0' here\n  x\n  ^"),
            "got '\u{fffd}[31m\u{fffd}\u{fffd}' here\n  x\n  ^"
        );
        assert_eq!(printable("zażółć \\frac{a}{b} 你好"), "zażółć \\frac{a}{b} 你好");
    }

    #[test]
    fn cell_size_is_read_from_the_terminals_answer() {
        let height = |reply: &[u8]| cell_size_from_reply(reply).map(|size| size.height);
        // The answer to CSI 16 t is CSI 6 ; height ; width t, here followed by the device attributes.
        assert_eq!(
            cell_size_from_reply(b"\x1b[6;18;9t\x1b[?65;4;6;18;22c"),
            Some(CellSize { width: 9, height: 18 })
        );
        assert_eq!(cell_size_from_reply(b"\x1b[6;40;20t"), Some(CellSize { width: 20, height: 40 }));
        // Typed-ahead keys may arrive around it.
        assert_eq!(height(b"ls\r\x1b[6;21;10t\x1b[?62c"), Some(21));
        // A terminal that does not know the question answers only the second one.
        assert_eq!(height(b"\x1b[?1;2c"), None);
        assert_eq!(height(b""), None);
        // Half an answer, a height of zero, something else entirely.
        let unusable: [&[u8]; 9] = [
            b"\x1b[6;18",
            b"\x1b[6;18;9",
            b"\x1b[6;0;0t",
            b"\x1b[6;;t",
            b"\x1b[6;18t",
            b"\x1b[6;1;2;3t",
            b"\x1b[4;600;800t",
            b"\x1b[6;-18;9t",
            b"\x1b[6;99999999999;9t",
        ];
        for reply in unusable {
            assert_eq!(height(reply), None, "{:?}", String::from_utf8_lossy(reply));
        }
    }

    #[test]
    fn reading_stops_when_the_device_attributes_have_arrived() {
        assert!(has_device_attributes(b"\x1b[6;18;9t\x1b[?65;4c"));
        assert!(has_device_attributes(b"\x1b[?1;2c"));
        // Not yet complete, or only the first answer.
        assert!(!has_device_attributes(b"\x1b[6;18;9t\x1b[?65;4"));
        assert!(!has_device_attributes(b"\x1b[6;18;9t"));
        assert!(!has_device_attributes(b"c"));
        assert!(!has_device_attributes(b""));
    }
}
