//! Sessions end to end: real `sthost` processes running real programs on real PTYs, and
//! clients that talk to them over their sockets. Nothing here needs a display.
//!
//! Every test has a runtime directory of its own and gives its programs that directory as
//! their home, so nothing of the user's is read or written. A host is killed when its test
//! ends, however it ends, and every program is one that ends by itself within a minute or two
//! should the test process be killed before it can do that.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use st_core::{Color, Emulator, GridSize};
use st_session::protocol::{ClientMessage, HostMessage};
use st_session::{Command, Control, DetachReason, Event, HostConfig, PtyGeometry, SessionInfo, Snapshot};

/// How long anything may take before the test gives up. Generous: the machine may be busy.
const PATIENCE: Duration = Duration::from_secs(30);

const STHOST: &str = env!("CARGO_BIN_EXE_sthost");

/// Counts up for two minutes at most, twenty times a second.
const TICKS: &str = "i=0; while [ $i -lt 2400 ]; do i=$((i+1)); echo tick $i; sleep 0.05; done";

/// A runtime directory of this test's own. Its path is short: a socket's path has to fit in
/// about a hundred bytes, and a temporary directory can be deeper than that.
struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let base = Some(std::env::temp_dir()).filter(|dir| dir.as_os_str().len() <= 24).unwrap_or("/tmp".into());
        let dir = base.join(format!("sts-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        Self { dir }
    }

    fn sessions(&self) -> PathBuf {
        st_session::sessions_dir_in(&self.dir)
    }

    fn socket(&self, id: &str) -> PathBuf {
        st_session::socket_in(&self.sessions(), id).unwrap()
    }

    /// What a program started here sees of the world: this directory, and nothing of the user's.
    fn environment(&self) -> Vec<(String, String)> {
        let dir = self.dir.to_str().unwrap().to_string();
        vec![
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("HOME".into(), dir.clone()),
            ("XDG_RUNTIME_DIR".into(), dir),
            ("LANG".into(), "C.UTF-8".into()),
        ]
    }

    /// Start `sthost` for a session called `id` that runs `program`, and wait until it answers.
    fn host(&self, id: &str, options: &[&str], program: &[&str]) -> RunningHost {
        let mut sthost = std::process::Command::new(STHOST);
        sthost.env_clear().envs(self.environment());
        sthost.args(["--id", id]).args(options).arg("--").args(program);
        sthost.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::inherit());
        let mut host = RunningHost { child: sthost.spawn().unwrap(), socket: self.socket(id) };
        let started = Instant::now();
        while st_session::info_at(&host.socket).is_err() {
            assert!(host.child.try_wait().unwrap().is_none(), "the host ended before it was ready");
            assert!(started.elapsed() < PATIENCE, "the host never answered");
            std::thread::sleep(Duration::from_millis(5));
        }
        host
    }

    /// A host that runs a shell script.
    fn script(&self, id: &str, script: &str) -> RunningHost {
        self.host(id, &[], &["/bin/sh", "-c", script])
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

/// A host process that is killed when the test is done with it, passed or failed.
struct RunningHost {
    child: Child,
    socket: PathBuf,
}

impl RunningHost {
    fn info(&self) -> SessionInfo {
        st_session::info_at(&self.socket).unwrap()
    }

    fn is_running(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }

    /// Wait for the host to end by itself; its exit status.
    fn ended(&mut self) -> i32 {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code().expect("the host was not killed by a signal");
            }
            assert!(started.elapsed() < PATIENCE, "the host is still running");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for RunningHost {
    fn drop(&mut self) {
        // Closing the PTY hangs up the program, as closing a terminal window does.
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

fn process_exists(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// Wait until `condition` holds.
fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < PATIENCE, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What a terminal window would be: a connection to the host and an emulator fed from it.
struct Client {
    events: Receiver<Result<Event, String>>,
    control: Control,
    emulator: Emulator,
    snapshots: Vec<Snapshot>,
    exited: Option<u32>,
    detached: Option<DetachReason>,
    /// The host has closed the connection, or the reading failed (then this says how).
    closed: Option<Result<(), String>>,
}

impl Client {
    fn attach(socket: &Path, size: Option<PtyGeometry>) -> Self {
        let (mut events, control) = st_session::attach_at(socket, size).unwrap().split();
        let (sender, receiver) = mpsc::channel();
        // Reading blocks, so it has a thread of its own, as it would in a window.
        std::thread::spawn(move || {
            loop {
                let event = events.next_event().map_err(|err| format!("{err:#}")).transpose();
                let Some(event) = event else { return };
                if sender.send(event).is_err() {
                    return;
                }
            }
        });
        Self {
            events: receiver,
            control,
            emulator: Emulator::new(GridSize::new(24, 80), Box::new(std::io::sink())),
            snapshots: Vec::new(),
            exited: None,
            detached: None,
            closed: None,
        }
    }

    /// Take events as they come until `done` holds.
    #[track_caller]
    fn until(&mut self, what: &str, done: impl Fn(&Client) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !done(self) {
            assert!(self.closed.is_none(), "the connection closed ({:?}) before: {what}\n{}", self.closed, self.text());
            match self.events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Ok(Event::Snapshot(snapshot))) => {
                    // A snapshot replaces what was shown. A new emulator makes sure nothing
                    // of the old one can make the comparison pass.
                    self.emulator =
                        Emulator::new(GridSize::new(snapshot.rows, snapshot.cols), Box::new(std::io::sink()));
                    self.emulator.feed(&snapshot.bytes);
                    self.snapshots.push(snapshot);
                }
                Ok(Ok(Event::Output(bytes))) => self.emulator.feed(&bytes),
                Ok(Ok(Event::Exited(code))) => self.exited = Some(code),
                Ok(Ok(Event::Detached(reason))) => self.detached = Some(reason),
                Ok(Err(err)) => self.closed = Some(Err(err)),
                Err(RecvTimeoutError::Disconnected) => self.closed = Some(Ok(())),
                Err(RecvTimeoutError::Timeout) => panic!("never happened: {what}\n{}", self.text()),
            }
        }
    }

    /// Everything the emulator holds, history included, as text.
    fn text(&self) -> String {
        self.emulator.tail_text(100_000)
    }

    fn type_text(&self, text: &str) {
        self.control.input(text.as_bytes()).unwrap();
    }

    /// The number of the newest "tick N" line.
    fn last_tick(&self) -> u32 {
        self.text().lines().filter_map(|line| line.strip_prefix("tick ")?.parse().ok()).max().unwrap_or(0)
    }

    /// Leave the session and wait for the host to confirm it. The emulator keeps what it showed.
    fn detach(&mut self) {
        self.control.detach().unwrap();
        self.until("the host confirms the detach", |c| c.detached.is_some());
        assert_eq!(self.detached, Some(DetachReason::Requested));
    }
}

#[test]
fn a_program_in_a_host_can_be_attached_to_and_typed_at() {
    let sandbox = Sandbox::new();
    let host = sandbox.host("shell", &[], &["/bin/sh"]);
    let mut client = Client::attach(&host.socket, None);
    client.until("the snapshot", |c| !c.snapshots.is_empty());
    assert_eq!((client.snapshots[0].rows, client.snapshots[0].cols), (24, 80));

    client.type_text("echo answer-$((6*7))\n");
    client.until("the shell answers", |c| c.text().contains("answer-42"));
    let info = host.info();
    assert!(info.attached);
    assert_eq!((info.id.as_str(), info.command.as_str()), ("shell", "/bin/sh"));
}

#[test]
fn the_socket_is_the_users_alone() {
    let sandbox = Sandbox::new();
    let host = sandbox.script("private", "sleep 60");
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&host.socket), 0o600);
    assert_eq!(mode(&sandbox.sessions()), 0o700);
}

#[test]
fn the_program_keeps_running_and_printing_while_nobody_is_attached() {
    let sandbox = Sandbox::new();
    let mut host = sandbox.script("ticker", TICKS);
    let program = host.info().program_pid.expect("the program has a process id");

    let mut first = Client::attach(&host.socket, None);
    first.until("a few ticks", |c| c.last_tick() >= 3);
    let seen = first.last_tick();
    first.detach();

    std::thread::sleep(Duration::from_millis(500));
    assert!(host.is_running() && process_exists(program));
    assert!(!host.info().attached);

    // What was printed meanwhile is in the snapshot: ten ticks in half a second, less a margin.
    let mut second = Client::attach(&host.socket, None);
    second.until("the snapshot", |c| !c.snapshots.is_empty());
    let caught_up = second.last_tick();
    assert!(caught_up >= seen + 5, "tick {seen} before the detach, tick {caught_up} in the snapshot");
    // And the ticks before the detach are still there, as history or on screen.
    assert!(second.text().contains("tick 1\ntick 2\ntick 3\n"));

    // After the snapshot the output goes on live, with nothing missing in between.
    second.until("more ticks", |c| c.last_tick() >= caught_up + 3);
    let ticks: Vec<u32> =
        second.text().lines().filter_map(|line| line.strip_prefix("tick ")?.parse().ok()).collect();
    assert_eq!(ticks, (1..=ticks.len() as u32).collect::<Vec<_>>(), "every tick once, in order");
}

#[test]
fn an_emulator_fed_the_snapshot_shows_what_the_host_shows() {
    let sandbox = Sandbox::new();
    // History in colour, attributes, wide characters, a wrapped line, a cursor moved back up,
    // and a title: printed once the test says go, so that a client can watch it happen.
    let script = r#"read go
i=1; while [ $i -le 3000 ]; do printf 'line %d \033[3%dmcolour\033[0m\n' $i $((i % 8)); i=$((i+1)); done
printf '\033[1;38;2;10;20;30;48;5;200mbold truecolour\033[0m plain \033[4;31munder red\033[0m\n'
printf 'wide 日本語 and a line that has to wrap because it is longer than the eighty columns of this terminal\n'
printf '\033]2;the title\007'
printf '\033[5;11H\033[7mhere\033[0m'
sleep 60"#;
    let host = sandbox.script("picture", script);

    // The first client is attached from the start. Its emulator is fed every byte the host's
    // is, so it shows what the host's shows.
    let mut watcher = Client::attach(&host.socket, None);
    watcher.until("the snapshot", |c| !c.snapshots.is_empty());
    watcher.type_text("\n");
    watcher.until("the picture is drawn", |c| c.emulator.row_text(4).contains("here"));
    watcher.detach();

    // The second gets it all as a snapshot.
    let mut late = Client::attach(&host.socket, None);
    late.until("the snapshot", |c| !c.snapshots.is_empty());
    let snapshot = &late.snapshots[0];
    let (watched, rebuilt) = (&watcher.emulator, &late.emulator);

    for y in 0..24 {
        assert_eq!(rebuilt.row_text(y), watched.row_text(y), "row {y}");
    }
    assert_eq!(rebuilt.row_text(4), "line 2985 hereur", "written over a row that was there");
    // Long enough to have come in several frames.
    assert!(snapshot.bytes.len() > 64 * 1024, "only {} bytes", snapshot.bytes.len());
    assert_eq!(rebuilt.tail_text(100_000), watched.tail_text(100_000));
    assert_eq!(rebuilt.scrollback_len(), watched.scrollback_len());
    assert_eq!(snapshot.history_rows, watched.scrollback_len());
    assert!(!snapshot.alt_screen);

    // Colours and attributes: a few cells by hand, then every cell of the screen at once
    // (a frame is what the renderer draws: resolved colours, bold, underline, reverse, cursor).
    let row = (0..24).find(|&y| rebuilt.row_text(y).starts_with("bold truecolour")).expect("the bold row is on screen");
    let bold = rebuilt.cell(0, row).unwrap();
    assert_eq!((bold.fg, bold.bg), (Color::Rgb(10, 20, 30), Color::Palette(200)));
    assert_eq!(rebuilt.cell(22, row).unwrap().fg, Color::Palette(1), "the underlined red text");
    assert_eq!(rebuilt.cell(10, 0).unwrap().fg, Color::Palette(5), "the colour of line 2981");
    assert_eq!(rebuilt.cell(10, 0), watched.cell(10, 0));
    let wide = rebuilt.cell(5, row + 1).unwrap();
    assert_eq!((wide.text.as_str(), wide.width), ("日", 2));
    assert_eq!(rebuilt.frame(0), watched.frame(0));
    assert_eq!(rebuilt.frame(50), watched.frame(50), "and fifty rows back in the history");

    // The cursor: where the watcher has it, where the snapshot says, where the host says.
    assert_eq!(rebuilt.cursor(), watched.cursor());
    assert_eq!(rebuilt.cursor(), snapshot.cursor);
    let info = host.info();
    assert_eq!((info.cursor_x as usize, info.cursor_y as usize), (14, 4));
    assert_eq!((rebuilt.cursor().x, rebuilt.cursor().y), (14, 4));
    assert_eq!((rebuilt.title(), info.title.as_str()), ("the title", "the title"));
}

#[test]
fn resizing_reaches_the_program() {
    let sandbox = Sandbox::new();
    let host = sandbox.host("sized", &[], &["/bin/sh"]);
    // A size given when attaching is in force before the snapshot is taken.
    let mut client = Client::attach(&host.socket, Some(PtyGeometry::new(30, 100)));
    client.until("the snapshot", |c| !c.snapshots.is_empty());
    assert_eq!((client.snapshots[0].rows, client.snapshots[0].cols), (30, 100));
    client.type_text("stty size\n");
    client.until("the program sees 30 x 100", |c| c.text().contains("\n30 100\n"));

    client.control.resize(PtyGeometry { rows: 40, cols: 120, pixel_width: 960, pixel_height: 640 }).unwrap();
    client.emulator.resize(GridSize::new(40, 120));
    client.type_text("stty size\n");
    client.until("the program sees 40 x 120", |c| c.text().contains("\n40 120\n"));
    let info = host.info();
    assert_eq!((info.rows, info.cols), (40, 120));
}

#[test]
fn the_exit_code_reaches_an_attached_client_and_the_host_cleans_up() {
    let sandbox = Sandbox::new();
    let mut host = sandbox.script("leaver", "read line; echo leaving; exit 7");
    let mut client = Client::attach(&host.socket, None);
    client.until("the snapshot", |c| !c.snapshots.is_empty());
    client.type_text("\n");
    client.until("the exit code", |c| c.exited.is_some());
    assert_eq!(client.exited, Some(7));
    assert!(client.text().contains("leaving"), "the last output comes before the exit code");
    client.until("the connection closes", |c| c.closed.is_some());
    assert_eq!(client.closed, Some(Ok(())));

    assert_eq!(host.ended(), 7, "the host ends with the program's exit code");
    assert!(!host.socket.exists(), "and takes its socket with it");
}

#[test]
fn the_exit_code_waits_for_a_client_that_attaches_shortly_after() {
    let sandbox = Sandbox::new();
    let mut host = sandbox.script("early", "echo all done; exit 3");
    eventually("the host notices the program ended", || host.info().exit_code == Some(3));

    let mut client = Client::attach(&host.socket, None);
    client.until("the exit code", |c| c.exited.is_some());
    assert_eq!(client.exited, Some(3));
    assert_eq!(client.snapshots.len(), 1);
    assert!(client.text().contains("all done"), "the last screen comes with it");

    assert_eq!(host.ended(), 3);
    assert!(!host.socket.exists());
}

#[test]
fn a_host_nobody_comes_back_to_goes_away_by_itself() {
    let sandbox = Sandbox::new();
    let mut host = sandbox.host("lonely", &["--linger-ms", "200"], &["/bin/sh", "-c", "exit 0"]);
    assert_eq!(host.ended(), 0);
    assert!(!host.socket.exists());
}

#[test]
fn a_client_that_vanishes_leaves_the_host_and_the_program_running() {
    let sandbox = Sandbox::new();
    let mut host = sandbox.script("survivor", TICKS);
    let program = host.info().program_pid.unwrap();

    // A client that dies says nothing first: its connection just closes.
    {
        let mut doomed = UnixStream::connect(&host.socket).unwrap();
        ClientMessage::Attach { size: None }.write(&mut doomed, &mut Vec::new()).unwrap();
        assert!(matches!(HostMessage::read(&mut doomed).unwrap(), Some(HostMessage::SnapshotStart(_))));
        eventually("the host has a client", || host.info().attached);
    }
    eventually("the host notices the client is gone", || !host.info().attached);
    std::thread::sleep(Duration::from_millis(200));
    assert!(host.is_running() && process_exists(program));

    let mut next = Client::attach(&host.socket, None);
    next.until("the snapshot", |c| !c.snapshots.is_empty());
    let caught_up = next.last_tick();
    next.until("the program is still printing", |c| c.last_tick() >= caught_up + 3);
}

#[test]
fn a_second_client_takes_the_session_over() {
    let sandbox = Sandbox::new();
    let host = sandbox.host("shared", &[], &["/bin/sh"]);
    let mut first = Client::attach(&host.socket, None);
    first.until("the snapshot", |c| !c.snapshots.is_empty());
    first.type_text("echo from-the-first\n");
    first.until("the echo", |c| c.text().contains("\nfrom-the-first"));

    let mut second = Client::attach(&host.socket, None);
    second.until("the snapshot", |c| !c.snapshots.is_empty());
    assert!(second.text().contains("\nfrom-the-first"), "the newcomer sees what was there");

    // The first is told why it is out, and its connection closes.
    first.until("the first is detached", |c| c.detached.is_some());
    assert_eq!(first.detached, Some(DetachReason::TakenOver));
    first.until("the connection closes", |c| c.closed.is_some());
    // What it still types goes nowhere: at best it is ignored, at worst the write fails.
    first.control.input(b"echo from-the-ghost\n").ok();

    second.type_text("echo from-the-second\n");
    second.until("the echo", |c| c.text().contains("\nfrom-the-second"));
    assert!(!second.text().contains("ghost"));
    assert!(host.info().attached);
}

#[test]
fn kill_ends_the_program_and_the_session() {
    let sandbox = Sandbox::new();
    let mut host = sandbox.host("victim", &[], &["/bin/sleep", "120"]);
    let program = host.info().program_pid.unwrap();
    let mut client = Client::attach(&host.socket, None);
    client.until("the snapshot", |c| !c.snapshots.is_empty());

    client.control.kill().unwrap();
    client.until("the program is reported gone", |c| c.exited.is_some());
    host.ended();
    assert!(!process_exists(program));
    assert!(!host.socket.exists());

    // The same without attaching, as a session list would do it.
    let mut other = sandbox.host("bystander", &["--linger-ms", "0"], &["/bin/sleep", "120"]);
    let program = other.info().program_pid.unwrap();
    st_session::kill_at(&other.socket).unwrap();
    other.ended();
    assert!(!process_exists(program));
}

#[test]
fn listing_shows_live_sessions_and_clears_away_dead_sockets() {
    let sandbox = Sandbox::new();
    assert_eq!(st_session::list_in(&sandbox.sessions()).unwrap(), [], "no directory yet: no sessions");

    let one = sandbox.host("one", &["--rows", "30", "--cols", "90"], &["/bin/sleep", "121"]);
    let _two = sandbox.host("two", &[], &["/bin/sleep", "122"]);
    // What a killed host leaves: a socket nobody listens on. And a file that is not ours.
    let dead = sandbox.socket("dead");
    drop(UnixListener::bind(&dead).unwrap());
    let bystander = sandbox.sessions().join("notes.txt");
    std::fs::write(&bystander, "not a socket").unwrap();

    let ids = |sessions: &[SessionInfo]| sessions.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
    let sessions = st_session::list_in(&sandbox.sessions()).unwrap();
    assert_eq!(ids(&sessions), ["one", "two"]);
    assert_eq!((sessions[0].rows, sessions[0].cols), (30, 90));
    assert_eq!(sessions[0].command, "/bin/sleep 121");
    assert_eq!((sessions[0].attached, sessions[0].exit_code), (false, None));
    assert_eq!(sessions[0].host_pid, one.child.id());
    assert!(process_exists(sessions[1].program_pid.unwrap()));
    assert!(dead.exists(), "a socket this young may be a host that is just starting");

    // Asking does not attach: nobody was pushed aside, nobody is attached now.
    assert!(!one.info().attached);

    std::thread::sleep(Duration::from_millis(2100));
    assert_eq!(ids(&st_session::list_in(&sandbox.sessions()).unwrap()), ["one", "two"]);
    assert!(!dead.exists(), "the dead socket is cleared away");
    assert!(bystander.exists() && one.socket.exists());

    // `sthost list` finds the same through XDG_RUNTIME_DIR.
    let listed = std::process::Command::new(STHOST).arg("list").env_clear().envs(sandbox.environment()).output().unwrap();
    let listed = String::from_utf8(listed.stdout).unwrap();
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines, ["one\t90x30\tdetached\t/bin/sleep 121", "two\t80x24\tdetached\t/bin/sleep 122"]);
}

