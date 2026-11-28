//! A running tmux control-mode client: commands in, replies and notifications out.
//!
//! tmux is started as `tmux -C` with pipes for its input and output. `-CC`, the form meant for
//! terminals, refuses to start without one ("tcgetattr failed") and differs only in what it
//! does to that terminal: it switches echo and line editing off and wraps its output in an
//! escape sequence. On pipes there is nothing to switch off, no pseudo-terminal to own and no
//! limit on line length, and the protocol is the same. For a client that does sit behind a
//! terminal (`ssh -t host tmux -CC attach`), [`Session::from_streams`] takes any pair of byte
//! streams and the parser accepts the wrapping.
//!
//! One thread reads what tmux prints and turns it into [`Event`]s on a bounded channel; the
//! [`Session`] is the receiving end. Commands can be sent from anywhere through a [`Handle`].

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::commands::{self, check_single_command};
use crate::protocol::{Block, Message, Notification, Parser};
use crate::state::{self, PaneState, Snapshot};
use crate::{Error, PaneId};

/// Which tmux server to talk to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Server {
    /// The user's own server, on tmux's default socket.
    Default,
    /// A server of that name next to the default one (`tmux -L name`).
    Name(String),
    /// A server on that socket (`tmux -S path`). Unix sockets cannot have long paths, about
    /// 100 bytes; a relative path together with [`Config::cwd`] gets around that.
    Path(PathBuf),
}

/// Which session of that server to attach to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attach {
    /// Create a session, with the name given or one tmux picks.
    New { name: Option<String> },
    /// Attach to the session of that name, or to the most recently used one.
    Existing { name: Option<String> },
    /// Attach to the session of that name, creating it if it is not there (`new-session -A`).
    NewOrExisting { name: String },
}

/// How to start the tmux client.
#[derive(Debug, Clone)]
pub struct Config {
    /// The tmux program; `tmux` from `PATH` unless changed.
    pub program: PathBuf,
    pub server: Server,
    /// Read this file instead of the user's `tmux.conf` (`tmux -f`); only matters when this
    /// client is the one that starts the server.
    pub config_file: Option<PathBuf>,
    pub attach: Attach,
    /// Columns and rows for the first window of a session this client creates. Without it
    /// tmux uses its `default-size`, 80 by 24. It does not set the size of this client: send
    /// [`commands::client_size`] for that, also when attaching to an existing session.
    pub size: Option<(u32, u32)>,
    /// Variables set on top of the inherited environment. `TMUX` and `TMUX_PANE` are always
    /// removed: a terminal started from inside tmux is not a nested tmux client.
    pub env: Vec<(String, String)>,
    /// Working directory of the client, which a new session's panes start in.
    pub cwd: Option<PathBuf>,
    /// Called on the client's command before it starts, for what this crate leaves to the
    /// caller: the embedder uses it so that the tmux server, which the first client forks and
    /// which outlives the terminal, does not keep the terminal's open files.
    pub prepare: Option<fn(&mut Command)>,
}

impl Config {
    pub fn new(server: Server, attach: Attach) -> Self {
        Config { program: "tmux".into(), server, config_file: None, attach, size: None, env: Vec::new(), cwd: None, prepare: None }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        match &self.server {
            Server::Default => {}
            Server::Name(name) => {
                command.arg("-L").arg(name);
            }
            Server::Path(path) => {
                command.arg("-S").arg(path);
            }
        }
        if let Some(file) = &self.config_file {
            command.arg("-f").arg(file);
        }
        command.arg("-C");
        let size = |command: &mut Command| {
            if let Some((cols, rows)) = self.size {
                command.args(["-x", &cols.to_string(), "-y", &rows.to_string()]);
            }
        };
        match &self.attach {
            Attach::New { name } => {
                command.arg("new-session");
                if let Some(name) = name {
                    command.args(["-s", name]);
                }
                size(&mut command);
            }
            Attach::Existing { name } => {
                command.arg("attach-session");
                if let Some(name) = name {
                    // "=" asks for exactly this name; without it tmux also takes a prefix.
                    command.args(["-t", &format!("={name}")]);
                }
            }
            Attach::NewOrExisting { name } => {
                command.args(["new-session", "-A", "-s", name]);
                size(&mut command);
            }
        }
        command.env_remove("TMUX").env_remove("TMUX_PANE");
        command.envs(self.env.iter().map(|(key, value)| (key, value)));
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        if let Some(prepare) = self.prepare {
            prepare(&mut command);
        }
        command
    }
}

/// Names one command sent through a [`Handle`], so that its reply can be recognised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CommandId(u64);

