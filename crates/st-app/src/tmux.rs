//! A tmux session shown as tabs and panes of the window (tmux control mode, through `st-tmux`).
//!
//! Each tmux window is a tab and each tmux pane a terminal in it, laid out as tmux lays them
//! out. tmux owns the panes: it decides their sizes, and splitting or closing one is asked of
//! it and shown when it reports the new layout. Closing a tab or the window only leaves the
//! session, whose programs run on in tmux.
//!
//! A worker thread owns the connection and passes what tmux says to the main loop; what the
//! user types goes straight to tmux from whichever thread has it.
//!
//! The connection is a tmux client of our own ("Attach to tmux"), or one the user started in a
//! pane with `tmux -CC`, also on another machine at the end of `ssh -t`. That pane is then the
//! gateway: it shows a line saying where the session went, Escape in it detaches, and it shows
//! the shell again once tmux has gone.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

use st_gtk::{Backend, ControlClient, ControlEvent, TerminalOptions, TerminalView};
use st_settings::Settings;
use st_tmux::{
    Attach, Config, Event, Handle, Layout, LayoutKind, Notification, PaneId, PaneState, Server, Session, Snapshot, WindowId,
    WindowInfo, commands,
};

use crate::panes;
use crate::window;

/// Seconds a pane may fall behind before tmux pauses it (`pause-after`) instead of throwing
/// the whole client out. A paused pane is resumed at once and its screen fetched again: what it
/// printed meanwhile is skipped, the screen is what it is now.
const PAUSE_AFTER: u32 = 10;
/// How long output from tmux is collected before the panes are fed and the window gets its turn.
const BATCH_BUDGET: Duration = Duration::from_millis(8);
/// Rows of each pane's history fetched when attaching.
const HISTORY: u32 = 2000;
/// The session attached to, or created, when none is named.
const SESSION: &str = "smarterterm";

thread_local! {
    /// The tmux session this process shows, if any. One at a time for now.
    static CLIENT: RefCell<Option<Client>> = const { RefCell::new(None) };
}

struct Client {
    handle: Handle,
    requests: std::sync::mpsc::Sender<Request>,
    tabs: glib::WeakRef<adw::TabView>,
    options: TerminalOptions,
    windows: HashMap<WindowId, adw::Bin>,
    panes: HashMap<PaneId, TerminalView>,
    /// The pane tmux has as the current one of each window: where the keyboard belongs.
    active: HashMap<WindowId, PaneId>,
    /// The size last told to tmux, in cells.
    size: (u32, u32),
    /// A window was asked for from this terminal: when it comes, its tab is the one to show.
    awaiting_window: bool,
    /// The pane whose program is the tmux client, when the user started it there.
    gateway: Option<glib::WeakRef<TerminalView>>,
}

/// What the main loop asks of the worker, which alone may wait for tmux's answers.
enum Request {
    Windows,
    Detach,
}

/// What the worker tells the main loop.
enum Update {
    Started(Box<Snapshot>),
    /// A pane tmux had paused, resumed: its screen as it is now, to replace what is shown.
    Resynced(Box<PaneState>),
    Windows(Vec<WindowInfo>),
    Said(Notification),
    Closed(String),
}

/// What a tmux pane's terminal types into: the pane, through tmux.
struct PaneInput {
    handle: Handle,
    pane: PaneId,
}

impl Write for PaneInput {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.handle.send_keys(self.pane, bytes).map_err(|err| std::io::Error::other(err.to_string()))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A tmux pane as the terminal widget sees it. tmux decides its size, and closing the widget
/// must not end the pane: that is asked for explicitly ([`kill_pane`]).
struct PaneBackend;

impl Backend for PaneBackend {
    fn resize(&mut self, _geometry: st_pty::PtyGeometry) {}