#[test]
fn a_second_host_cannot_take_a_running_sessions_name() {
    let sandbox = Sandbox::new();
    let mut first = sandbox.host("taken", &[], &["/bin/sleep", "123"]);
    let second = std::process::Command::new(STHOST)
        .args(["--id", "taken", "--", "/bin/sleep", "124"])
        .env_clear()
        .envs(sandbox.environment())
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(1));
    let complaint = String::from_utf8(second.stderr).unwrap();
    assert!(complaint.contains("already running"), "{complaint}");
    assert!(first.is_running() && first.socket.exists(), "the first is not disturbed");
    assert_eq!(first.info().command, "/bin/sleep 123");
}

#[test]
fn leaving_a_full_screen_program_brings_back_the_normal_screen() {
    let sandbox = Sandbox::new();
    let script = r"echo before
printf '\033[?1049h\033[2J\033[Hinside'
read line
printf '\033[?1049l'
echo after
sleep 60";
    let host = sandbox.script("fullscreen", script);
    eventually("the program is on its own screen", || host.info().alt_screen);

    let mut client = Client::attach(&host.socket, None);
    client.until("the snapshot", |c| !c.snapshots.is_empty());
    assert!(client.snapshots[0].alt_screen && client.emulator.alt_screen());
    assert_eq!(client.emulator.row_text(0), "inside");
    assert!(!client.text().contains("before"), "the normal screen is not in this snapshot");

    // When the program leaves its screen, the host sends the normal one, history and all.
    client.type_text("\n");
    client.until("a second snapshot", |c| c.snapshots.len() == 2);
    client.until("what the program printed then", |c| c.text().contains("after"));
    assert!(!client.snapshots[1].alt_screen && !client.emulator.alt_screen());
    assert!(client.text().starts_with("before\nafter"), "{:?}", client.text());
    assert_eq!(client.snapshots.len(), 2);
}

