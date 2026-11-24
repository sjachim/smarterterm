//! Client for tmux control mode, the text protocol behind `tmux -C` and `tmux -CC`.
//!
//! In control mode tmux does not draw a screen. It prints one line per event (`%output` with
//! what a pane's program wrote, `%layout-change` when panes move, and so on) and reads tmux
//! commands, one per line, answering each with a block of lines between `%begin` and `%end`.
//! That is enough for a terminal to show a tmux session as its own tabs and splits, each pane
//! fed into the terminal's own emulator. This crate is that protocol and nothing above it:
//!
//! - [`Parser`] turns the bytes tmux prints into [`Message`]s, whatever way the bytes are cut
//!   into reads.
//! - [`Layout`] reads tmux's layout strings into a tree of splits with pane ids and sizes.
//! - [`Session`] runs a tmux client, sends commands and pairs every reply with the command that
//!   caused it, keeping replies and notifications in the order tmux sent them.
//! - [`Session::snapshot`] collects what a terminal needs to draw a session it has just
//!   attached to: windows, layouts, and for every pane its screen, cursor and modes.
//! - [`commands`] builds the command lines, with tmux's quoting rules in one place.
//!
//! No GTK and no async runtime: one reader thread and channels. What was learned about tmux's
//! behaviour while writing this, and what a user interface on top has to take care of, is in
//! `docs/research/tmux-control-mode.md`.
//!
//! The shape of a client, without the drawing:
//!
//! ```no_run
//! use st_tmux::{Attach, Config, Event, Layout, Notification, Server, Session, commands};
//!
//! let config = Config::new(Server::Name("example".into()), Attach::NewOrExisting { name: "main".into() });
//! let mut session = Session::spawn(&config)?;
//! // Say how much room there is, then fetch what is already there.
//! session.call(&commands::client_size(120, 40))?;
//! let snapshot = session.snapshot(2000)?;
//! for pane in &snapshot.panes {
//!     let _for_a_new_emulator_of_the_panes_size = pane.replay();
//! }
//! // Keystrokes can be sent from another thread while this one waits for events.
//! let keyboard = session.handle();
//! keyboard.send_keys(snapshot.panes[0].info.id, b"ls\r")?;
//! loop {
//!     match session.next_event()? {
//!         Event::Notification(Notification::Output { pane, data }) => { /* feed that pane's emulator */ }
//!         Event::Notification(Notification::LayoutChange { window, layout, .. }) => {
//!             let _arrange_the_panes_like_this = Layout::parse(&layout);
//!         }
//!         Event::Closed { .. } => break,
//!         _ => {}
//!     }
//! }
//! # Ok::<(), st_tmux::Error>(())
//! ```

use std::fmt;
use std::io;
use std::str::FromStr;

pub mod commands;
mod layout;
mod protocol;
mod session;
mod state;

pub use layout::{Layout, LayoutError, LayoutKind, PaneGeometry};
pub use protocol::{Block, Message, Notification, Parser, unescape_output};
pub use session::{Attach, CommandId, Config, Event, Handle, Server, Session};
pub use state::{PaneInfo, PaneModes, PaneState, Snapshot, WindowInfo, parse_panes, parse_windows};

/// Text that should have been a tmux id (`%3`, `@1`, `$0`) and is not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseIdError;

impl fmt::Display for ParseIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a tmux id")
    }
}

impl std::error::Error for ParseIdError {}

/// tmux names panes, windows and sessions by a number with a sigil in front. The numbers are
/// unique for the life of the server and never reused, unlike window indexes and names, so
/// they are what commands should be aimed at.
macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident, $sigil:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}{}", $sigil, self.0)
            }
        }

        impl FromStr for $name {
            type Err = ParseIdError;

            fn from_str(text: &str) -> Result<Self, ParseIdError> {
                let digits = text.strip_prefix($sigil).ok_or(ParseIdError)?;
                // `u32::from_str` alone would also take "+3".
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(ParseIdError);
                }
                digits.parse().map($name).map_err(|_| ParseIdError)
            }
        }
    };
}

id_type!(
    /// A pane, written `%3`.
    PaneId,
    '%'
);
id_type!(
    /// A window, written `@1`.
    WindowId,
    '@'
);
id_type!(
    /// A session, written `$0`.
    SessionId,
    '$'
);

/// What can go wrong talking to tmux.
#[derive(Debug)]
pub enum Error {
    /// The tmux program could not be started.
    Spawn(io::Error),
    /// Writing to tmux failed for a reason other than tmux having gone away.
    Io(io::Error),
    /// The tmux client has ended (detached, session closed, server gone) or the session object
    /// was shut down. Nothing more can be sent or will arrive.
    Closed,
    /// The text is not one tmux command on one line, so it was not sent. Sending it anyway
    /// would break the pairing of replies with commands; see [`Handle::send`].
    InvalidCommand(String),
    /// tmux answered the command with `%error`. `message` is what it printed, such as
    /// `can't find pane: %9`.
    Command { command: String, message: String },
    /// No reply came within [`Session::reply_timeout`]. The reply may still arrive later, as
    /// an [`Event::Reply`].
    Timeout,
    /// tmux replied, but not in the form the command's format asked for.
    UnexpectedReply(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Spawn(e) => write!(f, "starting tmux: {e}"),
            Error::Io(e) => write!(f, "writing to tmux: {e}"),
            Error::Closed => f.write_str("the tmux client has ended"),
            Error::InvalidCommand(why) => write!(f, "not a single tmux command: {why}"),
            Error::Command { command, message } => write!(f, "tmux refused `{command}`: {message}"),
            Error::Timeout => f.write_str("tmux did not reply in time"),
            Error::UnexpectedReply(what) => write!(f, "unexpected reply from tmux: {what}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Spawn(e) | Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_written_and_read_with_their_sigil() {
        assert_eq!(PaneId(12).to_string(), "%12");
        assert_eq!(WindowId(0).to_string(), "@0");
        assert_eq!(SessionId(3).to_string(), "$3");
        assert_eq!("%12".parse(), Ok(PaneId(12)));
        assert_eq!("@0".parse(), Ok(WindowId(0)));
        assert_eq!("$3".parse(), Ok(SessionId(3)));
    }

    #[test]
    fn anything_else_is_not_an_id() {
        for text in ["", "%", "12", "@1", "%+1", "%-1", "%1 ", "%1x", "%99999999999"] {
            assert_eq!(text.parse::<PaneId>(), Err(ParseIdError), "{text:?}");
        }
    }
}
