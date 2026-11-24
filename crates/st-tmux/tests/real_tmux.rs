//! The crate against a real tmux.
//!
//! Every test starts its own tmux server on a socket in a directory of its own, with an empty
//! configuration and a scratch `HOME`, and a guard kills that server when the test ends,
//! passing or not. The user's tmux server (the default socket) is never named or touched: all
//! tmux processes here get `-S` with the private socket, and `TMUX_TMPDIR` points into the
//! same directory as a second line of defence.
//!
//! Without tmux on `PATH` the tests pass with a note saying they were skipped.

use std::collections::VecDeque;
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use st_tmux::commands::{self, Capture, Split};
use st_tmux::{
    Attach, Config, Error, Event, Layout, LayoutKind, Notification, PaneId, PaneState, Server, Session, WindowId,
};

/// How long to wait for tmux before calling a test failed. Generous: nothing waits this long
/// unless something is wrong.
const WAIT: Duration = Duration::from_secs(20);

/// The socket, relative to the server's directory, which every tmux process is started in. A
/// relative name keeps clear of the length limit on socket paths however long the temporary
/// directory's own path is.
const SOCKET: &str = "tmux.sock";

fn find_tmux() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join("tmux")).find(|candidate| {
        fs::metadata(candidate).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    })
}

/// A tmux server that belongs to one test, and the directory it lives in.
struct TestServer {
    tmux: PathBuf,
    dir: PathBuf,
}

static SERVERS: AtomicU32 = AtomicU32::new(0);

