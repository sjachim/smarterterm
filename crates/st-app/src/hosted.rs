//! Panes whose programs outlive the window (`"keepSessionsRunning"`, experimental).
//!
//! Such a pane's program runs under a session host (`sthost`, crate `st-session`), a small
//! process of its own that keeps the PTY and a picture of the screen. The window is only a
//! client: closing it lets go of the session, and a later window attaches to it again and is
//! handed the screen and history as they are by then. Closing the pane or its tab still ends
//! the program.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gtk::glib;
use gtk::prelude::*;

use st_gtk::{Backend, TerminalOptions, TerminalView};
use st_pty::{Command, PtyGeometry};
use st_session::{Control, DetachReason, Event, HostConfig};

thread_local! {
    /// Ids of the panes of this process that show a hosted session.
    static HOSTED: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// Whether a pane shows a hosted session, which a saved layout can find again by the pane's id.
pub fn is_hosted(pane: &TerminalView) -> bool {
    HOSTED.with_borrow(|hosted| hosted.contains(&pane.id()))
}

/// A hosted session as the terminal widget sees it.
struct HostBackend {
    control: Control,
    program: Option<u32>,
    /// False once the session has ended or is no longer ours: nothing may be asked of it then
    /// (it may have been taken over by another window).
    ours: Arc<AtomicBool>,
}

impl Backend for HostBackend {
    fn resize(&mut self, geometry: PtyGeometry) {
        if self.ours.load(Ordering::Relaxed) {
            self.control.resize(geometry).ok();
        }
    }

    fn process_id(&self) -> Option<u32> {
        self.program
    }

    fn kill(&mut self) {
        if self.ours.swap(false, Ordering::Relaxed) {
            self.control.kill().ok();
        }
    }

    /// The window closes: the session is let go and its program runs on.
    fn release(&mut self) {
        if self.ours.swap(false, Ordering::Relaxed) {
            self.control.detach().ok();
        }
    }
}

/// Start `command` under a new session host and return a terminal attached to it. `Err` is a
/// message for the user.
pub fn start(command: &Command, options: &TerminalOptions) -> Result<TerminalView, String> {
    let sthost = crate::agent::locate_tool("sthost", "SMARTERTERM_STHOST")
        .ok_or("`sthost` was not found next to smarterterm or on PATH; build it with `cargo build -p st-session`")?;
    // The session is named after the pane, which the program also learns from its environment.
    let id = st_proto::new_session_id();
    let mut command = command.clone();
    command.env.push((st_proto::PANE_ENV.into(), id.clone()));
    let mut config = HostConfig::new(id.clone(), command);
    config.scrollback = options.emulator.scrollback;
    let mut host = st_session::launch(&sthost, &config).map_err(|err| format!("{err:#}"))?;
    // The host is a process of its own from here on; only its exit status is collected.
    std::thread::Builder::new().name("sthost-wait".into()).spawn(move || host.wait().ok()).ok();
    connect(&id, options).ok_or_else(|| "the session host started but could not be attached to".to_string())
}

/// A terminal attached to the session `id`, if that session is still there.
pub fn reattach(id: &str, options: &TerminalOptions) -> Option<TerminalView> {
    connect(id, options)
}

fn connect(id: &str, options: &TerminalOptions) -> Option<TerminalView> {
    let session = st_session::attach(id, None).ok()?;
    let program = st_session::socket_path(id).ok().and_then(|socket| st_session::info_at(&socket).ok()).and_then(|info| info.program_pid);
    let (mut events, control) = session.split();
    let ours = Arc::new(AtomicBool::new(true));
    let backend = HostBackend { control: control.clone(), program, ours: ours.clone() };
    let view = TerminalView::attach(Box::new(control), Box::new(backend), options);
    view.set_id(id);
    HOSTED.with_borrow_mut(|hosted| hosted.insert(id.to_string()));

    // Bounded, so that a program printing faster than the window draws is slowed down at the
    // host instead of filling memory here.
    let (tx, rx) = async_channel::bounded::<Event>(32);
    std::thread::Builder::new()
        .name("session-reader".into())
        .spawn(move || {
            while let Ok(Some(event)) = events.next_event() {
                if tx.send_blocking(event).is_err() {
                    break;
                }
            }
        })
        .ok()?;
    let weak = view.downgrade();
    let id = id.to_string();
    glib::spawn_future_local(async move {
        // The exit code if the program ended; a connection that just stops is a host that died.
        let mut ended = Some(1);
        while let Ok(event) = rx.recv().await {
            let Some(view) = weak.upgrade() else { break };
            match event {
                Event::Snapshot(snapshot) => view.feed_snapshot(snapshot.rows, snapshot.cols, &snapshot.bytes),
                Event::Output(bytes) => view.feed_output(&bytes),
                Event::Exited(code) => {
                    ended = Some(code);
                    break;
                }
                // Another window has the session now: the program stays, and this pane says
                // where it went until it is closed.
                Event::Detached(DetachReason::TakenOver) => {
                    view.show_taken();
                    ended = None;
                    break;
                }
                Event::Detached(_) => {
                    ended = Some(0);
                    break;
                }
            }
        }
        ours.store(false, Ordering::Relaxed);
        HOSTED.with_borrow_mut(|hosted| hosted.remove(&id));
        if let (Some(view), Some(code)) = (weak.upgrade(), ended) {
            view.report_exit(code);
        }
    });
    Some(view)
}
