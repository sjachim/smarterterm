//! The client's side of a session: attaching, and finding out which sessions there are.

use std::io::{BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow, bail};
use st_core::{Cursor, Snapshot};
use st_pty::PtyGeometry;

use crate::host::HostConfig;
use crate::protocol::{ClientMessage, DetachReason, HostMessage, SessionInfo, SnapshotHeader};

/// How long a question to a host ([`info_at`], and each session in [`list`]) may take.
const ASK_TIMEOUT: Duration = Duration::from_secs(2);

/// A socket nobody listens on is removed by [`list`] once it is this old. A younger one may
/// belong to a host that is just starting: there is an instant between making the socket and
/// listening on it.
const STALE_AFTER: Duration = Duration::from_secs(2);

/// How long [`launch`] waits for a new host to answer.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(10);

/// What a session's host tells its client, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The whole screen as it is now. The first event after attaching; it comes again when
    /// the host knows the client's picture has a hole in it (a full-screen program that was
    /// showing at the time of attaching has left). Replace the emulator's state with it: make
    /// the emulator [`rows`](Snapshot::rows) by [`cols`](Snapshot::cols) and feed it
    /// [`bytes`](Snapshot::bytes).
    Snapshot(Snapshot),
    /// What the program printed since; feed it to the emulator.
    Output(Vec<u8>),
    /// The program ended with this exit code. The last event.
    Exited(u32),
    /// This connection is no longer the session's client. The last event.
    Detached(DetachReason),
}

/// An attached session: [`next_event`](Session::next_event) reads, the rest writes.
///
/// Dropping it closes the connection, which the host takes as the client having gone away.
/// The program carries on, as after [`detach`](Session::detach).
pub struct Session {
    events: Events,
    control: Control,
}

/// The reading half of a [`Session`].
pub struct Events {
    reader: BufReader<UnixStream>,
    ended: bool,
}

/// The writing half of a [`Session`]. Clones write to the same connection, from any thread.
///
/// It is also a [`Write`] whose bytes are input for the program, so it can be the
/// `to_program` of the client's `st_core::Emulator`: keys the emulator encodes and its answers
/// to the program's questions then go to the host.
#[derive(Clone)]
pub struct Control {
    /// The connection and the buffer a frame is put together in.
    stream: Arc<Mutex<(UnixStream, Vec<u8>)>>,
}

/// Attach to the session called `id`. See [`attach_at`].
pub fn attach(id: &str, size: Option<PtyGeometry>) -> Result<Session> {
    attach_at(&crate::socket_path(id)?, size)
}

/// Attach to the session whose host listens on `socket`.
///
/// With a size the host first resizes the program's terminal to it, so the snapshot that
/// follows already fits the window. Without one the session keeps its size, which the
/// snapshot tells.
///
/// A client that was attached before is detached: a session has one client, the newest.
pub fn attach_at(socket: &Path, size: Option<PtyGeometry>) -> Result<Session> {
    let stream = UnixStream::connect(socket).with_context(|| format!("no session host at {}", socket.display()))?;
    attach_over(stream, size)
}

/// Attach over a connection that already leads to a session's host: its socket, or something
/// that carries its bytes from further away (`sthost on-host attach` at the end of `ssh`).
pub fn attach_over(stream: UnixStream, size: Option<PtyGeometry>) -> Result<Session> {
    let control = Control { stream: Arc::new(Mutex::new((stream.try_clone()?, Vec::new()))) };
    control.send(&ClientMessage::Attach { size })?;
    Ok(Session { events: Events { reader: BufReader::with_capacity(64 * 1024, stream), ended: false }, control })
}

impl Session {
    /// Wait for the next event. `None` after [`Event::Exited`] or [`Event::Detached`]; an
    /// error if the host went away without either.
    pub fn next_event(&mut self) -> Result<Option<Event>> {
        self.events.next_event()
    }

    /// Send bytes to the program: typed text, encoded keys.
    pub fn input(&self, bytes: &[u8]) -> Result<()> {
        self.control.input(bytes)
    }

    /// Tell the program its terminal changed size.
    pub fn resize(&self, size: PtyGeometry) -> Result<()> {
        self.control.resize(size)
    }

    /// End the program, and with it the session. [`Event::Exited`] follows.
    pub fn kill(&self) -> Result<()> {
        self.control.kill()
    }

    /// Leave the session, with the program running, and wait for the host to confirm it.
    pub fn detach(mut self) -> Result<()> {
        self.control.detach()?;
        // Output that was on its way comes first; it is of no use any more.
        while let Some(event) = self.events.next_event()? {
            if matches!(event, Event::Detached(_) | Event::Exited(_)) {
                break;
            }
        }
        Ok(())
    }