impl fmt::Display for CommandId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// One thing that happened, in the order tmux reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// tmux finished a command. `id` names the command when this client sent it; it is `None`
    /// for the block tmux prints on attaching (if that one is not `ok`, attaching failed and
    /// its lines say why, for example `can't find session: work`) and for commands run by the
    /// user's hooks.
    Reply {
        id: Option<CommandId>,
        block: Block,
    },
    Notification(Notification),
    /// The tmux client has ended; always the last event. `stderr` is what it printed outside
    /// the protocol, which is normally nothing. Most failures are told within the protocol, as
    /// a failed first block or a reason on `%exit`; a tmux that cannot even start as a client
    /// (a socket path that is too long, say) explains itself here.
    Closed {
        stderr: String,
    },
}

/// What a [`Handle`] and the reader thread share.
struct Shared {
    writer: Mutex<Writer>,
    /// Commands sent and not yet answered, oldest first. tmux answers in the order it reads,
    /// so the next reply to a command of ours belongs to the front one.
    pending: Mutex<VecDeque<CommandId>>,
}

struct Writer {
    /// tmux's input; `None` once the client has ended or the session was dropped.
    stream: Option<Box<dyn Write + Send>>,
    next_id: u64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing is left half done under these locks, so a panic elsewhere does not spoil them.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// Close tmux's input. On end of input the tmux client detaches and exits.
    fn close(&self) {
        lock(&self.writer).stream = None;
    }
}

/// Sends commands to tmux. Cheap to clone and usable from any thread, so that the thread
/// which handles keystrokes does not have to be the one that waits for events.
#[derive(Clone)]
pub struct Handle {
    shared: Arc<Shared>,
}

impl Handle {
    /// Send one command; its reply arrives later as [`Event::Reply`] with the returned id.
    ///
    /// `command` must be exactly one tmux command on one line, as the functions in
    /// [`commands`] build them. tmux answers every command, in order, and that order is all
    /// there is to tell which reply belongs to which command. A line that would be answered
    /// twice or not at all is therefore refused with [`Error::InvalidCommand`]: line breaks,
    /// empty lines and comments, and several commands joined by `;`.
    ///
    /// One case cannot be caught here: commands that run further commands (`if-shell`,
    /// `source-file`, `run-shell -C`, `confirm-before`, `command-prompt`). tmux answers each of
    /// those too, which shifts every later reply. Do not send them through this client.
    pub fn send(&self, command: &str) -> Result<CommandId, Error> {
        Ok(self.send_all(&[command])?[0])
    }

    /// Send several commands in one write, which keeps them together: no command from another
    /// thread gets in between, and tmux, reading them in one go, runs them back to back.
    /// Either all are sent or, if one of them is not a valid single command, none.
    pub fn send_all<S: AsRef<str>>(&self, commands: &[S]) -> Result<Vec<CommandId>, Error> {
        let mut text = String::new();
        for command in commands {
            let command = command.as_ref();
            check_single_command(command).map_err(|why| Error::InvalidCommand(format!("{why}: {command:?}")))?;
            text.push_str(command);
            text.push('\n');
        }
        let mut writer = lock(&self.shared.writer);
        let Writer { stream, next_id } = &mut *writer;
        let Some(output) = stream else { return Err(Error::Closed) };
        let ids: Vec<CommandId> = (0..commands.len() as u64).map(|i| CommandId(*next_id + i)).collect();
        *next_id += ids.len() as u64;
        // Queued before the write: the reply may be read before `write_all` returns.
        lock(&self.shared.pending).extend(&ids);
        if let Err(error) = output.write_all(text.as_bytes()).and_then(|()| output.flush()) {
            // How much of it tmux got is unknown, so the pairing of replies is lost: stop here.
            *stream = None;
            lock(&self.shared.pending).retain(|id| !ids.contains(id));
            return Err(match error.kind() {
                io::ErrorKind::BrokenPipe => Error::Closed,
                _ => Error::Io(error),
            });
        }
        Ok(ids)
    }

    /// Type bytes into a pane, exactly as given (see [`commands::send_keys`]). Long input
    /// takes several commands, hence several ids; their replies are empty unless the pane is
    /// gone.
    pub fn send_keys(&self, pane: PaneId, bytes: &[u8]) -> Result<Vec<CommandId>, Error> {
        self.send_all(&commands::send_keys(pane, bytes))
    }
}

/// How many events may wait for the session's owner before the reader thread stops reading
/// from tmux. tmux then buffers on its side, and after a while pauses panes or drops the
/// client (see `pause-after`): a consumer that stops taking events is the slow reader tmux's
/// flow control is made for, and an unbounded queue here would hide it.
const EVENT_QUEUE: usize = 1024;