    fn kill(&mut self) {}
}

/// Whether a terminal shows a pane of the tmux session.
pub fn owns(pane: &TerminalView) -> bool {
    CLIENT.with_borrow(|client| client.as_ref().is_some_and(|client| client.panes.values().any(|view| view == pane)))
}

fn pane_id(pane: &TerminalView) -> Option<(Handle, PaneId)> {
    CLIENT.with_borrow(|client| {
        let client = client.as_ref()?;
        let id = client.panes.iter().find(|(_, view)| *view == pane)?.0;
        Some((client.handle.clone(), *id))
    })
}

/// Ask tmux to split a pane; the new pane appears when tmux reports the layout.
pub fn split(pane: &TerminalView, down: bool) {
    if let Some((handle, id)) = pane_id(pane) {
        let how = if down { commands::Split::Below } else { commands::Split::Right };
        handle.send(&commands::split_window(id, how)).ok();
    }
}

/// Ask tmux for a new window in the session `pane` belongs to; its tab appears when tmux
/// reports the window.
pub fn new_window(pane: &TerminalView) {
    if let Some((handle, _)) = pane_id(pane)
        && handle.send(&commands::new_window()).is_ok()
    {
        CLIENT.with_borrow_mut(|client| {
            if let Some(client) = client.as_mut() {
                client.awaiting_window = true;
            }
        });
    }
}

/// Ask tmux to end a pane and the program in it.
pub fn kill_pane(pane: &TerminalView) {
    if let Some((handle, id)) = pane_id(pane) {
        handle.send(&commands::kill_pane(id)).ok();
    }
}

/// Leave the session: its tabs go, its programs stay in tmux. `closing` is a tab that is
/// already being closed by whoever calls, and is left to them.
pub fn detach(closing: Option<&adw::TabPage>) {
    let Some(mut client) = CLIENT.take() else { return };
    client.requests.send(Request::Detach).ok();
    if let (Some(closing), Some(tabs)) = (closing, client.tabs.upgrade()) {
        client.windows.retain(|_, root| window::page_of(&tabs, root).as_ref() != Some(closing));
    }
    close_tabs(&client, None);
}

/// The tmux server to use. A test, or someone with several servers, names the socket in
/// `SMARTERTERM_TMUX_SOCKET`; otherwise it is tmux's default.
fn server() -> Server {
    match std::env::var_os("SMARTERTERM_TMUX_SOCKET") {
        Some(path) if !path.is_empty() => Server::Path(path.into()),
        _ => Server::Default,
    }
}

/// The names of the sessions the tmux server has, most recently used first. Empty when no
/// server is running or tmux is not installed.
fn sessions() -> Vec<String> {
    let mut command = std::process::Command::new("tmux");
    if let Server::Path(path) = server() {
        command.arg("-S").arg(path);
    }
    let listed = command.args(["list-sessions", "-F", "#{session_activity}\t#{session_name}"]).stderr(std::process::Stdio::null()).output();
    let Ok(listed) = listed else { return Vec::new() };
    let text = String::from_utf8_lossy(&listed.stdout);
    let mut sessions: Vec<(u64, String)> = text
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(activity, name)| (activity.parse().unwrap_or(0), name.to_string()))
        .collect();
    sessions.sort_by_key(|(activity, _)| std::cmp::Reverse(*activity));
    sessions.into_iter().map(|(_, name)| name).collect()
}

/// Show a tmux session in tabs of this window. With one already showing, its first tab is
/// selected. If the server has sessions, the user chooses among them (or a new one); if it has
/// none, a session named `smarterterm` is created.
pub fn attach(tabs: &adw::TabView, settings: &Settings) {
    let showing = CLIENT.with_borrow(|client| client.as_ref().and_then(|client| client.windows.values().next().cloned()));
    if let Some(root) = showing {
        if let Some(page) = window::page_of(tabs, &root) {
            tabs.set_selected_page(&page);
        }
        return;
    }
    let existing = sessions();
    if existing.is_empty() || existing == [SESSION] {
        return attach_to(tabs, settings, SESSION);
    }
    // Which one? The existing sessions, most recently used first, then a new one.
    let mut choices = existing.clone();
    if !choices.iter().any(|name| name == SESSION) {
        choices.push(format!("{SESSION} (new)"));
    }
    let names: Vec<&str> = choices.iter().map(String::as_str).collect();
    let list = gtk::DropDown::from_strings(&names);
    let dialog = adw::AlertDialog::builder()
        .heading("Attach to tmux")
        .body("The session is shown as tabs and panes of this window. Closing them leaves it running.")
        .extra_child(&list)
        .default_response("attach")
        .close_response("cancel")
        .build();
    dialog.add_responses(&[("cancel", "Cancel"), ("attach", "Attach")]);
    dialog.set_response_appearance("attach", adw::ResponseAppearance::Suggested);
    dialog.connect_response(None, glib::clone!(
        #[weak]
        tabs,
        #[weak]
        list,
        move |_, response| {
            if response == "attach" {
                let name = existing.get(list.selected() as usize).map_or(SESSION, String::as_str);
                attach_to(&tabs, &window::current_settings(), name);
            }
        }
    ));
    dialog.present(tabs.root().as_ref());
}