impl TestServer {
    /// `None`, with a note, when tmux is not installed. The server itself starts with the
    /// first client.
    fn new(test: &str) -> Option<TestServer> {
        let Some(tmux) = find_tmux() else {
            eprintln!("{test}: skipped, tmux is not installed");
            return None;
        };
        let name = format!("st-tmux-test-{}-{}", std::process::id(), SERVERS.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().join(name);
        DirBuilder::new().recursive(true).mode(0o700).create(dir.join("home")).unwrap();
        Some(TestServer { tmux, dir })
    }

    fn env(&self) -> Vec<(String, String)> {
        let dir = self.dir.to_string_lossy().into_owned();
        vec![
            ("HOME".into(), format!("{dir}/home")),
            ("TMUX_TMPDIR".into(), dir),
            // A plain shell with a known prompt, whatever the person running the tests uses.
            ("SHELL".into(), "/bin/sh".into()),
            ("PS1".into(), "$ ".into()),
            ("ENV".into(), String::new()),
        ]
    }

    fn config(&self, attach: Attach) -> Config {
        let mut config = Config::new(Server::Path(SOCKET.into()), attach);
        config.program = self.tmux.clone();
        config.config_file = Some("/dev/null".into());
        config.cwd = Some(self.dir.clone());
        config.env = self.env();
        config
    }

    /// A client attached to a new session of the given size.
    fn new_session(&self, name: &str, cols: u32, rows: u32) -> Client {
        let mut config = self.config(Attach::New { name: Some(name.into()) });
        config.size = Some((cols, rows));
        let mut client = Client::start(&config);
        client.until("the session to be attached", |event| {
            matches!(event, Event::Notification(Notification::SessionChanged { .. })).then_some(())
        });
        // Windows only follow a control-mode client that has said how large it is.
        client.session.call(&commands::client_size(cols, rows)).unwrap();
        client
    }

    fn attach(&self, name: &str) -> Client {
        let mut client = Client::start(&self.config(Attach::Existing { name: Some(name.into()) }));
        client.until("the session to be attached", |event| {
            matches!(event, Event::Notification(Notification::SessionChanged { .. })).then_some(())
        });
        client
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        // The private socket by name: this can only ever reach the server this test started.
        let _ = Command::new(&self.tmux)
            .current_dir(&self.dir)
            .args(["-S", SOCKET, "kill-server"])
            .env_remove("TMUX")
            .env("TMUX_TMPDIR", &self.dir)
            .output();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A session and the last events read from it, for a useful message when a wait times out.
struct Client {
    session: Session,
    recent: VecDeque<Event>,
}

impl Client {
    fn start(config: &Config) -> Client {
        let mut session = Session::spawn(config).unwrap();
        session.reply_timeout = WAIT;
        Client { session, recent: VecDeque::new() }
    }

    /// Read events until `found` picks one.
    fn until<T>(&mut self, what: &str, mut found: impl FnMut(&Event) -> Option<T>) -> T {
        let deadline = Instant::now() + WAIT;
        loop {
            let event = match self.session.next_event_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Some(event)) => event,
                Ok(None) => panic!("timed out waiting for {what}; last events: {:#?}", self.recent),
                Err(error) => panic!("{error} while waiting for {what}; last events: {:#?}", self.recent),
            };
            let hit = found(&event);
            if self.recent.len() == 40 {
                self.recent.pop_front();
            }
            self.recent.push_back(event);
            if let Some(hit) = hit {
                return hit;
            }
        }
    }

    /// Collect what a pane prints until it has printed `needle`; returns everything collected.
    fn output_until(&mut self, pane: PaneId, needle: &str) -> Vec<u8> {
        let mut printed = Vec::new();
        self.until(&format!("{pane} to print {needle:?}"), |event| {
            let Event::Notification(notification) = event else { return None };
            let (_, data) = notification.pane_output().filter(|(from, _)| *from == pane)?;
            // Only the new bytes, and enough of the old for a needle that straddles the two.
            let search_from = printed.len().saturating_sub(needle.len());
            printed.extend_from_slice(data);
            contains(&printed[search_from..], needle.as_bytes()).then_some(())
        });
        printed
    }

    /// Type a line into a pane, as the keyboard would.
    fn type_line(&mut self, pane: PaneId, line: &str) {
        self.session.handle().send_keys(pane, format!("{line}\r").as_bytes()).unwrap();
    }

    /// The next `%layout-change` of a window that `wanted` accepts, parsed. Earlier ones are
    /// passed over (tmux also sends one when a client states its size), but must parse too.
    fn layout_where(&mut self, window: WindowId, what: &str, wanted: impl Fn(&Layout) -> bool) -> Layout {
        self.until(&format!("a layout of {window} with {what}"), |event| match event {
            Event::Notification(Notification::LayoutChange { window: changed, layout, visible_layout, .. })
                if *changed == window =>
            {
                Layout::parse(visible_layout).unwrap_or_else(|error| panic!("{visible_layout}: {error}"));
                let layout = Layout::parse(layout).unwrap_or_else(|error| panic!("{layout}: {error}"));
                wanted(&layout).then_some(layout)
            }
            _ => None,
        })
    }

    /// The only pane of the only window, for tests that start from a fresh session, once its
    /// shell shows a prompt. Typing before that works, but the terminal echoes it at once and
    /// the screen then starts with the typed line and has the prompt after it.
    fn first_pane(&mut self) -> (WindowId, PaneId) {
        let snapshot = self.session.snapshot(0).unwrap();
        assert_eq!(snapshot.windows.len(), 1, "{snapshot:?}");
        let (window, pane) = (snapshot.windows[0].id, snapshot.windows[0].active_pane);
        let deadline = Instant::now() + WAIT;
        while self.session.pane_state(pane, 0).unwrap().screen[0] != b"$ " {
            assert!(Instant::now() < deadline, "the shell in {pane} never showed its prompt");
            std::thread::sleep(Duration::from_millis(10));
        }
        (window, pane)
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

fn text(lines: &[Vec<u8>]) -> String {
    lines.iter().map(|line| String::from_utf8_lossy(line)).collect::<Vec<_>>().join("\n")
}

#[test]
fn attaching_to_a_new_session_shows_its_window_and_pane() {
    let Some(server) = TestServer::new("attaching_to_a_new_session_shows_its_window_and_pane") else { return };
    let mut config = server.config(Attach::New { name: Some("main".into()) });
    config.size = Some((100, 30));
    let mut client = Client::start(&config);

    // First the outcome of the new-session command that attached us, which nobody typed here.
    let first = client.until("the first block", |event| match event {
        Event::Reply { id, block } => Some((*id, block.clone())),
        _ => None,
    });
    assert!(first.0.is_none() && first.1.ok, "{first:?}");
    let name = client.until("%session-changed", |event| match event {
        Event::Notification(Notification::SessionChanged { name, .. }) => Some(name.clone()),
        _ => None,
    });
    assert_eq!(name, "main");

    let snapshot = client.session.snapshot(0).unwrap();
    assert_eq!(snapshot.session_name, "main");
    assert_eq!(snapshot.windows.len(), 1);
    let window = &snapshot.windows[0];
    assert!(window.active && !window.zoomed);
    assert_eq!((window.layout.width, window.layout.height), (100, 30));
    assert_eq!(window.layout.kind, LayoutKind::Pane(window.active_pane));
    assert_eq!(snapshot.panes.len(), 1);
    let pane = &snapshot.panes[0];
    assert_eq!((pane.info.id, pane.info.window, pane.info.active), (window.active_pane, window.id, true));
    assert_eq!((pane.info.cols, pane.info.rows), (100, 30));
    assert!(!pane.info.alternate_screen && pane.info.modes.cursor_visible);
    assert_eq!(snapshot.pane(pane.info.id), Some(pane));
    assert_eq!(snapshot.window(window.id), Some(window));
}

#[test]
fn a_command_typed_into_a_pane_comes_back_as_output() {
    let Some(server) = TestServer::new("a_command_typed_into_a_pane_comes_back_as_output") else { return };
    let mut client = server.new_session("typing", 80, 24);
    let (_, pane) = client.first_pane();

    client.type_line(pane, "echo sum-$((40 + 2))");
    let printed = client.output_until(pane, "sum-42\r\n");
    // The terminal echoes what was typed, then the shell prints the result.
    assert!(contains(&printed, b"echo sum-$((40 + 2))"), "{}", String::from_utf8_lossy(&printed));

    // Colours come through as the escape sequences the program wrote.
    client.type_line(pane, r"printf '\033[31mred\033[0m\tdone\n'");
    let printed = client.output_until(pane, "done\r\n");
    assert!(contains(&printed, b"\x1b[31mred\x1b[0m\tdone\r\n"), "{}", String::from_utf8_lossy(&printed));
}

#[test]
fn any_byte_can_be_typed_into_a_pane() {
    let Some(server) = TestServer::new("any_byte_can_be_typed_into_a_pane") else { return };
    let mut client = server.new_session("bytes", 80, 24);
    let (_, pane) = client.first_pane();

    // A terminal in raw mode passes every byte on; od prints the 256 it reads in hexadecimal.
    // The quotes keep the two markers from appearing in the echo of this very line.
    client.type_line(pane, "stty raw -echo; echo re''ady; od -An -v -tx1 -N256; stty sane; echo fin''ished");
    client.output_until(pane, "ready");
    let every_byte: Vec<u8> = (0..=255).collect();
    let ids = client.session.handle().send_keys(pane, &every_byte).unwrap();
    assert_eq!(ids.len(), 1);
    let printed = client.output_until(pane, "finished");
    let printed = String::from_utf8_lossy(&printed);
    let dump = printed.split("finished").next().unwrap();
    let received: Vec<u8> = dump.split_whitespace().filter_map(|word| u8::from_str_radix(word, 16).ok()).collect();
    assert_eq!(received, every_byte, "{printed}");
}

#[test]
fn splitting_a_window_reports_layouts_that_parse() {
    let Some(server) = TestServer::new("splitting_a_window_reports_layouts_that_parse") else { return };
    let mut client = server.new_session("splits", 120, 40);
    let (window, first) = client.first_pane();

    let reply = client.session.call(&commands::split_window(first, Split::Right)).unwrap();
    let second: PaneId = reply.text().parse().unwrap();
    assert_ne!(second, first);
    let layout = client.layout_where(window, "two panes", |layout| layout.panes().len() == 2);
    assert_eq!((layout.width, layout.height), (120, 40));
    let LayoutKind::LeftRight(columns) = &layout.kind else { panic!("{layout:?}") };
    assert_eq!(columns.len(), 2);
    assert_eq!((columns[0].kind.clone(), columns[1].kind.clone()), (LayoutKind::Pane(first), LayoutKind::Pane(second)));
    // One column between them is the divider.
    assert_eq!(columns[0].width + 1 + columns[1].width, 120);
    assert_eq!(columns[1].x, columns[0].width + 1);
    assert!(columns.iter().all(|column| column.height == 40 && column.y == 0));

    let reply = client.session.call(&commands::split_window(second, Split::Below)).unwrap();
    let third: PaneId = reply.text().parse().unwrap();
    let layout = client.layout_where(window, "three panes", |layout| layout.panes().len() == 3);
    let LayoutKind::LeftRight(columns) = &layout.kind else { panic!("{layout:?}") };
    let LayoutKind::TopBottom(rows) = &columns[1].kind else { panic!("{layout:?}") };
    assert_eq!((rows[0].kind.clone(), rows[1].kind.clone()), (LayoutKind::Pane(second), LayoutKind::Pane(third)));
    assert_eq!(rows[0].height + 1 + rows[1].height, 40);
    assert_eq!(layout.panes().iter().map(|pane| pane.pane).collect::<Vec<_>>(), [first, second, third]);

    // The listing agrees with the notification, and writes back to the same string.
    let windows = st_tmux::parse_windows(&client.session.call(&commands::list_windows()).unwrap()).unwrap();
    assert_eq!(windows[0].layout, layout);
    assert_eq!(windows[0].active_pane, third);
    let panes = st_tmux::parse_panes(&client.session.call(&commands::list_panes()).unwrap()).unwrap();
    assert_eq!(panes.iter().map(|pane| pane.id).collect::<Vec<_>>(), [first, second, third]);
    for (pane, place) in panes.iter().zip(layout.panes()) {
        assert_eq!((pane.cols, pane.rows), (place.width, place.height));
    }

    // Asking for a size moves the divider; closing a pane gives its room back.
    client.session.call(&commands::resize_pane(first, 30, 40)).unwrap();
    let layout = client.layout_where(window, "a first pane 30 wide", |layout| layout.panes()[0].width == 30);
    assert_eq!(layout.panes()[1].x, 31);
    client.session.call(&commands::kill_pane(third)).unwrap();
    let layout = client.layout_where(window, "two panes", |layout| layout.panes().len() == 2);
    assert_eq!(layout.panes().iter().map(|pane| pane.pane).collect::<Vec<_>>(), [first, second]);
    assert!(matches!(client.session.call(&commands::kill_pane(third)), Err(Error::Command { .. })));
}

#[test]
fn windows_can_be_opened_renamed_and_closed() {
    let Some(server) = TestServer::new("windows_can_be_opened_renamed_and_closed") else { return };
    let mut client = server.new_session("windows", 80, 24);
    let (first_window, _) = client.first_pane();

    let reply = client.session.call(&commands::new_window()).unwrap().text();
    let (window, pane) = reply.split_once(' ').unwrap();
    let (window, pane): (WindowId, PaneId) = (window.parse().unwrap(), pane.parse().unwrap());
    client.until("%window-add", |event| {
        (*event == Event::Notification(Notification::WindowAdd { window })).then_some(())
    });

    // A name with everything tmux's command parser and its formats treat specially. (No
    // backslash: tmux stores window names with backslashes doubled.)
    let name = "it's; a $HOME ~ #{pane_id} #(echo no) # \"name\" \u{17c}\u{f3}\u{142}w";
    client.session.call(&commands::rename_window(window, name)).unwrap();
    // tmux names a window after its program by itself, so other renames may come first.
    client.until("%window-renamed to our name", |event| {
        (*event == Event::Notification(Notification::WindowRenamed { window, name: name.into() })).then_some(())
    });
    let snapshot = client.session.snapshot(0).unwrap();
    assert_eq!(snapshot.windows.len(), 2);
    assert_eq!(snapshot.window(window).unwrap().name, name);
    assert_eq!(snapshot.window(window).unwrap().active_pane, pane);
    assert!(snapshot.window(window).unwrap().active && !snapshot.window(first_window).unwrap().active);
    assert_eq!(snapshot.panes.len(), 2);

    client.session.call(&commands::select_window(first_window)).unwrap();
    client.session.call(&commands::kill_window(window)).unwrap();
    // tmux 3.6a calls it unlinked by the time it reports the closing; either form will do.
    client.until("the window to close", |event| match event {
        Event::Notification(
            Notification::WindowClose { window: closed } | Notification::UnlinkedWindowClose { window: closed },
        ) if *closed == window => Some(()),
        _ => None,
    });
    assert_eq!(client.session.snapshot(0).unwrap().windows.len(), 1);
}

#[test]
fn quoted_text_reaches_tmux_unchanged() {
    let Some(server) = TestServer::new("quoted_text_reaches_tmux_unchanged") else { return };
    let mut client = server.new_session("quoting", 80, 24);
    for value in [
        "plain",
        "",
        "two words",
        "it's",
        "'",
        "''''",
        "semi;colon ; and # hash",
        "$HOME ${HOME} ~ ~/x",
        "#{pane_id} #(echo no)",
        "back\\slash \\n \\033 \\",
        "\"double\"",
        "{ braces } %1 @2",
        "tab\there",
        "line one\nline two",
        "za\u{17c}\u{f3}\u{142}\u{107} \u{1f600}",
        "-starts-with-a-dash",
    ] {
        // A user option holds any string; `show-options -v` prints it back raw.
        client.session.call(&format!("set-option -g @st-test {}", commands::quote(value))).unwrap();
        assert_eq!(client.session.call("show-options -gv @st-test").unwrap().text(), value, "{value:?}");
    }
}

#[test]
fn the_contents_of_a_pane_are_captured_with_cursor_and_history() {
    let Some(server) = TestServer::new("the_contents_of_a_pane_are_captured_with_cursor_and_history") else {
        return;
    };
    let mut client = server.new_session("capture", 60, 10);
    let (_, pane) = client.first_pane();

    client.type_line(pane, r"printf '\033[1;32mgreen\033[0m and plain\n'");
    client.output_until(pane, "plain\r\n$ ");
    let state = client.session.pane_state(pane, 100).unwrap();
    assert_eq!((state.info.cols, state.info.rows), (60, 10));
    assert_eq!(state.screen.len(), 10, "one entry per row: {}", text(&state.screen));
    assert_eq!(state.screen[0], br"$ printf '\033[1;32mgreen\033[0m and plain\n'");
    // The attributes come back as an escape sequence in front of the word.
    let line = String::from_utf8_lossy(&state.screen[1]).into_owned();
    assert!(
        line.starts_with("\x1b[") && line.contains("32") && line.contains("mgreen") && line.ends_with(" and plain"),
        "{line:?}"
    );
    assert_eq!(state.screen[2], b"$ ");
    assert_eq!((state.info.cursor_x, state.info.cursor_y), (2, 2));
    assert!(state.history.is_empty() && state.info.history_size == 0 && state.saved_screen.is_none());
    let replay = state.replay();
    assert!(contains(&replay, b"mgreen") && replay.ends_with(b"\x1b[3;3H"), "{}", String::from_utf8_lossy(&replay));

    // Thirty lines through a pane of ten rows: the first ones are history now.
    client.type_line(pane, "seq 101 130");
    client.output_until(pane, "130\r\n$ ");
    let state = client.session.pane_state(pane, 100).unwrap();
    assert_eq!(state.info.history_size as usize, state.history.len());
    // 34 lines so far: two commands, 31 lines of their output and the prompt.
    assert_eq!((state.history.len(), state.screen.len()), (24, 10), "{state:?}");
    assert_eq!(state.history[0], br"$ printf '\033[1;32mgreen\033[0m and plain\n'");
    assert_eq!(state.history.last().unwrap(), b"121");
    assert_eq!(text(&state.screen), "122\n123\n124\n125\n126\n127\n128\n129\n130\n$ ");
    assert_eq!((state.info.cursor_x, state.info.cursor_y), (2, 9));
    // Fewer lines asked for: the newest ones.
    let state = client.session.pane_state(pane, 2).unwrap();
    assert_eq!(text(&state.history), "120\n121");
    // The single commands work on their own too.
    let screen = client.session.call(&commands::capture_pane(pane, Capture::Screen)).unwrap();
    assert_eq!(screen.lines, state.screen);
    // No full-screen program, no saved screen: one empty line, not an error.
    let saved = client.session.call(&commands::capture_pane(pane, Capture::SavedScreen)).unwrap();
    assert_eq!(saved.lines, [b""]);
}

#[test]
fn a_full_screen_program_is_captured_over_the_screen_it_covers() {
    let Some(server) = TestServer::new("a_full_screen_program_is_captured_over_the_screen_it_covers") else { return };
    let mut client = server.new_session("fullscreen", 40, 8);
    let (_, pane) = client.first_pane();

    // Some history first, then what an editor does on starting: alternate screen, application
    // keys, mouse, no cursor.
    client.type_line(pane, "seq 1 20");
    client.output_until(pane, "20\r\n$ ");
    client.type_line(pane, FULL_SCREEN);
    client.output_until(pane, "\x1b[?25l");
    let state = client.session.pane_state(pane, 100).unwrap();
    assert!(state.info.alternate_screen);
    assert_eq!(text(&state.screen), "\n\n    full screen\n\n\n\n\n");
    assert_eq!((state.info.cursor_x, state.info.cursor_y), (15, 2));
    // Underneath: the last rows of the normal screen, the typed line (three rows of it) joined
    // into one, and the row the cursor was left on.
    let saved = state.saved_screen.as_ref().unwrap();
    assert_eq!(text(saved), format!("17\n18\n19\n20\n$ {FULL_SCREEN}\n"));
    assert_eq!(state.info.saved_cursor, Some((0, 7)));
    // The history is that of the normal screen and is still there to be fetched.
    assert_eq!(
        text(&state.history),
        format!("$ seq 1 20\n{}", (1..=16).map(|n| n.to_string()).collect::<Vec<_>>().join("\n"))
    );
    let modes = state.info.modes;
    assert!(modes.application_cursor_keys && modes.application_keypad && modes.mouse_standard && modes.mouse_sgr);
    assert!(!modes.cursor_visible && !modes.mouse_button && !modes.mouse_all && !modes.mouse_utf8);

    let replay = String::from_utf8_lossy(&state.replay()).into_owned();
    let (normal, alternate) = replay.split_once("\x1b[?1049h").unwrap();
    assert!(normal.starts_with("$ seq 1 20\r\n1\r\n2\r\n") && normal.ends_with("\x1b[8;1H"), "{replay:?}");
    let modes_at_the_end = "\x1b[3;16H\x1b[?1h\x1b=\x1b[?1000h\x1b[?1006h\x1b[?25l";
    assert!(alternate.contains("    full screen") && alternate.ends_with(modes_at_the_end), "{replay:?}");

    assert_same_screen(&state, &replayed_in_a_new_pane(&server, &mut client, &state, 100));
}

/// A shell line that behaves like a full-screen program starting up and then staying.
const FULL_SCREEN: &str =
    r"printf '\033[?1049h\033[2J\033[3;5Hfull screen\033[?1h\033=\033[?1000h\033[?1006h\033[?25l'; sleep 600";

/// Let tmux be the judge of [`PaneState::replay`]: print the bytes in a new pane of the same
/// size that runs nothing else, and return the state of that pane.
fn replayed_in_a_new_pane(server: &TestServer, client: &mut Client, original: &PaneState, history: u32) -> PaneState {
    let file = server.dir.join(format!("replay-of-{}", original.info.id.0));
    fs::write(&file, original.replay()).unwrap();
    let program = format!("cat '{}'; sleep 600", file.display());
    let new_window = format!("new-window -d -P -F '#{{pane_id}}' {}", commands::quote(&program));
    let pane: PaneId = client.session.call(&new_window).unwrap().text().parse().unwrap();
    // The cursor is the last thing the bytes set; until then cat has not finished.
    let deadline = Instant::now() + WAIT;
    loop {
        let state = client.session.pane_state(pane, history).unwrap();
        let cursor = |state: &PaneState| (state.info.cursor_x, state.info.cursor_y, state.info.modes);
        if cursor(&state) == cursor(original) || Instant::now() > deadline {
            return state;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Everything about two panes that should agree when one is a replay of the other.
fn assert_same_screen(original: &PaneState, copy: &PaneState) {
    assert_eq!((copy.info.cols, copy.info.rows), (original.info.cols, original.info.rows));
    assert_eq!(text(&copy.history), text(&original.history), "history");
    assert_eq!(text(&copy.screen), text(&original.screen), "screen");
    assert_eq!(copy.saved_screen.as_deref().map(text), original.saved_screen.as_deref().map(text), "saved screen");
    assert_eq!((copy.info.cursor_x, copy.info.cursor_y), (original.info.cursor_x, original.info.cursor_y));
    assert_eq!(copy.info.alternate_screen, original.info.alternate_screen);
    assert_eq!(copy.info.saved_cursor, original.info.saved_cursor);
    assert_eq!(copy.info.modes, original.info.modes);
    assert_eq!(copy.info.history_size, original.info.history_size);
}

#[test]
fn a_replayed_pane_looks_like_the_original() {
    let Some(server) = TestServer::new("a_replayed_pane_looks_like_the_original") else { return };
    let mut client = server.new_session("replay", 40, 8);
    let (_, pane) = client.first_pane();

    // Colours, a line longer than the pane, one exactly as wide, wide characters, blank lines,
    // and enough of it all to push some into the history.
    for line in [
        r"printf '\033[1;31mbold red\033[0m \033[4;38;5;208munderlined\033[0m \033[48;2;0;64;128mon blue\033[0m\n'",
        "echo 0123456789012345678901234567890123456789",
        "echo; echo '  indented'; echo",
        "echo 'za\u{17c}\u{f3}\u{142}\u{107} g\u{119}\u{15b}l\u{105} \u{4f60}\u{597d} \u{1f600} done'",
        "seq 1 6",
        "echo the-last-line",
    ] {
        client.type_line(pane, line);
    }
    client.output_until(pane, "the-last-line\r\n$ ");
    let state = client.session.pane_state(pane, 1000).unwrap();
    assert!(state.history.len() > 8 && text(&state.screen).ends_with("the-last-line\n$ "), "{state:?}");

    assert_same_screen(&state, &replayed_in_a_new_pane(&server, &mut client, &state, 1000));
}

/// A captured line without the colour and style sequences `capture-pane -e` puts in it.
fn without_styles(line: &[u8]) -> String {
    let text = String::from_utf8_lossy(line);
    let mut plain = String::new();
    let mut rest = text.as_ref();
    while let Some(start) = rest.find("\u{1b}[") {
        plain.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        rest = after.find(|c: char| c.is_ascii_alphabetic()).map_or("", |end| &after[end + 1..]);
    }
    plain.push_str(rest);
    plain
}

#[test]
fn a_replayed_pane_looks_the_same_in_smarterterms_emulator() {
    let Some(server) = TestServer::new("a_replayed_pane_looks_the_same_in_smarterterms_emulator") else { return };
    let mut client = server.new_session("emulator", 40, 8);
    let (_, pane) = client.first_pane();
    for line in [
        r"printf '\033[1;31mbold red\033[0m plain \033[48;2;0;64;128mon blue\033[0m\n'",
        "seq 1 20",
        "echo 'za\u{17c}\u{f3}\u{142}\u{107} \u{4f60}\u{597d} done'",
        r"printf '\033[32mgreen\033[0m tail\n'",
    ] {
        client.type_line(pane, line);
    }
    client.output_until(pane, "tail\r\n$ ");
    let state = client.session.pane_state(pane, 1000).unwrap();

    let mut emulator = st_core::Emulator::new(st_core::GridSize::new(8, 40), Box::new(std::io::sink()));
    emulator.feed(&state.replay());
    for (row, line) in state.screen.iter().enumerate() {
        assert_eq!(emulator.row_text(row), without_styles(line).trim_end(), "screen row {row}");
    }
    let cursor = emulator.cursor();
    assert_eq!((cursor.x as u32, cursor.y as u32), (state.info.cursor_x, state.info.cursor_y));
    // The history is counted in rows on both sides: a long line that wrapped is one captured
    // line but as many rows as it took.
    assert_eq!(emulator.scrollback_len() as u32, state.info.history_size, "the history went into the scrollback");
    // Colour survives. The lines were typed ahead, so the shell's prompt is on the output's row.
    let (row, text) = (0..8).map(|row| (row, emulator.row_text(row))).find(|(_, text)| text.ends_with("green tail")).unwrap();
    let at = text.find("green").unwrap();
    let (green, plain) = (emulator.cell(at, row).unwrap(), emulator.cell(at + 6, row).unwrap());
    assert_ne!(green.fg, plain.fg, "the first word is coloured, the second is not");
}

#[test]
fn output_carries_on_exactly_where_a_captured_screen_ends() {
    let Some(server) = TestServer::new("output_carries_on_exactly_where_a_captured_screen_ends") else { return };
    let mut client = server.new_session("counting", 80, 24);
    let (_, pane) = client.first_pane();

    // A program that prints without pause while the state is taken.
    const LAST: u32 = 300_000;
    client.type_line(pane, &format!("i=0; while [ $i -le {LAST} ]; do echo $i; i=$((i+1)); done; echo the-end"));
    client.output_until(pane, "\r\n500\r\n");
    let state = client.session.pane_state(pane, 0).unwrap();

    // The screen holds whole numbers up to the cursor's row, and maybe the start of the next.
    let row = state.info.cursor_y as usize;
    let last_whole: u32 = text(&state.screen[row - 1..row]).parse().unwrap();
    assert_eq!(state.screen[row].len(), state.info.cursor_x as usize);
    assert!(last_whole < LAST, "the capture was meant to land in the middle of the output");

    // Whatever is delivered from here on must continue it without a gap or a repeat.
    let mut stream = state.screen[row].clone();
    stream.extend(client.output_until(pane, "the-end\r\n"));
    let stream = String::from_utf8(stream).unwrap();
    let mut expected = last_whole + 1;
    for line in stream.split("\r\n") {
        if line == "the-end" {
            break;
        }
        assert_eq!(line.parse(), Ok(expected), "after {}", expected - 1);
        expected += 1;
    }
    assert_eq!(expected, LAST + 1);
}

#[test]
fn replies_stay_paired_when_a_hook_of_the_user_runs_commands() {
    let Some(server) = TestServer::new("replies_stay_paired_when_a_hook_of_the_user_runs_commands") else { return };
    let mut client = server.new_session("hooks", 80, 24);
    let (_, pane) = client.first_pane();

    client.session.call("set-hook -g after-split-window 'display-message -p from-the-hook'").unwrap();
    let split = client.session.send(&commands::split_window(pane, Split::Below)).unwrap();
    let marker = client.session.send("display-message -p marker").unwrap();
    let mut replies = Vec::new();
    client.until("the replies", |event| {
        if let Event::Reply { id, block } = event {
            replies.push((*id, block.text()));
        }
        (replies.len() == 3).then_some(())
    });
    // The hook's block comes in between and is nobody's.
    assert!(replies[0].0 == Some(split) && replies[0].1.starts_with('%'), "{replies:?}");
    assert_eq!(replies[1], (None, "from-the-hook".to_owned()));
    assert_eq!(replies[2], (Some(marker), "marker".to_owned()));
}

#[test]
fn a_second_client_changes_the_window_size_and_gives_it_back() {
    let Some(server) = TestServer::new("a_second_client_changes_the_window_size_and_gives_it_back") else { return };
    let mut ours = server.new_session("shared", 120, 40);
    let (window, _) = ours.first_pane();

    // Someone attaches with a smaller window. By tmux's default (window-size latest) the
    // window takes the size of the client used last.
    let mut theirs = server.attach("shared");
    theirs.session.call(&commands::client_size(80, 24)).unwrap();
    let layout = ours.layout_where(window, "80 columns", |layout| layout.width == 80);
    assert_eq!((layout.width, layout.height), (80, 24));
    // Their own view of it agrees.
    assert_eq!(theirs.session.snapshot(0).unwrap().windows[0].layout, layout);

    // They leave; the window is ours again.
    theirs.session.detach().unwrap();
    let layout = ours.layout_where(window, "120 columns", |layout| layout.width == 120);
    assert_eq!((layout.width, layout.height), (120, 40));
}

#[test]
fn a_window_can_have_a_size_of_its_own() {
    let Some(server) = TestServer::new("a_window_can_have_a_size_of_its_own") else { return };
    let mut client = server.new_session("sizes", 100, 30);
    let (first, _) = client.first_pane();
    let reply = client.session.call(&commands::new_window()).unwrap().text();
    let second: WindowId = reply.split_once(' ').unwrap().0.parse().unwrap();

    client.session.call(&commands::window_size(first, Some((60, 15)))).unwrap();
    let layout = client.layout_where(first, "60 columns", |layout| layout.width == 60);
    assert_eq!((layout.width, layout.height), (60, 15));
    let sizes = |client: &mut Client| -> Vec<(WindowId, u32, u32)> {
        let windows = client.session.snapshot(0).unwrap().windows;
        windows.iter().map(|window| (window.id, window.layout.width, window.layout.height)).collect()
    };
    assert_eq!(sizes(&mut client), [(first, 60, 15), (second, 100, 30)]);

    client.session.call(&commands::window_size(first, None)).unwrap();
    client.layout_where(first, "100 columns", |layout| layout.width == 100);
    assert_eq!(sizes(&mut client), [(first, 100, 30), (second, 100, 30)]);
}

#[test]
fn flow_control_pauses_and_continues_a_pane() {
    let Some(server) = TestServer::new("flow_control_pauses_and_continues_a_pane") else { return };
    let mut client = server.new_session("flow", 80, 24);
    let (_, pane) = client.first_pane();

    // With pause-after set, output arrives in the extended form with its age.
    client.session.call(&commands::pause_after(Some(60))).unwrap();
    client.type_line(pane, "echo extended");
    let mut printed = Vec::new();
    client.until("the output in extended form", |event| match event {
        Event::Notification(Notification::Output { pane: from, .. }) if *from == pane => {
            panic!("plain output after pause-after was set: {event:?}")
        }
        Event::Notification(Notification::ExtendedOutput { pane: from, data, .. }) if *from == pane => {
            printed.extend_from_slice(data);
            contains(&printed, b"extended\r\n$ ").then_some(())
        }
        _ => None,
    });

    // A paused pane sends nothing; what it prints meanwhile has to be fetched.
    let paused = client.session.call(&format!("refresh-client -A '{pane}:pause'")).unwrap();
    assert_eq!(paused.text(), format!("%pause {pane}"), "tmux 3.6a reports it inside the reply");
    client.type_line(pane, "echo while-paused");
    let quiet_until = Instant::now() + Duration::from_millis(300);
    let time_left = || quiet_until.saturating_duration_since(Instant::now());
    while let Some(event) = client.session.next_event_timeout(time_left()).unwrap() {
        let from_the_pane = matches!(
            &event,
            Event::Notification(output) if output.pane_output().is_some_and(|(from, _)| from == pane)
        );
        assert!(!from_the_pane, "{event:?}");
    }
    let resumed = client.session.call(&commands::continue_pane(pane)).unwrap();
    assert_eq!(resumed.text(), format!("%continue {pane}"));
    // The screen has it all the same (once the shell has got round to it).
    let deadline = Instant::now() + WAIT;
    loop {
        let screen = text(&client.session.pane_state(pane, 0).unwrap().screen);
        if screen.contains("\nwhile-paused\n$ ") {
            break;
        }
        assert!(Instant::now() < deadline, "{screen}");
        std::thread::sleep(Duration::from_millis(10));
    }

    // And from there on output flows again.
    client.type_line(pane, "echo flowing");
    client.output_until(pane, "flowing\r\n$ ");
    client.session.call(&commands::pause_after(None)).unwrap();
    client.type_line(pane, "echo plain");
    client.until("plain %output again", |event| {
        matches!(event, Event::Notification(Notification::Output { pane: from, .. }) if *from == pane).then_some(())
    });
}

#[test]
fn a_reader_that_falls_behind_gets_the_pane_paused_not_the_client_dropped() {
    let Some(server) = TestServer::new("a_reader_that_falls_behind_gets_the_pane_paused_not_the_client_dropped") else {
        return;
    };
    let mut client = server.new_session("slow", 80, 24);
    let (_, pane) = client.first_pane();

    // A program that prints as fast as it can, and a client that stops reading for longer
    // than the second it allowed itself.
    client.session.call(&commands::pause_after(Some(1))).unwrap();
    client.type_line(pane, "yes line");
    std::thread::sleep(Duration::from_millis(2500));
    let mut age_before_the_pause = 0;
    client.until("%pause", |event| match event {
        Event::Notification(Notification::ExtendedOutput { age_ms, .. }) => {
            age_before_the_pause = age_before_the_pause.max(*age_ms);
            None
        }
        Event::Notification(Notification::Pause { pane: paused }) if *paused == pane => Some(()),
        _ => None,
    });
    assert!(age_before_the_pause > 0, "the output before the pause should say it was late");

    // Nothing more comes for the pane, however much it prints, until it is continued.
    let quiet_until = Instant::now() + Duration::from_millis(300);
    let time_left = || quiet_until.saturating_duration_since(Instant::now());
    while let Some(event) = client.session.next_event_timeout(time_left()).unwrap() {
        assert!(!matches!(&event, Event::Notification(output) if output.pane_output().is_some()), "{event:?}");
    }

    // Stop the program, continue the pane, and pick the screen up from tmux.
    client.session.handle().send_keys(pane, b"\x03").unwrap();
    client.session.call(&commands::continue_pane(pane)).unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        let state = client.session.pane_state(pane, 0).unwrap();
        let row = state.info.cursor_y as usize;
        if state.screen[row] == b"$ " && state.screen[row - 2] == b"line" {
            break;
        }
        assert!(Instant::now() < deadline, "{}", text(&state.screen));
        std::thread::sleep(Duration::from_millis(10));
    }
    client.type_line(pane, "echo back-again");
    client.output_until(pane, "back-again\r\n$ ");
}

#[test]
fn detaching_ends_the_client_and_leaves_the_session_running() {
    let Some(server) = TestServer::new("detaching_ends_the_client_and_leaves_the_session_running") else { return };
    let mut client = server.new_session("staying", 80, 24);
    let (window, pane) = client.first_pane();
    client.type_line(pane, "echo kept-across-detach");
    client.output_until(pane, "kept-across-detach\r\n$ ");

    // By hand, to see what tmux says on the way out: the reply, %exit, then the end.
    let detach = client.session.send(&commands::detach()).unwrap();
    let mut seen = Vec::new();
    let stderr = client.until("the client to end", |event| {
        seen.push(event.clone());
        match event {
            Event::Closed { stderr } => Some(stderr.clone()),
            _ => None,
        }
    });
    assert_eq!(stderr, "");
    assert!(
        seen.iter().any(|event| matches!(event, Event::Reply { id: Some(id), block } if *id == detach && block.ok))
    );
    assert_eq!(seen[seen.len() - 2], Event::Notification(Notification::Exit { reason: None }));
    assert!(matches!(client.session.next_event(), Err(Error::Closed)));
    assert!(matches!(client.session.send("list-windows"), Err(Error::Closed)));
    drop(client);

    // The session is still there, with the same window, pane and screen.
    let mut again = server.attach("staying");
    let snapshot = again.session.snapshot(0).unwrap();
    assert_eq!((snapshot.windows[0].id, snapshot.panes[0].info.id), (window, pane));
    assert!(text(&snapshot.panes[0].screen).contains("\nkept-across-detach\n"));
    // The short way.
    again.session.detach().unwrap();

    // Dropping a session detaches as well: the server outlives it and can be attached again.
    drop(server.attach("staying"));
    let mut third = server.attach("staying");
    assert_eq!(third.session.snapshot(0).unwrap().panes[0].info.id, pane);
}

#[test]
fn a_session_that_does_not_exist_is_refused_in_words() {
    let Some(server) = TestServer::new("a_session_that_does_not_exist_is_refused_in_words") else { return };
    let _keeps_the_server_up = server.new_session("present", 80, 24);

    let mut client = Client::start(&server.config(Attach::Existing { name: Some("absent".into()) }));
    let refusal = client.until("the outcome of attaching", |event| match event {
        Event::Reply { id: None, block } => Some(block.clone()),
        _ => None,
    });
    assert!(!refusal.ok);
    assert_eq!(refusal.text(), "can't find session: absent");
    client.until("%exit", |event| matches!(event, Event::Notification(Notification::Exit { .. })).then_some(()));
    client.until("the end", |event| matches!(event, Event::Closed { .. }).then_some(()));

    // A name is taken whole: "pres" does not attach to "present".
    let mut client = Client::start(&server.config(Attach::Existing { name: Some("pres".into()) }));
    let refusal = client.until("the outcome of attaching", |event| match event {
        Event::Reply { id: None, block } => Some(block.clone()),
        _ => None,
    });
    assert!(!refusal.ok, "{refusal:?}");

    // Creating it if absent, attaching if present.
    let mut config = server.config(Attach::NewOrExisting { name: "present".into() });
    config.size = Some((80, 24));
    let mut client = Client::start(&config);
    let session = client.until("%session-changed", |event| match event {
        Event::Notification(Notification::SessionChanged { name, .. }) => Some(name.clone()),
        _ => None,
    });
    assert_eq!(session, "present");
    assert_eq!(client.session.snapshot(0).unwrap().session_name, "present");
}

#[test]
fn the_session_ending_ends_the_client() {
    let Some(server) = TestServer::new("the_session_ending_ends_the_client") else { return };
    let mut client = server.new_session("short-lived", 80, 24);
    let (_, pane) = client.first_pane();
    // The shell of the only pane exits: no pane, no window, no session.
    client.type_line(pane, "exit");
    client.until("%exit", |event| matches!(event, Event::Notification(Notification::Exit { .. })).then_some(()));
    client.until("the end", |event| matches!(event, Event::Closed { .. }).then_some(()));
    assert!(matches!(client.session.call("list-windows"), Err(Error::Closed)));
}

#[test]
fn a_server_that_cannot_be_reached_is_reported_not_waited_for() {
    let Some(server) = TestServer::new("a_server_that_cannot_be_reached_is_reported_not_waited_for") else { return };

    // A socket in a directory that does not exist: tmux says so within the protocol.
    let mut config = server.config(Attach::Existing { name: None });
    config.server = Server::Path("no-such-directory/tmux.sock".into());
    let mut client = Client::start(&config);
    let reason = client.until("%exit", |event| match event {
        Event::Notification(Notification::Exit { reason }) => Some(reason.clone()),
        _ => None,
    });
    assert_eq!(reason.as_deref(), Some("server exited unexpectedly"));
    client.until("the end", |event| matches!(event, Event::Closed { .. }).then_some(()));

    // A socket path longer than the system allows: tmux gives up before speaking the protocol,
    // and what it printed instead comes with the end.
    config.server = Server::Path("long-".repeat(40).into());
    let mut client = Client::start(&config);
    let stderr = client.until("the end", |event| match event {
        Event::Closed { stderr } => Some(stderr.clone()),
        _ => None,
    });
    assert!(stderr.contains("too long"), "{stderr:?}");
    assert!(matches!(client.session.call("list-windows"), Err(Error::Closed)));
}

#[test]
fn pane_state_commands_can_be_sent_without_waiting() {
    // What a user interface on a main loop does: send, and pick the replies out of the events.
    let Some(server) = TestServer::new("pane_state_commands_can_be_sent_without_waiting") else { return };
    let mut client = server.new_session("async", 80, 24);
    let (_, pane) = client.first_pane();

    let ids = client.session.handle().send_all(&PaneState::commands(pane, 50)).unwrap();
    let mut replies = Vec::new();
    client.until("the replies", |event| {
        if let Event::Reply { id: Some(id), block } = event
            && ids.contains(id)
        {
            replies.push(block.clone());
        }
        (replies.len() == ids.len()).then_some(())
    });
    let state = PaneState::from_replies(pane, 50, &replies).unwrap();
    assert_eq!(state.info.id, pane);
    assert_eq!(state.screen[0], b"$ ");
    assert!(state.history.is_empty(), "{state:?}");
}