/// A tmux control-mode client and the events it produces.
///
/// The owner takes events with [`Session::next_event`], which also carry the replies to
/// commands sent with [`Session::send`] or through a [`Handle`]. [`Session::call`] and the
/// state helpers wait for a reply themselves; whatever else arrives in the meantime is kept
/// and handed out by `next_event` afterwards, in order.
///
/// Dropping the session closes tmux's input, on which the client detaches; the tmux session
/// and its programs keep running on the server.
pub struct Session {
    handle: Handle,
    events: Receiver<Event>,
    /// Events read while waiting for a reply, each with the position it had in the stream.
    backlog: VecDeque<(u64, Event)>,
    next_position: u64,
    /// The reader thread has delivered [`Event::Closed`]; nothing more will come.
    closed: bool,
    child: Option<Child>,
    /// How long [`Session::call`], [`Session::snapshot`], [`Session::pane_state`] and
    /// [`Session::detach`] wait for tmux before giving up with [`Error::Timeout`]. Ten seconds
    /// unless changed; tmux normally answers within a millisecond.
    pub reply_timeout: Duration,
}

impl Session {
    /// Start a tmux client in control mode as `config` describes.
    ///
    /// Success means the program was started. Whether it attached is told by the first
    /// events: a reply without an id (see [`Event::Reply`]) and, if all is well,
    /// `%session-changed`; otherwise an error block or a message on stderr, then
    /// [`Event::Closed`].
    pub fn spawn(config: &Config) -> Result<Session, Error> {
        let mut child = config
            .command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(Error::Spawn)?;
        let (input, output, stderr) = match (child.stdin.take(), child.stdout.take(), child.stderr.take()) {
            (Some(input), Some(output), Some(stderr)) => (input, output, stderr),
            _ => unreachable!("all three were asked for as pipes"),
        };
        // stderr has its own thread so that a tmux filling it cannot stall, and so that the
        // reader does not wait on it for ever should something else hold it open.
        let (stderr_tx, stderr_rx) = mpsc::channel();
        let collector = thread::Builder::new().name("st-tmux-stderr".into()).spawn(move || {
            let mut text = Vec::new();
            let _ = stderr.take(64 * 1024).read_to_end(&mut text);
            let _ = stderr_tx.send(String::from_utf8_lossy(&text).trim_end().to_owned());
        });
        let started = collector.and_then(|_| Self::start(output, input, Some(stderr_rx)));
        match started {
            Ok(mut session) => {
                session.child = Some(child);
                Ok(session)
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(Error::Spawn(error))
            }
        }
    }

    /// Speak the protocol over streams opened by someone else: `output` is what tmux prints,
    /// `input` what it reads. For a client reached some other way than a local child process,
    /// such as `ssh host tmux -CC attach` on a pseudo-terminal.
    pub fn from_streams(
        output: impl Read + Send + 'static,
        input: impl Write + Send + 'static,
    ) -> Result<Session, Error> {
        Self::start(output, input, None).map_err(Error::Spawn)
    }

    fn start(
        output: impl Read + Send + 'static,
        input: impl Write + Send + 'static,
        stderr: Option<Receiver<String>>,
    ) -> io::Result<Session> {
        let shared = Arc::new(Shared {
            writer: Mutex::new(Writer { stream: Some(Box::new(input)), next_id: 1 }),
            pending: Mutex::new(VecDeque::new()),
        });
        let (events_tx, events) = mpsc::sync_channel(EVENT_QUEUE);
        let for_reader = Arc::clone(&shared);
        thread::Builder::new()
            .name("st-tmux-reader".into())
            .spawn(move || read_events(output, &for_reader, &events_tx, stderr))?;
        Ok(Session {
            handle: Handle { shared },
            events,
            backlog: VecDeque::new(),
            next_position: 0,
            closed: false,
            child: None,
            reply_timeout: Duration::from_secs(10),
        })
    }