/// Attach to the session called `name`, creating it if it does not exist.
fn attach_to(tabs: &adw::TabView, settings: &Settings, name: &str) {
    let options = window::options_for(settings, settings.default_profile());
    let mut config = Config::new(server(), Attach::NewOrExisting { name: name.into() });
    let size = client_size(tabs, &options);
    config.size = Some(size);
    match Session::spawn(&config) {
        Ok(session) => start(tabs, options, session, size, None),
        Err(err) => say(tabs, &format!("tmux could not be started: {err}")),
    }
}

/// What happens to a pane's program as a tmux control-mode client (`tmux -CC`).
pub fn control_event(tabs: &adw::TabView, pane: &TerminalView, event: ControlEvent) {
    let is_gateway = |client: &Client| client.gateway.as_ref().and_then(|gateway| gateway.upgrade()).as_ref() == Some(pane);
    match event {
        ControlEvent::Started(ControlClient { output, mut input }) => {
            if CLIENT.with_borrow(|client| client.is_some()) {
                // One session at a time: this one is left at once, and what it says on the
                // way out is read so that its end reaches the pane.
                std::thread::spawn(move || std::io::copy(&mut { output }, &mut std::io::sink()));
                input.write_all(format!("{}\n", commands::detach()).as_bytes()).ok();
                return say(tabs, "tmux: a session is already shown in tabs, so the one started in this pane was detached");
            }
            let settings = window::current_settings();
            // The tabs look like the pane the session came from.
            let name = pane.profile();
            let profile = settings.profiles.iter().find(|profile| profile.name == name).unwrap_or(settings.default_profile());
            let options = window::options_for(&settings, profile);
            let size = client_size(tabs, &options);
            match Session::from_streams(output, input) {
                Ok(session) => {
                    pane.feed_output(GATEWAY_NOTICE.as_bytes());
                    start(tabs, options, session, size, Some(pane));
                }
                Err(err) => {
                    pane.leave_control_mode();
                    say(tabs, &format!("tmux could not be shown: {err}"));
                }
            }
        }
        ControlEvent::Escape => {
            if CLIENT.with_borrow(|client| client.as_ref().is_some_and(is_gateway)) {
                detach(None);
            }
            // A client that does not answer (the connection to it broke) is let go after a while.
            glib::timeout_add_local_once(
                LEAVE_AFTER,
                glib::clone!(
                    #[weak]
                    pane,
                    move || {
                        if pane.in_control_mode() {
                            pane.leave_control_mode();
                            pane.feed_output(b"\r\n[tmux did not answer; the pane was taken back]\r\n");
                        }
                    }
                ),
            );
        }
        // The worker sees the end of the client's output too, and closes the tabs.
        ControlEvent::Ended => {}
    }
}

/// What the pane that runs `tmux -CC` shows while its session is in tabs.
const GATEWAY_NOTICE: &str = "\r\n\x1b[2m[tmux: the session is shown in its own tabs. Esc here detaches; it keeps running.]\x1b[0m\r\n";
/// How long a control-mode client may take to leave when asked before its pane is taken back.
const LEAVE_AFTER: Duration = Duration::from_secs(3);

