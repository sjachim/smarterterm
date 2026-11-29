//! Sessions that outlive their window: smarterterm's built-in counterpart of tmux and screen.
//!
//! A **host** ([`Host`], or the `sthost` program that wraps it) runs one program on a PTY and
//! stays alive for as long as the program does, whether a window shows it or not. It keeps an
//! emulator of its own fed with the program's output, so it always knows what the screen looks
//! like. A **client** ([`attach`]) connects to the host's socket, receives that screen as a
//! [`Snapshot`] it can feed to its own emulator, and from then on the program's output as it
//! comes; it sends back typed input and its size. Closing the window, or the terminal crashing,
//! only ends the connection.
//!
//! One host per session keeps a crash in one from touching the others and needs no daemon to
//! be running first: starting a session is starting a process ([`launch`]), and the live
//! sessions are the sockets that answer ([`list`]).
//!
//! The socket is `$XDG_RUNTIME_DIR/smarterterm/sessions/<id>.sock`, in a directory only the
//! user can enter. Whoever can open it is trusted: there is nothing else to log in with.
//!
//! This is a spike: headless, with no window code. `docs/research/spike-d-session-host.md`
//! says what was learned and what a window needs to do to use it.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

mod client;
mod host;
pub mod protocol;

pub use client::{Control, Event, Events, Session, attach, attach_at, attach_over, info_at, kill, kill_at, launch, list, list_in};
pub use host::{Host, HostConfig};
pub use protocol::{DetachReason, SessionInfo};
pub use st_core::Snapshot;
pub use st_pty::{Command, PtyGeometry};

/// The directory that holds the session sockets: `$XDG_RUNTIME_DIR/smarterterm/sessions`.
/// `None` without a runtime directory: there is then no place only the user can reach.
pub fn sessions_dir() -> Option<PathBuf> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    runtime.is_absolute().then(|| sessions_dir_in(&runtime))
}

/// The same directory under a runtime directory given by hand: for tests, and for starting a
/// host with another `XDG_RUNTIME_DIR` than one's own.
pub fn sessions_dir_in(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("smarterterm").join("sessions")
}

/// Where the sessions of a machine that is reached over SSH have their sockets:
/// `$SMARTERTERM_SESSIONS_DIR`, else `~/.local/state/smarterterm/sessions`. Not under
/// `XDG_RUNTIME_DIR`: that directory goes when the user's last login there ends, and these
/// sessions are meant to be found again by the next one.
pub fn on_host_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("SMARTERTERM_SESSIONS_DIR").map(PathBuf::from).filter(|dir| dir.is_absolute()) {
        return Some(dir);
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    home.is_absolute().then(|| home.join(".local/state/smarterterm/sessions"))
}

/// The socket of the session called `id`.
pub fn socket_path(id: &str) -> Result<PathBuf> {
    let Some(dir) = sessions_dir() else {
        bail!("XDG_RUNTIME_DIR is not set, so there is no safe place for session sockets");
    };
    socket_in(&dir, id)
}

/// The socket of the session called `id` in a sessions directory given by hand.
///
/// An id is a file name: letters, digits, `-` and `_`, at most 64 of them. The whole path has
/// to fit the 107 bytes a Unix socket address holds.
pub fn socket_in(sessions_dir: &Path, id: &str) -> Result<PathBuf> {
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        bail!("{id:?} cannot name a session: use 1 to 64 letters, digits, '-' or '_'");
    }
    let path = sessions_dir.join(format!("{id}.sock"));
    if path.as_os_str().len() > MAX_SOCKET_PATH {
        bail!("{} is too long for a socket: {} bytes, the limit is {MAX_SOCKET_PATH}", path.display(), path.as_os_str().len());
    }
    Ok(path)
}

/// `sun_path` holds 108 bytes on Linux, one of them the terminating zero.
const MAX_SOCKET_PATH: usize = 107;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sockets_live_in_the_sessions_directory() {
        let dir = sessions_dir_in(Path::new("/run/user/1000"));
        assert_eq!(dir, Path::new("/run/user/1000/smarterterm/sessions"));
        assert_eq!(socket_in(&dir, "tab-3_a").unwrap(), dir.join("tab-3_a.sock"));
    }

    #[test]
    fn an_id_cannot_leave_the_directory_or_be_too_long() {
        let dir = Path::new("/run/user/1000/smarterterm/sessions");
        for bad in ["", "../x", "a/b", "a b", "ż", ".", &"x".repeat(65)] {
            assert!(socket_in(dir, bad).is_err(), "{bad:?} was accepted");
        }
        assert!(socket_in(dir, &"x".repeat(64)).is_ok());
        // A path a socket address cannot hold is refused here, with a reason, rather than by
        // the kernel later.
        let deep = PathBuf::from(format!("/tmp/{}", "d".repeat(100)));
        let err = socket_in(&deep, "id").unwrap_err().to_string();
        assert!(err.contains("too long"), "{err}");
    }
}