    /// A way to send commands that can be given to other threads.
    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }

    /// Send one command without waiting; see [`Handle::send`].
    pub fn send(&self, command: &str) -> Result<CommandId, Error> {
        self.handle.send(command)
    }

    /// Wait for the next event. After [`Event::Closed`] has been returned, every further call
    /// fails with [`Error::Closed`].
    pub fn next_event(&mut self) -> Result<Event, Error> {
        match self.next_event_until(None)? {
            Some(event) => Ok(event),
            None => unreachable!("without a deadline there is no timing out"),
        }
    }

    /// Wait for the next event, but no longer than `timeout`; `Ok(None)` when none came. A
    /// timeout of zero takes what is already there.
    pub fn next_event_timeout(&mut self, timeout: Duration) -> Result<Option<Event>, Error> {
        self.next_event_until(Some(Instant::now() + timeout))
    }

    fn next_event_until(&mut self, deadline: Option<Instant>) -> Result<Option<Event>, Error> {
        if let Some((_, event)) = self.backlog.pop_front() {
            return Ok(Some(event));
        }
        Ok(self.receive(deadline)?.map(|(_, event)| event))
    }

    /// Take the next event from the reader thread, with its position in the stream.
    fn receive(&mut self, deadline: Option<Instant>) -> Result<Option<(u64, Event)>, Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        let received = match deadline {
            None => self.events.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(deadline) => self.events.recv_timeout(deadline.saturating_duration_since(Instant::now())),
        };
        let event = match received {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => return Ok(None),
            // The reader thread always ends with `Closed`; this is for one that panicked.
            Err(RecvTimeoutError::Disconnected) => {
                self.closed = true;
                return Err(Error::Closed);
            }
        };
        if matches!(event, Event::Closed { .. }) {
            self.closed = true;
        }
        let position = self.next_position;
        self.next_position += 1;
        Ok(Some((position, event)))
    }

    /// Wait for the reply to one command, keeping every other event for later.
    fn wait_reply(&mut self, id: CommandId) -> Result<(u64, Block), Error> {
        let is_reply = |event: &Event| matches!(event, Event::Reply { id: Some(found), .. } if *found == id);
        if let Some(at) = self.backlog.iter().position(|(_, event)| is_reply(event))
            && let Some((position, Event::Reply { block, .. })) = self.backlog.remove(at)
        {
            return Ok((position, block));
        }
        let deadline = Instant::now() + self.reply_timeout;
        loop {
            match self.receive(Some(deadline))? {
                None => return Err(Error::Timeout),
                Some((position, Event::Reply { id: Some(found), block })) if found == id => {
                    return Ok((position, block));
                }
                Some((position, event)) => {
                    let ended = matches!(event, Event::Closed { .. });
                    self.backlog.push_back((position, event));
                    if ended {
                        return Err(Error::Closed);
                    }
                }
            }
        }
    }

    /// Send one command and wait for its reply. `Err(Error::Command)` when tmux refused it.
    ///
    /// Events that arrive before the reply are not lost: `next_event` returns them afterwards.
    /// They were all sent by tmux before the reply, which matters to a caller that keeps
    /// state: what the reply says is newer than what those events say.
    pub fn call(&mut self, command: &str) -> Result<Block, Error> {
        let id = self.send(command)?;
        let (_, block) = self.wait_reply(id)?;
        if block.ok { Ok(block) } else { Err(Error::Command { command: command.to_owned(), message: block.text() }) }
    }

    /// Everything needed to draw the session as it is now: its windows with their layouts and,
    /// for every pane, the cursor, modes and text, with up to `history_lines` lines of
    /// scrollback each.
    ///
    /// Meant to be called once, right after attaching (and after [`commands::client_size`], so
    /// that panes are captured at the size they will be shown at). The session keeps changing
    /// while the snapshot is taken, and notifications about that are queued as usual; apply
    /// them to the snapshot in order. They can repeat what the snapshot already holds, never
    /// contradict it for long: treat a `%window-add` for a known window or a `%layout-change`
    /// to the layout already in place as nothing new. Pane output is the exception, since
    /// writing the same bytes twice would spoil the screen, so that is taken care of here: of
    /// each captured pane's `%output`, only what tmux sent after the capture is left in the
    /// queue.
    pub fn snapshot(&mut self, history_lines: u32) -> Result<Snapshot, Error> {
        let session_command = state::session_command();
        let windows_command = commands::list_windows();
        let ids = self.handle.send_all(&[&session_command, &windows_command])?;
        let (session, session_name) = state::parse_session(&self.checked_reply(ids[0], &session_command)?)?;
        let windows = state::parse_windows(&self.checked_reply(ids[1], &windows_command)?)?;

        let pane_ids: Vec<PaneId> =
            windows.iter().flat_map(|window| window.layout.panes()).map(|geometry| geometry.pane).collect();
        let mut panes = Vec::with_capacity(pane_ids.len());
        for state in self.pane_states(&pane_ids, history_lines)? {
            match state {
                Ok(state) => panes.push(state),
                // The pane closed between the listing and the capture.
                Err(Error::Command { .. }) => {}
                Err(other) => return Err(other),
            }
        }
        Ok(Snapshot { session, session_name, windows, panes })
    }

    /// The state of one pane, as in [`Session::snapshot`]: for a pane that appeared later (a
    /// split, a new window) or one tmux had paused. As there, `%output` of the pane that was
    /// queued but is already part of the captured text is removed from the queue.
    pub fn pane_state(&mut self, pane: PaneId, history_lines: u32) -> Result<PaneState, Error> {
        match self.pane_states(&[pane], history_lines)?.pop() {
            Some(state) => state,
            None => unreachable!("one pane asked for, one answer"),
        }
    }

    /// The outer error is the connection failing; the inner ones are per pane.
    fn pane_states(&mut self, panes: &[PaneId], history_lines: u32) -> Result<Vec<Result<PaneState, Error>>, Error> {
        // Ask for everything first, one write per pane, then read the answers.
        let mut sent = Vec::with_capacity(panes.len());
        for pane in panes {
            sent.push(self.handle.send_all(&PaneState::commands(*pane, history_lines))?);
        }
        let mut states = Vec::with_capacity(panes.len());
        for (pane, ids) in panes.iter().zip(sent) {
            let mut replies = Vec::with_capacity(ids.len());
            let mut captured_at = 0;
            for id in ids {
                let (position, block) = self.wait_reply(id)?;
                // The screen capture is the last of them.
                captured_at = position;
                replies.push(block);
            }
            let state = PaneState::from_replies(*pane, history_lines, &replies);
            if state.is_ok() {
                self.backlog.retain(|(position, event)| {
                    let from_this_pane = matches!(
                        event,
                        Event::Notification(output) if output.pane_output().is_some_and(|(from, _)| from == *pane)
                    );
                    !(from_this_pane && *position < captured_at)
                });
            }
            states.push(state);
        }
        Ok(states)
    }

    fn checked_reply(&mut self, id: CommandId, command: &str) -> Result<Block, Error> {
        let (_, block) = self.wait_reply(id)?;
        if block.ok { Ok(block) } else { Err(Error::Command { command: command.to_owned(), message: block.text() }) }
    }

    /// Detach from the tmux session, which keeps running, and wait for the client to end.
    /// Events still queued are discarded; to see them, send [`commands::detach`] and keep
    /// reading until [`Event::Closed`] instead.
    pub fn detach(mut self) -> Result<(), Error> {
        match self.send(&commands::detach()) {
            Ok(_) => {}
            Err(Error::Closed) => return Ok(()),
            Err(other) => return Err(other),
        }
        let deadline = Instant::now() + self.reply_timeout;
        loop {
            match self.receive(Some(deadline)) {
                Ok(Some((_, Event::Closed { .. }))) | Err(Error::Closed) => return Ok(()),
                Ok(Some(_)) => {}
                Ok(None) => return Err(Error::Timeout),
                Err(other) => return Err(other),
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // End of input makes the tmux client detach and exit. Handles that are still around
        // get `Error::Closed` from now on.
        self.handle.shared.close();
        // Let go of the events too: a reader thread waiting to hand one over then stops and
        // closes tmux's output, so that tmux cannot be stuck writing to us.
        self.events = mpsc::sync_channel(0).1;
        let Some(mut child) = self.child.take() else { return };
        let give_up = Instant::now() + Duration::from_secs(2);
        loop {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) if Instant::now() < give_up => thread::sleep(Duration::from_millis(5)),
                // Only ever the client process this session started; the server is another
                // process and is left alone.
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
            }
        }
    }
}