/// Show the session a tmux client is attached to, in tabs of `tabs`.
fn start(tabs: &adw::TabView, options: TerminalOptions, session: Session, size: (u32, u32), gateway: Option<&TerminalView>) {
    // tmux lays its panes out cell by cell, with a one-cell divider between them: padding
    // round each pane would not fit in what it decides.
    let options = TerminalOptions { padding: st_gtk::Padding::default(), ..options };
    let handle = session.handle();
    let (requests, for_worker) = std::sync::mpsc::channel();
    let (updates, incoming) = async_channel::unbounded();
    let spawned = std::thread::Builder::new().name("tmux-client".into()).spawn(move || worker(session, size, for_worker, updates));
    if spawned.is_err() {
        return say(tabs, "tmux could not be attached: no thread for it");
    }
    CLIENT.set(Some(Client {
        handle,
        requests,
        tabs: tabs.downgrade(),
        options,
        windows: HashMap::new(),
        panes: HashMap::new(),
        active: HashMap::new(),
        size,
        awaiting_window: false,
        gateway: gateway.map(|pane| pane.downgrade()),
    }));
    glib::spawn_future_local(async move {
        while let Ok(first) = incoming.recv().await {
            // tmux reports output a line or so at a time. Whatever has arrived is taken
            // together, up to a time budget, and each pane is fed its share in one piece: a
            // pane that floods then costs one repaint per budget, not one per line.
            let started = std::time::Instant::now();
            let mut output: Vec<(PaneId, Vec<u8>)> = Vec::new();
            let mut next = Some(first);
            while let Some(update) = next.take() {
                match update {
                    Update::Said(Notification::Output { pane, data }) | Update::Said(Notification::ExtendedOutput { pane, data, .. }) => {
                        match output.last_mut() {
                            Some((last, bytes)) if *last == pane => bytes.extend_from_slice(&data),
                            _ => output.push((pane, data)),
                        }
                    }
                    // Anything else is about panes and windows as they are after that output.
                    other => {
                        feed_panes(&mut output);
                        apply(other);
                    }
                }
                if started.elapsed() < BATCH_BUDGET {
                    next = incoming.try_recv().ok();
                }
            }
            feed_panes(&mut output);
            // More may be waiting already. The window draws and answers first.
            glib::timeout_future_with_priority(glib::Priority::DEFAULT_IDLE, Duration::ZERO).await;
        }
    });
    // Windows follow the size of the client: keep telling tmux how many cells there are.
    glib::timeout_add_local(
        Duration::from_millis(300),
        glib::clone!(
            #[weak]
            tabs,
            #[upgrade_or]
            glib::ControlFlow::Break,
            move || {
                CLIENT.with_borrow_mut(|client| {
                    let Some(client) = client.as_mut() else { return glib::ControlFlow::Break };
                    let size = client_size(&tabs, &client.options);
                    if size != client.size {
                        client.size = size;
                        client.handle.send(&commands::client_size(size.0, size.1)).ok();
                    }
                    glib::ControlFlow::Continue
                })
            }
        ),
    );
}

/// Give each pane the output collected for it, in the order it came.
fn feed_panes(output: &mut Vec<(PaneId, Vec<u8>)>) {
    for (pane, bytes) in output.drain(..) {
        let view = CLIENT.with_borrow(|client| client.as_ref().and_then(|client| client.panes.get(&pane).cloned()));
        if let Some(view) = view {
            view.feed_output(&bytes);
        }
    }
}

