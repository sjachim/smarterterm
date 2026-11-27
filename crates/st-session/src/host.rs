//! The host of one session: it owns the program's PTY and outlives every window.
//!
//! Three kinds of threads feed one loop through one bounded channel. A reader thread passes on
//! what the program prints; an accept thread hands over new connections; one thread per
//! connection passes on what that client says. The loop owns everything else (the emulator, the
//! PTY, the write side of every connection), so nothing is locked.
//!
//! The channel being bounded is the flow control. While the loop is busy, the reader thread
//! waits to send, stops reading, the kernel's PTY buffer fills and the program's `write`
//! blocks: a program that prints faster than the terminal can take it is slowed down, not
//! buffered without limit.

use std::collections::{HashMap, VecDeque};
use std::io::{BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use st_core::{Emulator, GridSize, Options};
use st_pty::{Command, Pty, PtyGeometry, Spawned};

use crate::protocol::{ClientMessage, DetachReason, HostMessage, SessionInfo, SnapshotHeader};

/// The most program output handled in one go, and the size of the pieces a snapshot is sent in.
const CHUNK: usize = 64 * 1024;

/// How long a client may leave the host waiting to write to it before it is dropped.
///
/// The host writes to its client from the one loop that also reads the program, so a client
/// that stops reading stops the program, which is right while it is merely slow (see the
/// module documentation) and wrong when it is stuck: a stopped or hung terminal would freeze
/// the program for good and keep another window from taking over. Dropping it loses nothing,
/// because a client that comes back gets a snapshot.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// How often the host looks whether the program has ended, when nothing else wakes it.
const POLL: Duration = Duration::from_millis(50);

/// How long output is still collected after the program ended while its terminal is held open
/// by something else, such as a background job it left behind.
const DRAIN: Duration = Duration::from_millis(200);

/// What a host is started with.
#[derive(Debug, Clone)]
pub struct HostConfig {
    /// The session's name; see [`socket_in`](crate::socket_in) for what a name may be.
    pub id: String,
    pub command: Command,
    /// The size of the terminal until a client says otherwise.
    pub size: PtyGeometry,
    /// Rows of history the host keeps, which is also the most a snapshot carries.
    pub scrollback: usize,
    /// How long the host stays after the program ended with no client attached, so that one
    /// attaching shortly after still sees the last screen and the exit code.
    pub linger: Duration,
}

impl HostConfig {
    pub fn new(id: impl Into<String>, command: Command) -> Self {
        Self {
            id: id.into(),
            command,
            size: PtyGeometry::new(24, 80),
            scrollback: 10_000,
            linger: Duration::from_secs(10),
        }
    }
}

/// What reaches the host's loop.
enum Message {
    Output(Vec<u8>),
    /// The program's side of the PTY is closed: nothing more will be printed.
    OutputEnded,
    Connected(u64, UnixStream),
    Said(u64, ClientMessage),
    /// The connection sent something that is not the protocol.
    Garbled(u64, String),
    Gone(u64),
    /// The host was told to stop (SIGTERM, SIGINT, SIGHUP): the program is ended and the
    /// session closed, its socket removed.
    Stop,
}

/// The emulator's answers to the program's questions (cursor position, device attributes,
/// colours) on their way to the program.
///
/// A program must get its answers while nobody is attached, or one started in the background
/// would wait for them for ever. With a client attached there are two emulators reading the
/// same question, and the program must get one answer: the client's, because the client is the
/// terminal the user sees and knows what the host cannot (its real colours and pixel sizes).
struct Answers {
    attached: Arc<AtomicBool>,
    to_program: mpsc::Sender<Vec<u8>>,
}

impl Write for Answers {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if !self.attached.load(Ordering::Relaxed) {
            // Fails only once the program is gone, and then nobody waits for the answer.
            self.to_program.send(buf.to_vec()).ok();
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A running session. [`run`](Host::run) serves it until the program ends.
pub struct Host {
    id: String,
    socket: PathBuf,
    command_line: String,
    size: PtyGeometry,
    scrollback: usize,
    linger: Duration,

    pty: Pty,
    emulator: Emulator,
    to_program: mpsc::Sender<Vec<u8>>,

    messages: Receiver<Message>,
    /// Messages taken off the channel while looking for more output to handle in one go.
    set_aside: VecDeque<Message>,
    /// The write side of every open connection.
    connections: HashMap<u64, UnixStream>,
    /// The connection that is the session's client, if one is attached.
    client: Option<u64>,
    attached: Arc<AtomicBool>,
    /// The client attached while a full-screen program was showing, so its snapshot had the
    /// alternate screen only. It is owed the normal screen when the program leaves.
    owes_normal_screen: bool,
    exit_code: Option<u32>,
    scratch: Vec<u8>,

    stopping: Arc<AtomicBool>,
    /// For [`stop_on_signals`](Host::stop_on_signals): a way into the loop from outside.
    to_loop: SyncSender<Message>,
    /// A stop was asked for: do not wait for a client once the program has ended.
    stop_asked: bool,
}

impl Host {
    /// Start the program and listen on the session's socket under `$XDG_RUNTIME_DIR`.
    pub fn start(config: HostConfig) -> Result<Host> {
        let socket = crate::socket_path(&config.id)?;
        Self::start_at(config, socket)
    }

    /// Like [`start`](Host::start), with the socket's place given by hand. Its directory is
    /// made if it is missing, and made the user's alone.
    pub fn start_at(config: HostConfig, socket: PathBuf) -> Result<Host> {
        // The socket comes first: a second host for the same session must fail before it
        // starts a second program.
        let listener = bind(&socket).with_context(|| format!("listening on {}", socket.display()))?;

        let size = PtyGeometry { rows: config.size.rows.max(1), cols: config.size.cols.max(1), ..config.size };
        let spawned = st_pty::spawn(&config.command, size);
        let Spawned { pty, output, input } = match spawned {
            Ok(spawned) => spawned,
            Err(err) => {
                std::fs::remove_file(&socket).ok();
                return Err(err);
            }
        };

        // The program's input has two sources, the client and the host's own emulator, and one
        // thread that writes, so that neither can stall the loop when the program is not reading.
        let (to_program, for_program) = mpsc::channel::<Vec<u8>>();
        spawn_thread("session-input", move || write_input(input, for_program));

        let attached = Arc::new(AtomicBool::new(false));
        let answers = Answers { attached: attached.clone(), to_program: to_program.clone() };
        let options = Options { scrollback: config.scrollback, ..Options::default() };
        let emulator = Emulator::with_options(grid(size), Box::new(answers), options);

        let (sender, messages) = mpsc::sync_channel(64);
        let to_loop = sender.clone();
        let from_program = sender.clone();
        spawn_thread("session-output", move || read_output(output, from_program));

        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        spawn_thread("session-accept", move || accept(listener, sender, stop));

        let mut command_line = config.command.program.clone();
        for arg in &config.command.args {
            command_line.push(' ');
            command_line.push_str(arg);
        }
        Ok(Host {
            id: config.id,
            socket,
            command_line,
            size,
            scrollback: config.scrollback,
            linger: config.linger,
            pty,
            emulator,
            to_program,
            messages,
            set_aside: VecDeque::new(),
            connections: HashMap::new(),
            client: None,
            attached,
            owes_normal_screen: false,
            exit_code: None,
            scratch: Vec::new(),
            stopping,
            to_loop,
            stop_asked: false,
        })
    }

    /// Where the host listens.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Serve the session until the program has ended and its exit code has been handed to a
    /// client, or nobody came for it. Returns the exit code. The socket is gone afterwards.
    pub fn run(mut self) -> Result<u32> {
        let outcome = self.serve();
        if outcome.is_err() {
            // The host is giving up; the program must not be left without a terminal.
            self.pty.kill().ok();
        }
        self.close();
        outcome
    }

    fn serve(&mut self) -> Result<u32> {
        let mut output_ended = false;
        let mut exited: Option<(u32, Instant)> = None;
        let mut last_poll = Instant::now();
        let code = loop {
            let message = match self.set_aside.pop_front() {
                Some(message) => Some(message),
                None => self.messages.recv_timeout(POLL).ok(),
            };
            match message {
                Some(Message::Output(bytes)) => self.output(bytes),
                Some(Message::OutputEnded) => output_ended = true,
                Some(other) => self.handle(other),
                None => {}
            }

            // The end of the output is the usual sign that the program ended, but not a sure
            // one in either direction: a job left in the background keeps the PTY open, and a
            // program can close its terminal and live on. So the program itself is asked.
            if exited.is_none() && (output_ended || last_poll.elapsed() >= POLL) {
                last_poll = Instant::now();
                if let Some(code) = self.pty.try_wait()? {
                    exited = Some((code, Instant::now()));
                }
            }
            if let Some((code, since)) = exited
                && (output_ended || since.elapsed() >= DRAIN)
            {
                break code;
            }
        };

        self.exit_code = Some(code);
        let deadline = Instant::now() + self.linger;
        loop {
            if let Some(client) = self.client {
                self.send(client, &HostMessage::Exited { code });
                return Ok(code);
            }
            if self.stop_asked {
                return Ok(code);
            }
            // Nobody is attached. Keep the last screen and the exit code for a client that
            // attaches shortly after.
            match self.messages.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Message::Output(bytes)) => self.output(bytes),
                Ok(Message::OutputEnded) => {}
                Ok(other) => self.handle(other),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return Ok(code),
            }
        }
    }

    /// Take what the program printed: into the host's emulator, and on to the client.
    fn output(&mut self, mut bytes: Vec<u8>) {
        // A PTY hands over a few kilobytes at a time. When more is already waiting, handle it
        // together: fewer, larger frames for the client.
        while bytes.len() < CHUNK {
            match self.messages.try_recv() {
                Ok(Message::Output(more)) => bytes.extend_from_slice(&more),
                Ok(other) => {
                    self.set_aside.push_back(other);
                    break;
                }
                Err(_) => break,
            }
        }

        let Some(client) = self.client else {
            self.feed(&bytes);
            return;
        };
        if self.owes_normal_screen {
            self.feed(&bytes);
            if self.emulator.alt_screen() {
                self.send_output(client, &bytes);
            } else {
                // The full-screen program has left. The client's emulator now shows a normal
                // screen it was never given; a fresh snapshot replaces it, these bytes included.
                self.send_snapshot(client);
            }
        } else {
            // The client first, so that it parses these bytes while the host does.
            self.send_output(client, &bytes);
            self.feed(&bytes);
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.emulator.feed(bytes);
        // Marks and requests (clipboard, notifications, the bell) are for a terminal with a
        // user in front of it. An attached client's emulator sees the same bytes and acts on
        // them; here they would only pile up.
        self.emulator.take_shell_marks();
        self.emulator.take_requests();
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Output(_) | Message::OutputEnded => unreachable!("handled by the caller"),
            Message::Connected(id, stream) => {
                self.connections.insert(id, stream);
            }
            Message::Gone(id) => self.disconnect(id),
            Message::Stop => {
                self.stop_asked = true;
                // As for a client's Kill: SIGHUP, then SIGKILL for a program that ignores it.
                self.pty.kill().ok();
            }
            Message::Garbled(id, why) => {
                self.send(id, &HostMessage::Refused(why));
                self.disconnect(id);
            }
            Message::Said(id, said) => match said {
                ClientMessage::Attach { size } => self.attach(id, size),
                ClientMessage::Info => {
                    let info = self.info();
                    self.send(id, &HostMessage::Info(info));
                }
                // Any connection may end the session: whoever can open the socket is the user.
                ClientMessage::Kill => {
                    // SIGHUP, as when a terminal window is closed, and SIGKILL a moment later
                    // for a program that ignores it. Fails only if the program is gone already.
                    self.pty.kill().ok();
                }
                // The rest is the client's alone. A connection that was taken over may still
                // have input on its way; it is no longer wanted.
                _ if self.client != Some(id) => {}
                ClientMessage::Input(bytes) => {
                    self.to_program.send(bytes).ok();
                }
                ClientMessage::Resize(size) => self.resize(size),
                ClientMessage::Detach => {
                    self.send(id, &HostMessage::Detached(DetachReason::Requested));
                    self.disconnect(id);
                }
            },
        }
    }

    fn attach(&mut self, id: u64, size: Option<PtyGeometry>) {
        if !self.connections.contains_key(&id) {
            return;
        }
        if let Some(old) = self.client.filter(|&old| old != id) {
            self.send(old, &HostMessage::Detached(DetachReason::TakenOver));
            self.disconnect(old);
        }
        self.client = Some(id);
        self.attached.store(true, Ordering::Relaxed);
        // Before the snapshot, so that it is taken at the client's width and the client does
        // not have to rewrap what it just received.
        if let Some(size) = size {
            self.resize(size);
        }
        self.send_snapshot(id);
    }

    fn resize(&mut self, size: PtyGeometry) {
        if size.rows == 0 || size.cols == 0 || size == self.size {
            return;
        }
        // The emulator first: the program repaints as soon as it hears of the new size.
        self.emulator.resize(grid(size));
        if self.pty.resize(size).is_ok() {
            self.size = size;
        }
    }

    fn info(&self) -> SessionInfo {
        let cursor = self.emulator.cursor();
        SessionInfo {
            id: self.id.clone(),
            host_pid: std::process::id(),
            program_pid: self.pty.process_id(),
            rows: self.size.rows,
            cols: self.size.cols,
            cursor_x: cursor.x as u16,
            cursor_y: cursor.y as u16,
            alt_screen: self.emulator.alt_screen(),
            attached: self.client.is_some(),
            exit_code: self.exit_code,
            command: self.command_line.clone(),
            title: self.emulator.title().to_string(),
            working_directory: self.emulator.working_directory(),
        }
    }

    fn send_snapshot(&mut self, id: u64) {
        let snapshot = self.emulator.snapshot(self.scrollback);
        self.owes_normal_screen = snapshot.alt_screen;
        let header = SnapshotHeader {
            rows: snapshot.rows as u16,
            cols: snapshot.cols as u16,
            cursor_x: snapshot.cursor.x as u16,
            cursor_y: snapshot.cursor.y as u16,
            alt_screen: snapshot.alt_screen,
            history_rows: snapshot.history_rows as u32,
            len: snapshot.bytes.len() as u64,
        };
        self.write(id, |stream, scratch| {
            HostMessage::SnapshotStart(header).write(stream, scratch)?;
            for piece in snapshot.bytes.chunks(CHUNK) {
                HostMessage::write_snapshot_data(stream, scratch, piece)?;
            }
            HostMessage::SnapshotEnd.write(stream, scratch)
        });
    }

    fn send_output(&mut self, id: u64, bytes: &[u8]) {
        self.write(id, |stream, scratch| HostMessage::write_output(stream, scratch, bytes));
    }

    fn send(&mut self, id: u64, message: &HostMessage) {
        self.write(id, |stream, scratch| message.write(stream, scratch));
    }

    /// Write to a connection. One that cannot be written to, or not in time, is dropped: half
    /// a frame may have gone out, and nothing after it would make sense.
    fn write(&mut self, id: u64, frames: impl FnOnce(&mut UnixStream, &mut Vec<u8>) -> std::io::Result<()>) {
        let Some(stream) = self.connections.get_mut(&id) else { return };
        if frames(stream, &mut self.scratch).is_err() {
            self.disconnect(id);
        }
    }

    fn disconnect(&mut self, id: u64) {
        if let Some(stream) = self.connections.remove(&id) {
            // Also ends the thread that reads from this connection.
            stream.shutdown(std::net::Shutdown::Both).ok();
        }
        if self.client == Some(id) {
            self.client = None;
            self.owes_normal_screen = false;
            self.attached.store(false, Ordering::Relaxed);
        }
    }

    fn close(&mut self) {
        // Wake the accept thread, which sees the flag and ends. (It is not waited for: it may
        // be waiting itself, to hand a connection to a loop that no longer runs, and ends when
        // the host is dropped.) Then take the socket away: the session can no longer be found.
        self.stopping.store(true, Ordering::Relaxed);
        UnixStream::connect(&self.socket).ok();
        std::fs::remove_file(&self.socket).ok();
        for (_, stream) in self.connections.drain() {
            stream.shutdown(std::net::Shutdown::Both).ok();
        }
    }
}

impl Host {
    /// End the session cleanly when the host gets SIGTERM, SIGINT or SIGHUP: the program is
    /// sent its hang-up and the socket is removed, instead of being left behind. The handlers
    /// only write to a pipe; they are reset to the defaults in the program by `exec`.
    pub fn stop_on_signals(&self) -> Result<()> {
        let mut fds = [0; 2];
        // SAFETY: `fds` has room for the two descriptors `pipe2` writes.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            bail!("a pipe for signals: {}", std::io::Error::last_os_error());
        }
        let [read_end, write_end] = fds;
        SIGNAL_PIPE.store(write_end, Ordering::SeqCst);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            // SAFETY: the handler only calls `write`, which is async-signal-safe, on a
            // descriptor that stays open for the life of the process.
            let installed = unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
                action.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, std::ptr::null_mut())
            };
            if installed != 0 {
                bail!("handling signal {signal}: {}", std::io::Error::last_os_error());
            }
        }
        let to_loop = self.to_loop.clone();
        spawn_thread("session-signals", move || {
            let mut byte = 0u8;
            // SAFETY: reads one byte into `byte` from the pipe's read end, which this thread owns.
            while unsafe { libc::read(read_end, (&raw mut byte).cast(), 1) } == 1 {
                if to_loop.send(Message::Stop).is_err() {
                    return;
                }
            }
        });
        Ok(())
    }
}