    /// Another handle for writing, for a second thread or for the emulator.
    pub fn control(&self) -> Control {
        self.control.clone()
    }

    /// Take the session apart, to read events on one thread and write from another.
    pub fn split(self) -> (Events, Control) {
        (self.events, self.control)
    }
}

impl Events {
    /// See [`Session::next_event`].
    pub fn next_event(&mut self) -> Result<Option<Event>> {
        if self.ended {
            return Ok(None);
        }
        let mut snapshot: Option<(SnapshotHeader, Vec<u8>)> = None;
        loop {
            let message = HostMessage::read(&mut self.reader).context("reading from the session host");
            let message = match message {
                Ok(Some(message)) => message,
                Ok(None) => {
                    self.ended = true;
                    bail!("the session host went away");
                }
                Err(err) => {
                    self.ended = true;
                    return Err(err);
                }
            };
            match (message, &mut snapshot) {
                (HostMessage::Output(bytes), None) => return Ok(Some(Event::Output(bytes))),
                (HostMessage::SnapshotStart(header), None) => {
                    // The length is the host's word; believe it only up to a point.
                    let room = header.len.min(64 << 20) as usize;
                    snapshot = Some((header, Vec::with_capacity(room)));
                }
                (HostMessage::SnapshotData(piece), Some((_, bytes))) => bytes.extend_from_slice(&piece),
                (HostMessage::SnapshotEnd, Some(_)) => {
                    let (header, bytes) = snapshot.take().expect("matched above");
                    return Ok(Some(Event::Snapshot(Snapshot {
                        rows: header.rows as usize,
                        cols: header.cols as usize,
                        history_rows: header.history_rows as usize,
                        alt_screen: header.alt_screen,
                        cursor: Cursor { x: header.cursor_x as usize, y: header.cursor_y as usize },
                        bytes,
                    })));
                }
                (HostMessage::Exited { code }, _) => {
                    self.ended = true;
                    return Ok(Some(Event::Exited(code)));
                }
                (HostMessage::Detached(reason), _) => {
                    self.ended = true;
                    return Ok(Some(Event::Detached(reason)));
                }
                (HostMessage::Refused(why), _) => {
                    self.ended = true;
                    bail!("the session host refused the connection: {why}");
                }
                (other, _) => {
                    self.ended = true;
                    bail!("the session host sent something out of place: {other:?}");
                }
            }
        }
    }
}

impl Iterator for Events {
    type Item = Result<Event>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_event().transpose()
    }
}

impl Control {
    fn send(&self, message: &ClientMessage) -> Result<()> {
        let mut guard = self.stream.lock().unwrap();
        let (stream, scratch) = &mut *guard;
        message.write(stream, scratch).context("writing to the session host")
    }

    /// See [`Session::input`].
    pub fn input(&self, bytes: &[u8]) -> Result<()> {
        let mut guard = self.stream.lock().unwrap();
        let (stream, scratch) = &mut *guard;
        // A large paste goes out in pieces a frame can hold.
        for piece in bytes.chunks(64 * 1024) {
            ClientMessage::write_input(stream, scratch, piece).context("writing to the session host")?;
        }
        Ok(())
    }

    /// See [`Session::resize`].
    pub fn resize(&self, size: PtyGeometry) -> Result<()> {
        self.send(&ClientMessage::Resize(size))
    }

    /// See [`Session::kill`].
    pub fn kill(&self) -> Result<()> {
        self.send(&ClientMessage::Kill)
    }

    /// Ask to leave the session. The host answers with [`Event::Detached`]; until then output
    /// may still arrive. [`Session::detach`] waits for the answer.
    pub fn detach(&self) -> Result<()> {
        self.send(&ClientMessage::Detach)
    }
}