#[test]
fn the_host_answers_the_programs_questions_only_while_nobody_is_attached() {
    let sandbox = Sandbox::new();
    // Ask the terminal whether it is well (DSR 5; the answer is four bytes) and say how many
    // bytes came back within a second.
    let ask = "stty -echo -icanon min 0 time 10; printf '\\033[5n'; answer=$(dd bs=4 count=1 2>/dev/null); \
               echo; echo answer-length:${#answer}; sleep 60";

    // Detached, the host's emulator answers: a program started in the background is not left
    // waiting.
    let alone = sandbox.script("alone", ask);
    eventually("the program got its answer and printed", || alone.info().cursor_y >= 2);
    let mut client = Client::attach(&alone.socket, None);
    client.until("the snapshot", |c| !c.snapshots.is_empty());
    assert!(client.text().contains("answer-length:4"), "{:?}", client.text());

    // Attached, answering is the client's business: its emulator sees the same question, and
    // two answers would be one too many. This client's emulator says nothing, so none comes.
    let watched = sandbox.script("watched", &format!("read line; {ask}"));
    let mut silent = Client::attach(&watched.socket, None);
    silent.until("the snapshot", |c| !c.snapshots.is_empty());
    silent.type_text("\n");
    silent.until("the program gave up waiting", |c| c.text().contains("answer-length:"));
    assert!(silent.text().contains("answer-length:0"), "{:?}", silent.text());
}