/// The write end of the pipe the signal handler writes to.
static SIGNAL_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

extern "C" fn on_signal(signal: libc::c_int) {
    let fd = SIGNAL_PIPE.load(Ordering::SeqCst);
    let byte = signal as u8;
    // SAFETY: `write` is async-signal-safe; a full pipe or a closed one only loses this wake-up.
    unsafe { libc::write(fd, (&raw const byte).cast(), 1) };
}

/// Whether the other end of `stream` runs as the same user as the host. The socket's mode
/// already keeps others out; this is a second check that does not depend on file modes.
fn same_user(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut credentials = libc::ucred { pid: 0, uid: u32::MAX, gid: u32::MAX };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `credentials` and `length` describe a buffer of the size SO_PEERCRED fills.
    let read = unsafe {
        libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut credentials).cast(), &mut length)
    };
    // SAFETY: `geteuid` cannot fail.
    read == 0 && credentials.uid == unsafe { libc::geteuid() }
}

fn spawn_thread(name: &str, body: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().name(name.into()).spawn(body).expect("starting a thread");
}

/// The emulator's grid for a terminal of this size. The pixel size, when the client gave one,
/// tells it how large a cell is, which image protocols need.
fn grid(size: PtyGeometry) -> GridSize {
    let mut grid = GridSize::new(size.rows.max(1) as usize, size.cols.max(1) as usize);
    if size.pixel_width > 0 && size.pixel_height > 0 {
        grid.cell_width_px = (size.pixel_width as usize / grid.cols).max(1);
        grid.cell_height_px = (size.pixel_height as usize / grid.rows).max(1);
    }
    grid
}