/// The connection's own thread: the first picture of the session, then tmux's notifications
/// as they come, with the main loop's requests answered in between.
fn worker(mut session: Session, size: (u32, u32), requests: std::sync::mpsc::Receiver<Request>, updates: async_channel::Sender<Update>) {
    let send = |update: Update| updates.send_blocking(update).is_ok();
    // The size first, so that the panes are captured as they will be shown. A client that
    // came from a pane would otherwise have that pane's size.
    if let Err(err) = session.call(&commands::client_size(size.0, size.1)) {
        send(Update::Closed(err.to_string()));
        return;
    }
    match session.snapshot(HISTORY) {
        Ok(snapshot) => {
            if !send(Update::Started(Box::new(snapshot))) {
                return;
            }
        }
        Err(err) => {
            send(Update::Closed(err.to_string()));
            return;
        }
    }
    // Flow control: a pane that floods the connection is paused rather than the client dropped.
    // A tmux without it (before 3.2) says no, and the client works as before.
    session.call(&commands::pause_after(Some(PAUSE_AFTER))).ok();
    loop {
        match requests.try_recv() {
            Ok(Request::Windows) => {
                let windows = session.call(&commands::list_windows()).and_then(|reply| st_tmux::parse_windows(&reply));
                if let Ok(windows) = windows {
                    send(Update::Windows(windows));
                }
                continue;
            }
            // The main loop has gone, or asks to leave: either way the session is left running.
            Ok(Request::Detach) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                session.detach().ok();
                return;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        match session.next_event_timeout(Duration::from_millis(50)) {
            Ok(Some(Event::Notification(Notification::Pause { pane }))) => {
                // Resume first, then take the screen: output after the picture flows again,
                // and what is already in the picture is not shown twice (`pane_state` sees to it).
                if session.call(&commands::continue_pane(pane)).is_ok()
                    && let Ok(state) = session.pane_state(pane, HISTORY)
                    && !send(Update::Resynced(Box::new(state)))
                {
                    return;
                }
            }
            Ok(Some(Event::Notification(notification))) => {
                if !send(Update::Said(notification)) {
                    return;
                }
            }
            Ok(Some(Event::Closed { stderr })) => {
                send(Update::Closed(stderr));
                return;
            }
            Ok(Some(Event::Reply { .. })) | Ok(None) => {}
            Err(err) => {
                send(Update::Closed(err.to_string()));
                return;
            }
        }
    }
}

/// Carry out on the main loop what the worker reports.
fn apply(update: Update) {
    match update {
        Update::Started(snapshot) => {
            for window in &snapshot.windows {
                show_window(window);
            }
            // What each pane had on screen before we came.
            CLIENT.with_borrow(|client| {
                let Some(client) = client.as_ref() else { return };
                for state in &snapshot.panes {
                    if let Some(view) = client.panes.get(&state.info.id) {
                        view.feed_output(&state.replay());
                    }
                }
            });
            select_active(&snapshot.windows);
        }
        Update::Windows(windows) => {
            let known: Vec<WindowId> = CLIENT.with_borrow(|client| client.as_ref().map(|client| client.windows.keys().copied().collect()).unwrap_or_default());
            for window in &windows {
                show_window(window);
            }
            // A window made elsewhere opens behind the tab in view; one asked for here is
            // what the user wants to see and type into.
            if let Some(new) = windows.iter().find(|window| !known.contains(&window.id))
                && CLIENT.with_borrow_mut(|client| client.as_mut().is_some_and(|client| std::mem::take(&mut client.awaiting_window)))
            {
                select_active(std::slice::from_ref(new));
            }
        }
        Update::Said(notification) => said(notification),
        Update::Resynced(state) => {
            let view = CLIENT.with_borrow(|client| client.as_ref().and_then(|client| client.panes.get(&state.info.id).cloned()));
            if let Some(view) = view {
                // A clean terminal first: the picture is drawn onto an empty one.
                let mut bytes = b"\x1bc\x1b[3J".to_vec();
                bytes.extend_from_slice(&state.replay());
                let (rows, cols) = view.grid();
                view.feed_snapshot(rows, cols, &bytes);
            }
        }
        Update::Closed(reason) => {
            let Some(client) = CLIENT.take() else { return };
            let reason = reason.trim();
            close_tabs(&client, Some(if reason.is_empty() { "the tmux session has ended" } else { reason }));
        }
    }
}

fn said(notification: Notification) {
    if let Some((pane, data)) = notification.pane_output() {
        let view = CLIENT.with_borrow(|client| client.as_ref().and_then(|client| client.panes.get(&pane).cloned()));
        if let Some(view) = view {
            view.feed_output(data);
        }
        return;
    }
    match notification {
        // Every line tmux prints outside a reply is a notification. Plain text means the
        // client in a pane has gone without leaving control mode (killed, or the connection
        // behind it broke) and this is what the pane printed next: it gets its screen back.
        Notification::Other { name, rest } if name.is_empty() => {
            let gateway = CLIENT.with_borrow(|client| client.as_ref().and_then(|client| client.gateway.as_ref()?.upgrade()));
            let Some(gateway) = gateway else { return };
            gateway.leave_control_mode();
            gateway.feed_output(format!("{rest}\r\n").as_bytes());
            if let Some(client) = CLIENT.take() {
                close_tabs(&client, Some("the tmux client in the pane stopped without detaching"));
            }
        }
        Notification::LayoutChange { window, layout, .. } => {
            if let Ok(layout) = Layout::parse(&layout) {
                show_layout(window, &layout);
            }
        }
        // A new window is only named here; its layout has to be asked for.
        Notification::WindowAdd { .. } => {
            CLIENT.with_borrow(|client| {
                if let Some(client) = client.as_ref() {
                    client.requests.send(Request::Windows).ok();
                }
            });
        }
        // tmux moved to another pane (after a split, to the new one): the keyboard follows, if
        // that tab is the one in view.
        Notification::WindowPaneChanged { window, pane } => {
            let view = CLIENT.with_borrow_mut(|client| {
                let client = client.as_mut()?;
                // Remembered too: the pane's terminal may only come with the next layout.
                client.active.insert(window, pane);
                let view = client.panes.get(&pane)?.clone();
                let tabs = client.tabs.upgrade()?;
                let page = panes::root_of(&view).and_then(|root| window::page_of(&tabs, &root))?;
                (tabs.selected_page() == Some(page)).then_some(view)
            });
            if let Some(view) = view {
                panes::focus_later(&view);
            }
        }
        Notification::WindowClose { window } | Notification::UnlinkedWindowClose { window } => close_window(window),
        Notification::WindowRenamed { window, name } => {
            CLIENT.with_borrow(|client| {
                let Some(client) = client.as_ref() else { return };
                if let (Some(root), Some(tabs)) = (client.windows.get(&window), client.tabs.upgrade()) {
                    window::name_tab(&tabs, root, Some(&name));
                }
            });
        }
        _ => {}
    }
}

/// A tab for a tmux window, if it has none yet, then its panes as tmux lays them out.
fn show_window(info: &WindowInfo) {
    let known = CLIENT.with_borrow(|client| client.as_ref().is_some_and(|client| client.windows.contains_key(&info.id)));
    if !known {
        let Some((tabs, first)) = CLIENT.with_borrow_mut(|client| {
            let client = client.as_mut()?;
            let tabs = client.tabs.upgrade()?;
            let first = info.layout.panes().first().map(|geometry| pane_view(client, &tabs, geometry.pane))?;
            Some((tabs, first))
        }) else {
            return;
        };
        window::add_page(&tabs, first.upcast_ref(), &first, None, true);
        let Some(root) = panes::root_of(&first) else { return };
        window::name_tab(&tabs, &root, Some(&info.name));
        CLIENT.with_borrow_mut(|client| {
            if let Some(client) = client.as_mut() {
                client.windows.insert(info.id, root);
            }
        });
    }
    CLIENT.with_borrow_mut(|client| {
        if let Some(client) = client.as_mut() {
            client.active.insert(info.id, info.active_pane);
        }
    });
    show_layout(info.id, &info.layout);
}

/// The terminal for a tmux pane: the one already there, or a new one wired to the window.
fn pane_view(client: &mut Client, tabs: &adw::TabView, pane: PaneId) -> TerminalView {
    if let Some(view) = client.panes.get(&pane) {
        return view.clone();
    }
    let input = PaneInput { handle: client.handle.clone(), pane };
    let view = TerminalView::attach(Box::new(input), Box::new(PaneBackend), &client.options);
    window::wire_terminal(tabs, &view);
    client.panes.insert(pane, view.clone());
    view
}

/// Rebuild a tab's pane tree to match tmux's layout, keeping the terminals of panes that are
/// still there and dropping those of panes that are gone.
fn show_layout(window: WindowId, layout: &Layout) {
    let rebuilt = CLIENT.with_borrow_mut(|client| {
        let client = client.as_mut()?;
        let tabs = client.tabs.upgrade()?;
        let root = client.windows.get(&window)?.clone();
        let had_focus = panes::terminals(&root).into_iter().find(|pane| pane.has_focus());
        // Take the old tree apart first: a terminal can only be in one place.
        if let Some(top) = tabs.root() {
            top.set_focus(gtk::Widget::NONE);
        }
        let old = panes::terminals(&root);
        take_apart(root.child());
        root.set_child(gtk::Widget::NONE);
        let tree = build(client, &tabs, layout);
        root.set_child(Some(&tree));
        // Terminals of panes that tmux no longer has.
        let kept = panes::terminals(&root);
        for gone in old.iter().filter(|view| !kept.contains(view)) {
            client.panes.retain(|_, view| view != gone);
        }
        // The keyboard goes to the pane tmux has as current, else stays where it was.
        let current = client.active.get(&window).and_then(|pane| client.panes.get(pane)).cloned();
        let focus = current.or(had_focus).filter(|pane| kept.contains(pane)).or_else(|| kept.first().cloned());
        Some((tabs, focus))
    });
    if let Some((tabs, Some(pane))) = rebuilt
        && tabs.selected_page().is_some_and(|page| panes::root_of(&pane).and_then(|root| window::page_of(&tabs, &root)) == Some(page))
    {
        panes::focus_later(&pane);
    }
}

/// Detach every terminal under a pane tree from the `Paned`s that hold it.
fn take_apart(widget: Option<gtk::Widget>) {
    let Some(paned) = widget.and_downcast::<gtk::Paned>() else { return };
    let (start, end) = (paned.start_child(), paned.end_child());
    paned.set_start_child(gtk::Widget::NONE);
    paned.set_end_child(gtk::Widget::NONE);
    take_apart(start);
    take_apart(end);
}

/// The widgets for a layout: a terminal for a pane, nested `Paned`s for a row or a column.
fn build(client: &mut Client, tabs: &adw::TabView, layout: &Layout) -> gtk::Widget {
    let (cell_width, cell_height) = cell_size(&client.options);
    let (children, orientation) = match &layout.kind {
        LayoutKind::Pane(pane) => {
            let view = pane_view(client, tabs, *pane);
            view.set_fixed_grid(Some((layout.height as usize, layout.width as usize)));
            return view.upcast();
        }
        LayoutKind::LeftRight(children) => (children, gtk::Orientation::Horizontal),
        LayoutKind::TopBottom(children) => (children, gtk::Orientation::Vertical),
    };
    // A row of n panes is n-1 nested `Paned`s: the first child beside all the others.
    let mut rest: Option<gtk::Widget> = None;
    for child in children.iter().rev() {
        let widget = build(client, tabs, child);
        rest = Some(match rest {
            None => widget,
            Some(after) => {
                let cells = if orientation == gtk::Orientation::Horizontal {
                    child.width as f32 * cell_width
                } else {
                    child.height as f32 * cell_height
                };
                let paned = gtk::Paned::builder()
                    .orientation(orientation)
                    .start_child(&widget)
                    .end_child(&after)
                    .resize_start_child(false)
                    .resize_end_child(true)
                    .shrink_start_child(false)
                    .shrink_end_child(false)
                    .position(cells.ceil() as i32)
                    .build();
                if let Some(first) = child.panes().first() {
                    let horizontal = orientation == gtk::Orientation::Horizontal;
                    let (cell, now) = if horizontal { (cell_width, child.width) } else { (cell_height, child.height) };
                    follow_divider(&paned, first.pane, horizontal, cell, now);
                }
                paned.upcast()
            }
        });
    }
    rest.unwrap_or_else(|| gtk::Box::new(orientation, 0).upcast())
}

/// When the user has dragged a divider, ask tmux to resize the pane before it (`pane`, now
/// `cells` wide or high, a cell being `cell` pixels) to where the divider was let go. tmux
/// answers with a new layout, which is what then shows; a move of less than a cell goes back.
///
/// Only a drag counts, from button press to release: the position also changes when GTK fits
/// the divider into a window that is too small, and telling tmux of that would never end.
fn follow_divider(paned: &gtk::Paned, pane: PaneId, horizontal: bool, cell: f32, cells: u32) {
    let pressed_at = std::rc::Rc::new(std::cell::Cell::new(None::<i32>));
    let events = gtk::EventControllerLegacy::new();
    // On the way down: the press and release are the divider's own, or an inner divider's.
    events.set_propagation_phase(gtk::PropagationPhase::Capture);
    events.connect_event(glib::clone!(
        #[weak]
        paned,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, event| {
            match event.event_type() {
                gtk::gdk::EventType::ButtonPress => pressed_at.set(Some(paned.position())),
                gtk::gdk::EventType::ButtonRelease => {
                    if let Some(before) = pressed_at.take()
                        && paned.position() != before
                    {
                        let wanted = ((paned.position() as f32 / cell).round() as u32).max(1);
                        if wanted == cells {
                            paned.set_position((cells as f32 * cell).ceil() as i32);
                        } else {
                            let command = if horizontal { commands::resize_pane_width(pane, wanted) } else { commands::resize_pane_height(pane, wanted) };
                            CLIENT.with_borrow(|client| {
                                if let Some(client) = client.as_ref() {
                                    client.handle.send(&command).ok();
                                }
                            });
                        }
                    }
                }
                _ => {}
            }
            glib::Propagation::Proceed
        }
    ));
    paned.add_controller(events);
}

/// The tab of a tmux window that has closed goes; when the last one goes, so does the client.
fn close_window(window: WindowId) {
    let left = CLIENT.with_borrow_mut(|client| {
        let client = client.as_mut()?;
        let root = client.windows.remove(&window)?;
        client.active.remove(&window);
        let gone = panes::terminals(&root);
        client.panes.retain(|_, view| !gone.contains(view));
        let tabs = client.tabs.upgrade()?;
        Some((tabs, root, client.windows.is_empty()))
    });
    let Some((tabs, root, last)) = left else { return };
    if last {
        // tmux says `%exit` next; nothing of ours is left to close then.
        CLIENT.take();
    }
    if let Some(page) = window::page_of(&tabs, &root) {
        tabs.close_page(&page);
    }
}

/// Close the tabs that showed the session, saying why if there is something to say. The pane
/// the session was started from, if it was, is shown again.
fn close_tabs(client: &Client, reason: Option<&str>) {
    let Some(tabs) = client.tabs.upgrade() else { return };
    if let Some(reason) = reason {
        say(&tabs, &format!("tmux: {reason}"));
    }
    for root in client.windows.values() {
        if let Some(page) = window::page_of(&tabs, root) {
            tabs.close_page(&page);
        }
    }
    if let Some(gateway) = client.gateway.as_ref().and_then(|gateway| gateway.upgrade()) {
        if let Some(page) = panes::root_of(&gateway).and_then(|root| window::page_of(&tabs, &root)) {
            tabs.set_selected_page(&page);
        }
        panes::focus_later(&gateway);
    }
}

/// Select the tab of the window tmux has as its current one.
fn select_active(windows: &[WindowInfo]) {
    CLIENT.with_borrow(|client| {
        let Some(client) = client.as_ref() else { return };
        let Some(tabs) = client.tabs.upgrade() else { return };
        let active = windows.iter().find(|window| window.active).or(windows.first());
        let Some(root) = active.and_then(|window| client.windows.get(&window.id)) else { return };
        if let Some(page) = window::page_of(&tabs, root) {
            tabs.set_selected_page(&page);
        }
        if let Some(pane) = panes::terminals(root).first() {
            panes::focus_later(pane);
        }
    });
}

/// One cell of a terminal with these options, in pixels.
fn cell_size(options: &TerminalOptions) -> (f32, f32) {
    thread_local! {
        /// A terminal that is never shown, kept to measure cells with: font description to size.
        static MEASURED: RefCell<Option<(String, (f32, f32))>> = const { RefCell::new(None) };
    }
    MEASURED.with_borrow_mut(|measured| match measured {
        Some((font, size)) if *font == options.font => *size,
        _ => {
            let probe = TerminalView::attach(Box::new(std::io::sink()), Box::new(PaneBackend), options);
            let size = probe.cell_size();
            *measured = Some((options.font.clone(), size));
            size
        }
    })
}

/// How many cells the tab area holds: the size tmux is told its client has.
fn client_size(tabs: &adw::TabView, options: &TerminalOptions) -> (u32, u32) {
    let (cell_width, cell_height) = cell_size(options);
    let (width, height) = (tabs.width().max(1) as f32, tabs.height().max(1) as f32);
    (((width / cell_width).floor() as u32).max(20), ((height / cell_height).floor() as u32).max(5))
}

fn say(tabs: &adw::TabView, text: &str) {
    eprintln!("smarterterm: {text}");
    if let Some(toasts) = tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
        crate::window::toast(&toasts, text, 10);
    }
}