/// The reader thread: bytes from tmux in, events out, until tmux closes its output or the
/// session is dropped.
fn read_events(mut output: impl Read, shared: &Shared, events: &SyncSender<Event>, stderr: Option<Receiver<String>>) {
    let mut parser = Parser::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = match output.read(&mut buffer) {
            // A pseudo-terminal reports the other side closing as an error (EIO), a pipe as a
            // read of nothing.
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        for message in parser.feed(&buffer[..read]) {
            let event = match message {
                Message::Block(block) => {
                    // Blocks from the attach command and from hooks are nobody's reply.
                    let id = if block.is_reply_to_this_client() { lock(&shared.pending).pop_front() } else { None };
                    Event::Reply { id, block }
                }
                Message::Notification(notification) => Event::Notification(notification),
            };
            if events.send(event).is_err() {
                return;
            }
        }
    }
    shared.close();
    // The process is ending, so its stderr is about to close; do not wait long for it.
    let stderr = stderr.and_then(|text| text.recv_timeout(Duration::from_millis(500)).ok()).unwrap_or_default();
    let _ = events.send(Event::Closed { stderr });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SessionId, WindowId};
    use std::io::{BufRead, BufReader};

    /// A session talking to a stand-in for tmux: it prints `greeting`, then for every command
    /// line it reads whatever `respond` returns for it. `respond` gets a counter to use as the
    /// command number. The stand-in ends, closing its output as tmux does, after printing
    /// `%exit`, when `respond` returns `None`, or when the session closes its input.
    fn fake_tmux(greeting: &str, mut respond: impl FnMut(u64, &str) -> Option<String> + Send + 'static) -> Session {
        let (session_reads, mut tmux_writes) = io::pipe().unwrap();
        let (tmux_reads, session_writes) = io::pipe().unwrap();
        let greeting = greeting.to_owned();
        thread::spawn(move || {
            if tmux_writes.write_all(greeting.as_bytes()).is_err() || greeting.ends_with("%exit\n") {
                return;
            }
            for (number, line) in BufReader::new(tmux_reads).lines().enumerate() {
                let Ok(line) = line else { break };
                let Some(answer) = respond(number as u64, &line) else { break };
                if tmux_writes.write_all(answer.as_bytes()).is_err() || answer.ends_with("%exit\n") {
                    break;
                }
            }
        });
        let mut session = Session::from_streams(session_reads, session_writes).unwrap();
        session.reply_timeout = Duration::from_secs(5);
        session
    }

    /// Answers every command with its own text, as a real tmux answers `display-message -p`.
    fn echo(number: u64, line: &str) -> Option<String> {
        Some(format!("%begin 1 {number} 1\n{line}\n%end 1 {number} 1\n"))
    }

    fn reply_text(event: &Event) -> (Option<CommandId>, String) {
        match event {
            Event::Reply { id, block } => (*id, block.text()),
            other => panic!("not a reply: {other:?}"),
        }
    }

    #[test]
    fn replies_come_back_with_the_id_of_their_command() {
        let mut session = fake_tmux("", echo);
        let first = session.send("list-windows").unwrap();
        let second = session.send("list-panes").unwrap();
        let third = session.handle().send("show-options").unwrap();
        assert!(first < second && second < third);
        assert_eq!(reply_text(&session.next_event().unwrap()), (Some(first), "list-windows".into()));
        assert_eq!(reply_text(&session.next_event().unwrap()), (Some(second), "list-panes".into()));
        assert_eq!(reply_text(&session.next_event().unwrap()), (Some(third), "show-options".into()));
    }

    #[test]
    fn the_block_printed_on_attaching_belongs_to_no_command() {
        let greeting = "%begin 1 0 0\n%end 1 0 0\n%session-changed $1 work\n";
        // A hook of the user's runs after our command and prints a block of its own.
        let mut session = fake_tmux(greeting, |number, line| {
            Some(format!("%begin 1 {number} 1\n{line}\n%end 1 {number} 1\n%begin 1 99 0\nfrom a hook\n%end 1 99 0\n"))
        });
        let id = session.send("split-window").unwrap();
        assert_eq!(reply_text(&session.next_event().unwrap()), (None, String::new()));
        assert_eq!(
            session.next_event().unwrap(),
            Event::Notification(Notification::SessionChanged { session: SessionId(1), name: "work".into() })
        );
        assert_eq!(reply_text(&session.next_event().unwrap()), (Some(id), "split-window".into()));
        assert_eq!(reply_text(&session.next_event().unwrap()), (None, "from a hook".into()));
    }

    #[test]
    fn call_returns_the_reply_and_keeps_what_came_before_it() {
        let mut session = fake_tmux("%window-add @1\n", |number, line| {
            Some(format!("%window-add @2\n%begin 1 {number} 1\n{line}\n%end 1 {number} 1\n%window-add @3\n"))
        });
        let earlier = session.send("first").unwrap();
        assert_eq!(session.call("second").unwrap().text(), "second");
        // Everything else is still there, in tmux's order.
        let window = |n| Event::Notification(Notification::WindowAdd { window: WindowId(n) });
        assert_eq!(session.next_event().unwrap(), window(1));
        assert_eq!(session.next_event().unwrap(), window(2));
        assert_eq!(reply_text(&session.next_event().unwrap()), (Some(earlier), "first".into()));
        assert_eq!(session.next_event().unwrap(), window(3));
        assert_eq!(session.next_event().unwrap(), window(2));
        assert_eq!(session.next_event().unwrap(), window(3));
        assert_eq!(session.next_event_timeout(Duration::from_millis(20)).unwrap(), None);
    }

    #[test]
    fn a_refused_command_is_an_error_with_tmuxs_words() {
        let mut session =
            fake_tmux("", |number, _| Some(format!("%begin 1 {number} 1\ncan't find pane: %9\n%error 1 {number} 1\n")));
        let error = session.call("kill-pane -t %9").unwrap_err();
        assert!(
            matches!(&error, Error::Command { command, message }
                if command == "kill-pane -t %9" && message == "can't find pane: %9"),
            "{error}"
        );
        // Sent without waiting, the refusal is an ordinary reply that is not `ok`.
        let id = session.send("kill-pane -t %9").unwrap();
        assert!(
            matches!(session.next_event().unwrap(), Event::Reply { id: Some(found), block } if found == id && !block.ok)
        );
    }

    #[test]
    fn lines_that_are_not_one_command_never_reach_tmux() {
        let mut session = fake_tmux("", echo);
        for line in ["", "  ", "# comment", "list-windows\nlist-panes", "list-windows ; list-panes"] {
            assert!(matches!(session.send(line), Err(Error::InvalidCommand(_))), "{line:?}");
        }
        // One bad line holds back the whole batch.
        assert!(matches!(session.handle().send_all(&["list-windows", ""]), Err(Error::InvalidCommand(_))));
        assert_eq!(session.call("list-windows").unwrap().text(), "list-windows", "nothing was sent before this");
        assert_eq!(session.handle().send_all::<&str>(&[]).unwrap(), []);
    }

    #[test]
    fn a_batch_is_written_in_order_and_long_input_is_split() {
        let mut session = fake_tmux("", echo);
        let ids = session.handle().send_all(&["one", "two", "three"]).unwrap();
        for (id, text) in ids.iter().zip(["one", "two", "three"]) {
            assert_eq!(reply_text(&session.next_event().unwrap()), (Some(*id), text.into()));
        }
        let ids = session.handle().send_keys(PaneId(4), &[b'a'; 1500]).unwrap();
        assert_eq!(ids.len(), 2);
        let (_, first) = reply_text(&session.next_event().unwrap());
        let (_, second) = reply_text(&session.next_event().unwrap());
        assert!(first.starts_with("send-keys -t %4 -H 61 61") && second.starts_with("send-keys -t %4 -H 61"));
        assert_eq!(first.matches(" 61").count() + second.matches(" 61").count(), 1500);
    }

    #[test]
    fn when_tmux_ends_the_last_event_says_so_and_nothing_can_be_sent() {
        let mut session = fake_tmux("%exit\n", |_, _| None);
        let handle = session.handle();
        assert_eq!(session.next_event().unwrap(), Event::Notification(Notification::Exit { reason: None }));
        assert_eq!(session.next_event().unwrap(), Event::Closed { stderr: String::new() });
        assert!(matches!(session.next_event(), Err(Error::Closed)));
        assert!(matches!(session.next_event_timeout(Duration::ZERO), Err(Error::Closed)));
        assert!(matches!(session.send("list-windows"), Err(Error::Closed)));
        assert!(matches!(handle.send("list-windows"), Err(Error::Closed)));
        assert!(matches!(session.call("list-windows"), Err(Error::Closed)));
    }

    #[test]
    fn waiting_for_a_reply_ends_when_tmux_does() {
        let mut session = fake_tmux("", |_, _| None);
        assert!(matches!(session.call("list-windows"), Err(Error::Closed)));
        // What was read on the way is still handed out, the end included.
        assert!(matches!(session.next_event(), Ok(Event::Closed { .. })));
        assert!(matches!(session.next_event(), Err(Error::Closed)));
    }

    #[test]
    fn a_reply_that_does_not_come_is_a_timeout_not_a_hang() {
        let mut session = fake_tmux("", |_, _| Some(String::new()));
        session.reply_timeout = Duration::from_millis(50);
        assert!(matches!(session.call("list-windows"), Err(Error::Timeout)));
    }

    #[test]
    fn a_handle_outlives_the_session_but_cannot_send() {
        let session = fake_tmux("", echo);
        let handle = session.handle();
        drop(session);
        assert!(matches!(handle.send("list-windows"), Err(Error::Closed)));
    }

    #[test]
    fn detaching_sends_the_command_and_waits_for_the_end() {
        let session = fake_tmux("%output %1 still busy\n", |number, line| {
            assert_eq!(line, "detach-client");
            Some(format!("%begin 1 {number} 1\n%end 1 {number} 1\n%exit\n"))
        });
        session.detach().unwrap();
    }

    const PANE_LINE: &str = "%5 @0 1 80 24 3 1 0 0 4294967295 4294967295 1 0 0 0 0 0 0 0 host";

    /// Stands in for tmux answering `PaneState::commands`: output of the pane is sent before
    /// and after each reply, numbered in the order sent.
    fn pane_state_tmux() -> Session {
        let mut sent = 0;
        fake_tmux("%output %5 0\n%output %6 other pane\n", move |number, line| {
            let body = if line.starts_with("display-message") {
                PANE_LINE.to_owned()
            } else if line.ends_with("-a -q -t %5") {
                String::new()
            } else {
                "$ ls\nfile".to_owned()
            };
            sent += 1;
            let before = sent;
            sent += 1;
            let after = sent;
            let newline = if body.is_empty() { "" } else { "\n" };
            let reply = format!("%begin 1 {number} 1\n{body}{newline}%end 1 {number} 1\n");
            Some(format!("%output %5 {before}\n{reply}%extended-output %5 0 : {after}\n"))
        })
    }

    #[test]
    fn output_already_in_a_captured_screen_is_not_delivered_again() {
        let mut session = pane_state_tmux();
        let state = session.pane_state(PaneId(5), 0).unwrap();
        assert_eq!(state.info.id, PaneId(5));
        assert_eq!(state.screen, [b"$ ls".to_vec(), b"file".to_vec()]);
        assert_eq!(state.saved_screen, None);

        // Three commands were answered, with output numbered 0 to 6 around them. The screen
        // capture was the third reply, so 0 to 5 are part of it; 6 came after.
        assert_eq!(
            session.next_event().unwrap(),
            Event::Notification(Notification::Output { pane: PaneId(6), data: b"other pane".to_vec() }),
            "another pane's output is not touched"
        );
        assert_eq!(
            session.next_event().unwrap(),
            Event::Notification(Notification::ExtendedOutput { pane: PaneId(5), age_ms: 0, data: b"6".to_vec() })
        );
        assert_eq!(session.next_event_timeout(Duration::from_millis(20)).unwrap(), None);
    }

    #[test]
    fn a_pane_that_is_gone_fails_alone_and_loses_no_events() {
        let mut session = fake_tmux("%output %5 kept\n", |number, _| {
            Some(format!("%begin 1 {number} 1\ncan't find pane: %5\n%error 1 {number} 1\n"))
        });
        assert!(matches!(session.pane_state(PaneId(5), 100), Err(Error::Command { .. })));
        assert_eq!(
            session.next_event().unwrap(),
            Event::Notification(Notification::Output { pane: PaneId(5), data: b"kept".to_vec() })
        );
    }

    #[test]
    fn the_command_line_names_the_server_and_the_session() {
        let args = |config: &Config| -> Vec<String> {
            config.command().get_args().map(|arg| arg.to_string_lossy().into_owned()).collect()
        };
        let mut config = Config::new(Server::Path("/run/user/1000/st/sock".into()), Attach::New { name: None });
        assert_eq!(args(&config), ["-S", "/run/user/1000/st/sock", "-C", "new-session"]);

        config.config_file = Some("/dev/null".into());
        config.size = Some((120, 40));
        config.attach = Attach::New { name: Some("work".into()) };
        assert_eq!(
            args(&config),
            [
                "-S",
                "/run/user/1000/st/sock",
                "-f",
                "/dev/null",
                "-C",
                "new-session",
                "-s",
                "work",
                "-x",
                "120",
                "-y",
                "40"
            ]
        );

        config.attach = Attach::NewOrExisting { name: "work".into() };
        assert_eq!(args(&config)[5..], ["new-session", "-A", "-s", "work", "-x", "120", "-y", "40"]);

        let existing = Config::new(Server::Name("st-test".into()), Attach::Existing { name: Some("work".into()) });
        assert_eq!(args(&existing), ["-L", "st-test", "-C", "attach-session", "-t", "=work"]);
        let latest = Config::new(Server::Default, Attach::Existing { name: None });
        assert_eq!(args(&latest), ["-C", "attach-session"]);

        // A terminal started inside tmux must not look like a nested client.
        let removed: Vec<_> =
            latest.command().get_envs().filter(|(_, value)| value.is_none()).map(|(key, _)| key.to_owned()).collect();
        assert_eq!(removed, ["TMUX", "TMUX_PANE"]);
    }

    #[test]
    fn a_program_that_cannot_be_started_is_reported() {
        let mut config = Config::new(Server::Name("st-tmux-never-started".into()), Attach::New { name: None });
        config.program = "/nonexistent/st-tmux-test/tmux".into();
        assert!(matches!(Session::spawn(&config), Err(Error::Spawn(_))));
    }
}