impl Write for Control {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.input(buf).map_err(std::io::Error::other)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Ask the host that listens on `socket` about its session, without attaching.
pub fn info_at(socket: &Path) -> Result<SessionInfo> {
    let stream = UnixStream::connect(socket).with_context(|| format!("no session host at {}", socket.display()))?;
    ask(stream)
}

fn ask(mut stream: UnixStream) -> Result<SessionInfo> {
    stream.set_read_timeout(Some(ASK_TIMEOUT))?;
    stream.set_write_timeout(Some(ASK_TIMEOUT))?;
    ClientMessage::Info.write(&mut stream, &mut Vec::new())?;
    match HostMessage::read(&mut stream)? {
        Some(HostMessage::Info(info)) => Ok(info),
        Some(HostMessage::Refused(why)) => bail!("the session host refused the question: {why}"),
        other => bail!("the session host answered a question with {other:?}"),
    }
}

/// End the program of the session called `id`, and with it the session, without attaching:
/// a window that shows the session stays its client and sees the program end.
pub fn kill(id: &str) -> Result<()> {
    kill_at(&crate::socket_path(id)?)
}

/// End the program of the session whose host listens on `socket`.
pub fn kill_at(socket: &Path) -> Result<()> {
    let mut stream = UnixStream::connect(socket).with_context(|| format!("no session host at {}", socket.display()))?;
    stream.set_write_timeout(Some(ASK_TIMEOUT))?;
    ClientMessage::Kill.write(&mut stream, &mut Vec::new()).context("writing to the session host")
}

/// The sessions that are alive, by name. See [`list_in`].
pub fn list() -> Result<Vec<SessionInfo>> {
    match crate::sessions_dir() {
        Some(dir) => list_in(&dir),
        None => Ok(Vec::new()),
    }
}

/// The sessions whose sockets are in `sessions_dir` and whose hosts answer, by name.
///
/// A host that was killed leaves its socket behind. Such sockets are skipped, and removed
/// once they are a few seconds old. A host that does not answer in time is skipped and left
/// alone: it may only be busy.
pub fn list_in(sessions_dir: &Path) -> Result<Vec<SessionInfo>> {
    let entries = match std::fs::read_dir(sessions_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err).with_context(|| format!("reading {}", sessions_dir.display())),
    };
    let mut sessions = Vec::new();
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.extension().is_none_or(|extension| extension != "sock") {
            continue;
        }
        match UnixStream::connect(&path) {
            Ok(stream) => sessions.extend(ask(stream).ok()),
            Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => {
                let age = std::fs::symlink_metadata(&path).and_then(|meta| meta.modified()).ok();
                let age = age.and_then(|made| SystemTime::now().duration_since(made).ok());
                if age.is_some_and(|age| age >= STALE_AFTER) {
                    std::fs::remove_file(&path).ok();
                }
            }
            Err(_) => {}
        }
    }
    sessions.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(sessions)
}

/// Start a host for a new session as a process of its own, by running the `sthost` program at
/// `sthost`, and wait until it answers.
///
/// The host gets the caller's environment with the command's variables on top (so an
/// `XDG_RUNTIME_DIR` given there decides where the socket is), and passes it on to the
/// program. It puts itself in a session of its own, so it stays when the caller's terminal
/// closes or the caller ends.
///
/// The returned handle is the host process. Keep it and call `wait` on it at some point (a
/// thread that does nothing else will do), or the ended host stays a zombie for as long as the
/// caller lives. Dropping the handle does not stop the host.
pub fn launch(sthost: &Path, config: &HostConfig) -> Result<Child> {
    let runtime_dir = config
        .command
        .env
        .iter()
        .rev()
        .find(|(key, _)| key == "XDG_RUNTIME_DIR")
        .map(|(_, value)| PathBuf::from(value))
        .or_else(|| std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from))
        .ok_or_else(|| anyhow!("XDG_RUNTIME_DIR is not set, so there is no safe place for session sockets"))?;
    let socket = crate::socket_in(&crate::sessions_dir_in(&runtime_dir), &config.id)?;

    let mut host = std::process::Command::new(sthost);
    host.arg("--id").arg(&config.id);
    host.arg("--rows").arg(config.size.rows.to_string());
    host.arg("--cols").arg(config.size.cols.to_string());
    host.arg("--pixels").arg(format!("{}x{}", config.size.pixel_width, config.size.pixel_height));
    host.arg("--scrollback").arg(config.scrollback.to_string());
    host.arg("--linger-ms").arg(config.linger.as_millis().to_string());
    if let Some(cwd) = &config.command.cwd {
        host.arg("--cwd").arg(cwd);
    }
    host.arg("--").arg(&config.command.program).args(&config.command.args);
    host.envs(config.command.env.iter().map(|(key, value)| (key, value)));
    // The host must not hold on to the caller's terminal or directory, nor write to a pipe
    // the caller will close.
    host.current_dir("/").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // Nor keep the caller's other open files for as long as it runs.
    st_pty::inherit_only_stdio(&mut host);
    let mut child = host.spawn().with_context(|| format!("starting {}", sthost.display()))?;

    let started = Instant::now();
    loop {
        // The process id tells this host from an older one that has the name already; ours
        // then gives up, which the next check sees.
        if info_at(&socket).is_ok_and(|info| info.host_pid == child.id()) {
            return Ok(child);
        }
        if let Some(status) = child.try_wait()? {
            bail!("the session host ended before the session was ready ({status}); run it by hand to see why");
        }
        if started.elapsed() >= LAUNCH_TIMEOUT {
            child.kill().ok();
            child.wait().ok();
            bail!("the session host did not answer within {} seconds", LAUNCH_TIMEOUT.as_secs());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