#[test]
fn a_client_emulator_can_write_straight_to_the_session() {
    let sandbox = Sandbox::new();
    let host = sandbox.host("typed", &[], &["/bin/sh"]);
    let session = st_session::attach_at(&host.socket, None).unwrap();
    // The writing half is the emulator's way to the program: keys it encodes go to the host.
    let mut emulator = Emulator::new(GridSize::new(24, 80), Box::new(session.control()));
    let (mut events, _control) = session.split();
    emulator.type_text("echo typed-$((40+2))");
    emulator.key_down(st_core::Key::Enter, st_core::Modifiers::default());

    let deadline = Instant::now() + PATIENCE;
    while !emulator.tail_text(100).contains("typed-42") {
        assert!(Instant::now() < deadline, "the shell never answered: {:?}", emulator.tail_text(100));
        match events.next_event().unwrap().expect("the session is alive") {
            Event::Snapshot(snapshot) => emulator.feed(&snapshot.bytes),
            Event::Output(bytes) => emulator.feed(&bytes),
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[test]
fn launch_starts_a_host_that_stands_on_its_own() {
    let sandbox = Sandbox::new();
    let mut command = Command::new("/bin/sh").args(["-c", "echo $ST_TEST in $PWD; sleep 60"]);
    command.env = sandbox.environment();
    command.env.push(("ST_TEST".into(), "launched".into()));
    command.cwd = Some(sandbox.dir.clone());
    let mut config = HostConfig::new("launched", command);
    config.size = PtyGeometry::new(20, 60);
    config.linger = Duration::ZERO;

    let child = st_session::launch(Path::new(STHOST), &config).unwrap();
    let mut host = RunningHost { child, socket: sandbox.socket("launched") };
    let info = host.info();
    assert_eq!((info.host_pid, info.rows, info.cols), (host.child.id(), 20, 60));

    // The host leads a session of its own (the sixth field of its stat line is its session):
    // a hang-up of the terminal its starter runs in does not reach it.
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", info.host_pid)).unwrap();
    let session: u32 = stat.rsplit(')').next().unwrap().split_whitespace().nth(3).unwrap().parse().unwrap();
    assert_eq!(session, info.host_pid);

    // The program got the command's variables and directory.
    let mut client = Client::attach(&host.socket, None);
    client.until("the program's greeting", |c| c.text().contains("launched in"));
    assert!(client.text().contains(&format!("launched in {}", sandbox.dir.display())));

    // A second launch under the same name fails, and says so without disturbing the first.
    let again = st_session::launch(Path::new(STHOST), &config).unwrap_err().to_string();
    assert!(again.contains("ended before the session was ready"), "{again}");
    assert!(host.is_running());

    st_session::kill_at(&host.socket).unwrap();
    host.ended();
}

#[test]
fn a_host_told_to_stop_ends_its_program_and_takes_its_socket_away() {
    let sandbox = Sandbox::new();
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        let mut host = sandbox.host(&format!("signal-{signal}"), &[], &["/bin/sleep", "120"]);
        let program = host.info().program_pid.unwrap();
        // SAFETY: a signal to the host process this test started.
        assert_eq!(unsafe { libc::kill(host.child.id() as i32, signal) }, 0);
        host.ended();
        assert!(!process_exists(program), "signal {signal}: the program is still running");
        assert!(!host.socket.exists(), "signal {signal}: the socket was left behind");
    }
}

#[test]
fn the_program_under_a_host_keeps_the_usual_signal_handling() {
    // The host's own handlers must not reach the program: SIGTERM still ends a plain `sleep`.
    let sandbox = Sandbox::new();
    let host = sandbox.host("plain", &["--linger-ms", "0"], &["/bin/sleep", "120"]);
    let program = host.info().program_pid.unwrap();
    // SAFETY: a signal to the program of the host this test started.
    assert_eq!(unsafe { libc::kill(program as i32, libc::SIGTERM) }, 0);
    eventually("the program ends on SIGTERM", || !process_exists(program));
}