/// Listen on `path`, in a directory and with a mode that only this user can use: the rules
/// the terminal's control socket follows too.
fn bind(path: &Path) -> Result<UnixListener> {
    let Some(dir) = path.parent() else { bail!("a socket needs a directory") };
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    if UnixStream::connect(path).is_ok() {
        bail!("a session with this name is already running");
    }
    // What is left of a host that was killed: nobody answers on it.
    std::fs::remove_file(path).ok();
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn read_output(mut output: Box<dyn Read + Send>, messages: SyncSender<Message>) {
    let mut buf = vec![0u8; CHUNK];
    loop {
        match output.read(&mut buf) {
            // On Linux the read fails with EIO once the program's side is closed.
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if messages.send(Message::Output(buf[..n].to_vec())).is_err() {
                    return;
                }
            }
        }
    }
    messages.send(Message::OutputEnded).ok();
}

fn write_input(mut input: Box<dyn Write + Send>, for_program: mpsc::Receiver<Vec<u8>>) {
    for bytes in for_program {
        if input.write_all(&bytes).and_then(|()| input.flush()).is_err() {
            return;
        }
    }
}

fn accept(listener: UnixListener, messages: SyncSender<Message>, stopping: Arc<AtomicBool>) {
    let mut id = 0u64;
    for stream in listener.incoming() {
        if stopping.load(Ordering::Relaxed) {
            return;
        }
        let Ok(stream) = stream else { continue };
        if !same_user(&stream) {
            continue;
        }
        let Ok(reading) = stream.try_clone() else { continue };
        stream.set_write_timeout(Some(WRITE_TIMEOUT)).ok();
        id += 1;
        if messages.send(Message::Connected(id, stream)).is_err() {
            return;
        }
        let messages = messages.clone();
        // One thread per connection: there is one client, and now and then someone asking.
        spawn_thread("session-client", move || read_client(id, reading, messages));
    }
}

fn read_client(id: u64, stream: UnixStream, messages: SyncSender<Message>) {
    let mut reader = BufReader::with_capacity(CHUNK, stream);
    loop {
        let message = match ClientMessage::read(&mut reader) {
            Ok(Some(said)) => Message::Said(id, said),
            Ok(None) => Message::Gone(id),
            Err(err) => Message::Garbled(id, err.to_string()),
        };
        let last = !matches!(message, Message::Said(..));
        if messages.send(message).is_err() || last {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_from_this_user_passes_the_peer_check() {
        let (a, _b) = UnixStream::pair().unwrap();
        assert!(same_user(&a));
    }
}
