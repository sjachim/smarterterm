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
//! Several sessions may be shown at once, each through a client of its own. A connection is a
//! tmux client of ours ("Attach to tmux"), or one the user started in a pane with `tmux -CC`,
//! also on another machine at the end of `ssh -t`. That pane is then the
//! gateway: it shows a line saying where the session went, Escape in it detaches, and it shows
//! the shell again once tmux has gone.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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
const SESSION: &str = st_settings::DEFAULT_TMUX_SESSION;
/// For the connection of a profile that opens in its tmux session: `ssh` notices within a
/// minute that the host no longer answers, so the session can be shown again when it does.
/// (A connection shared with panes already open keeps the settings it was made with.)
const KEEPALIVE: [&str; 4] = ["-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4"];
/// A connection that broke sooner than this is not tried again by itself: something other
/// than the network is wrong.
const SETTLED_AFTER: Duration = Duration::from_secs(20);
/// How long a host that stopped answering is looked for.
const LOOK_FOR: Duration = Duration::from_secs(24 * 3600);

thread_local! {
    /// The hosts whose connection was lost and that are being looked for, to show their
    /// session again.
    static AWAITED: RefCell<Vec<Awaited>> = const { RefCell::new(Vec::new()) };
    /// The panes opened by "Attach to tmux on this host": a session already shown, or still
    /// on its way, is not attached to a second time.
    static HOST_GATEWAYS: RefCell<Vec<HostGateway>> = const { RefCell::new(Vec::new()) };
    /// The tmux clients this process shows sessions through, by an id of ours: one per session
    /// in tabs (several may be shown at once, in one window or several).
    static CLIENTS: RefCell<HashMap<ClientId, Client>> = RefCell::new(HashMap::new());
    static NEXT_CLIENT: Cell<ClientId> = const { Cell::new(1) };
}

type ClientId = u64;

/// A pane opened by "Attach to tmux on this host": `ssh` to the host, and tmux there as a
/// control-mode client. It is a tab while it logs in, and out of view once the session's own
/// tabs are there; how it ended is then said in the window.
struct HostGateway {
    /// The session on the host.
    session: String,
    /// Opened by a profile that opens in its session (`tmuxSession`): a lost connection is
    /// taken up again when the host answers.
    auto: bool,
    started: Instant,
    pane: glib::WeakRef<TerminalView>,
    /// The pane itself while it is out of view: nothing else holds it then.
    hidden: Option<TerminalView>,
    host: String,
    /// The profile it was opened with: what "Attach Again" opens.
    profile: String,
    /// The window it was opened in.
    tabs: glib::WeakRef<adw::TabView>,
    /// The user left the session (closed its tabs): its end is no news.
    left: bool,
    /// tmux's side has ended, with what it said; `ssh`'s exit code is still to come.
    closed: Option<String>,
    /// `ssh` has ended with this code; tmux's side is still to be heard of.
    exited: Option<u32>,
}

/// `ssh`'s own exit code for a connection that failed or broke (anything else is the code
/// of the program it ran).
const SSH_CONNECTION_ENDED: u32 = 255;

/// Do `f` with the entry of a gateway that is out of view.
fn with_hidden_gateway<R>(pane: &TerminalView, f: impl FnOnce(&mut HostGateway) -> R) -> Option<R> {
    HOST_GATEWAYS.with_borrow_mut(|gateways| gateways.iter_mut().find(|entry| entry.hidden.as_ref() == Some(pane)).map(f))
}

/// Once the session's tabs are there, the tab that holds the connection to the host goes: it
/// has nothing to show. Its `ssh` runs on, out of view.
fn hide_host_gateway(id: ClientId) {
    let Some((tabs, gateway)) = with_client(id, |client| Some((client.tabs.upgrade()?, client.gateway.as_ref()?.upgrade()?))).flatten() else { return };
    let ours = HOST_GATEWAYS.with_borrow_mut(|gateways| {
        let entry = gateways.iter_mut().find(|entry| entry.pane.upgrade().as_ref() == Some(&gateway));
        entry.map(|entry| entry.hidden = Some(gateway.clone())).is_some()
    });
    if ours {
        window::take_out(&tabs, &gateway);
    }
}

/// tmux's side of a session on a host has ended, saying `reason`. Returns whether the
/// session's gateway is one out of view: its end is then reported here, once `ssh`'s exit
/// code tells a lost connection from a session that ended.
fn host_gateway_closed(gateway: Option<&TerminalView>, reason: &str) -> bool {
    let Some(gateway) = gateway else { return false };
    let Some(exited) = with_hidden_gateway(gateway, |entry| {
        entry.closed = Some(reason.to_string());
        entry.exited
    }) else {
        return false;
    };
    if let Some(code) = exited {
        report_host_gateway(gateway, code);
    }
    true
}

/// The program of `pane` has ended with `code`. Returns whether the pane is a gateway out of
/// view, which has no tab to show that in or to close.
pub fn host_gateway_exited(pane: &TerminalView, code: u32) -> bool {
    let Some(closed) = with_hidden_gateway(pane, |entry| {
        entry.exited = Some(code);
        entry.closed.is_some() || entry.left
    }) else {
        return false;
    };
    // If tmux's side has not been heard of yet, it is about to be: its output has ended.
    if closed {
        report_host_gateway(pane, code);
    }
    true
}

/// Say how a session on a host ended, and forget its gateway.
fn report_host_gateway(pane: &TerminalView, code: u32) {
    let entry = HOST_GATEWAYS.with_borrow_mut(|gateways| {
        let at = gateways.iter().position(|entry| entry.hidden.as_ref() == Some(pane))?;
        Some(gateways.remove(at))
    });
    let Some(entry) = entry else { return };
    let Some(tabs) = entry.tabs.upgrade() else { return };
    if entry.left {
        return;
    }
    if code != SSH_CONNECTION_ENDED {
        let reason = entry.closed.as_deref().map(str::trim).filter(|reason| !reason.is_empty()).unwrap_or("the session has ended");
        return say(&tabs, &format!("tmux on {}: {reason}", entry.host));
    }
    // What ssh said last is in the pane nobody sees: it goes to the log.
    if let Some(last) = pane.tail_text(8).lines().rev().find(|line| !line.trim().is_empty()) {
        eprintln!("smarterterm: ssh to {}: {}", entry.host, last.trim());
    }
    let settings = window::current_settings();
    // Where to look for the host, if this session is one that comes back by itself.
    let look = (entry.auto && entry.started.elapsed() >= SETTLED_AFTER)
        .then(|| profile_named(&settings, &entry.profile).and_then(|profile| Some((profile.command()?.0, profile.ssh.clone()?))))
        .flatten();
    let text = match look {
        Some(_) => format!("The connection to {0} was lost. Its tmux session keeps running there, and is shown again when {0} answers.", entry.host),
        None => format!("The connection to {} was lost. Its tmux session keeps running there.", entry.host),
    };
    eprintln!("smarterterm: {text}");
    let Some(toasts) = tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() else { return };
    let (host, profile) = (entry.host, entry.profile);
    let again = glib::clone!(
        #[weak]
        tabs,
        #[strong]
        host,
        #[strong]
        profile,
        move || {
            let settings = window::current_settings();
            match profile_named(&settings, &profile) {
                Some(profile) => attach_to_host(&tabs, &settings, profile, None, false),
                None => say(&tabs, &format!("The profile of {host} is no longer in the settings.")),
            }
        }
    );
    let toast = window::toast_with_button(&toasts, &text, "Attach Again", again.clone());
    if let Some((program, ssh)) = look {
        await_host(host, entry.session, toast, program, ssh, again);
    }
}

fn profile_named<'a>(settings: &'a Settings, name: &str) -> Option<&'a st_settings::Profile> {
    settings.profiles.iter().chain(&settings.hidden_profiles).find(|profile| profile.name == name)
}

/// A host that stopped answering, looked for by a thread of its own.
struct Awaited {
    host: String,
    session: String,
    /// Set to end the search: by the thread when the host answers, from here when the
    /// session is attached to by other means.
    found: Arc<AtomicBool>,
    /// The notice of the lost connection: it goes when the session is back.
    toast: adw::Toast,
}

/// Look for a host until it accepts connections again, then do `attach`. Nothing is logged
/// in to meanwhile: a connection to the host's SSH port is opened and closed. `session` is
/// what is waited for there, and `toast` the notice that goes when it is back
/// ([`no_longer_awaited`] ends the search).
pub(crate) fn await_host(name: String, session: String, toast: adw::Toast, program: String, host: st_settings::SshHost, attach: impl Fn() + 'static) {
    let awaited = Awaited { host: name, session, found: Arc::new(AtomicBool::new(false)), toast };
    let found = awaited.found.clone();
    let (sender, receiver) = async_channel::bounded::<()>(1);
    std::thread::spawn(move || {
        let Some((name, port)) = crate::ssh::address(&program, &host) else { return };
        let started = Instant::now();
        let mut wait = Duration::from_secs(2);
        while started.elapsed() < LOOK_FOR {
            let until = Instant::now() + wait;
            while Instant::now() < until {
                if found.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            if answers(&name, port) {
                sender.send_blocking(()).ok();
                return;
            }
            wait = (wait * 2).min(Duration::from_secs(30));
        }
    });
    let (host, session, found) = (awaited.host.clone(), awaited.session.clone(), awaited.found.clone());
    AWAITED.with_borrow_mut(|all| all.push(awaited));
    glib::spawn_future_local(async move {
        // Attached to meanwhile by the user, the search has been ended and says nothing.
        if receiver.recv().await.is_ok() && !found.load(Ordering::Relaxed) {
            eprintln!("smarterterm: {host} answers again: attaching again ({session})");
            attach();
        }
    });
}

/// Whether something accepts connections at `name`:`port`.
fn answers(name: &str, port: u16) -> bool {
    use std::net::ToSocketAddrs;
    let Ok(addresses) = (name, port).to_socket_addrs() else { return false };
    addresses.take(3).any(|address| std::net::TcpStream::connect_timeout(&address, Duration::from_secs(5)).is_ok())
}

/// The session of `host` is being attached to: it is no longer looked for.
pub(crate) fn no_longer_awaited(host: &str, session: &str) {
    AWAITED.with_borrow_mut(|all| {
        all.retain(|awaited| {
            let this = awaited.host == host && awaited.session == session;
            if this {
                awaited.found.store(true, Ordering::Relaxed);
                awaited.toast.dismiss();
            }
            !this
        })
    });
}

/// Do `f` with the client `id`, if it is still there. `f` must not reach for the clients itself.
fn with_client<R>(id: ClientId, f: impl FnOnce(&mut Client) -> R) -> Option<R> {
    CLIENTS.with_borrow_mut(|clients| clients.get_mut(&id).map(f))
}

/// Forget the client `id`, handing it back to whoever closes its tabs.
fn take_client(id: ClientId) -> Option<Client> {
    CLIENTS.with_borrow_mut(|clients| clients.remove(&id))
}

/// The client whose session `pane` shows a pane of.
fn client_of(pane: &TerminalView) -> Option<ClientId> {
    CLIENTS.with_borrow(|clients| clients.iter().find(|(_, client)| client.panes.values().any(|view| view == pane)).map(|(id, _)| *id))
}

struct Client {
    /// The session's name, when we attached by name ("Attach to tmux"); not known for a client
    /// started in a pane.
    name: Option<String>,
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

/// Whether a terminal shows a pane of a tmux session.
pub fn owns(pane: &TerminalView) -> bool {
    client_of(pane).is_some()
}

fn pane_id(pane: &TerminalView) -> Option<(Handle, PaneId)> {
    let id = client_of(pane)?;
    with_client(id, |client| {
        let pane = client.panes.iter().find(|(_, view)| *view == pane)?.0;
        Some((client.handle.clone(), *pane))
    })
    .flatten()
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
    if let (Some((handle, _)), Some(id)) = (pane_id(pane), client_of(pane))
        && handle.send(&commands::new_window()).is_ok()
    {
        with_client(id, |client| client.awaiting_window = true);
    }
}

/// Ask tmux to end a pane and the program in it.
pub fn kill_pane(pane: &TerminalView) {
    if let Some((handle, id)) = pane_id(pane) {
        handle.send(&commands::kill_pane(id)).ok();
    }
}

/// Leave the session the tab `closing` shows a window of: its tabs go, its programs stay in
/// tmux. `closing` is already being closed by whoever calls, and is left to them.
pub fn detach(closing: &adw::TabPage) {
    let id = CLIENTS.with_borrow(|clients| {
        clients.iter().find_map(|(id, client)| {
            let tabs = client.tabs.upgrade()?;
            client.windows.values().any(|root| window::page_of(&tabs, root).as_ref() == Some(closing)).then_some(*id)
        })
    });
    if let Some(id) = id {
        detach_client(id, Some(closing));
    }
}

/// Leave the session of client `id`; `closing` as for [`detach`].
fn detach_client(id: ClientId, closing: Option<&adw::TabPage>) {
    let Some(mut client) = take_client(id) else { return };
    if let Some(gateway) = client.gateway.as_ref().and_then(|gateway| gateway.upgrade())
        && with_hidden_gateway(&gateway, |entry| entry.left = true).is_some()
    {
        // Out of view, a connection that does not answer the request to leave (it hangs)
        // would stay for good: it is ended after a while.
        glib::timeout_add_local_once(LEAVE_AFTER, move || {
            if gateway.exit_code().is_none() {
                gateway.kill();
            }
        });
    }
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
    st_pty::inherit_only_stdio(&mut command);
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

/// Show a tmux session in tabs of this window. If the server has sessions, the user chooses
/// among them (or a new one); if it has none, a session named `smarterterm` is created. A
/// session already shown is not attached to twice: its tab is selected.
pub fn attach(tabs: &adw::TabView, settings: &Settings) {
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
    let shown = CLIENTS.with_borrow(|clients| {
        clients.values().find(|client| client.name.as_deref() == Some(name)).and_then(|client| Some((client.tabs.upgrade()?, client.windows.values().next()?.clone())))
    });
    if let Some((tabs, root)) = shown {
        if let Some(page) = window::page_of(&tabs, &root) {
            tabs.set_selected_page(&page);
        }
        return;
    }
    let options = window::options_for(settings, settings.default_profile());
    let mut config = Config::new(server(), Attach::NewOrExisting { name: name.into() });
    config.prepare = Some(st_pty::inherit_only_stdio);
    let size = client_size(tabs, &options);
    config.size = Some(size);
    match Session::spawn(&config) {
        Ok(session) => start(tabs, options, session, size, None, Some(name)),
        Err(err) => say(tabs, &format!("tmux could not be started: {err}")),
    }
}

/// What runs on a host to show its session here: tmux as a control-mode client, attached to
/// our session there, which is made if the host has none.
fn remote_client(session: &str) -> String {
    format!("tmux -CC new-session -A -s {session}")
}

/// Show the tmux session on the SSH host of `pane` as tabs: a new tab runs `tmux -CC` there
/// at the end of `ssh -t`, over the connection the host's panes share, and becomes the
/// session's gateway as a `tmux -CC` typed by hand does. The programs run in tmux on the host,
/// so they outlive the connection; attaching again brings their tabs back.
pub fn attach_on_host(tabs: &adw::TabView, settings: &Settings, pane: Option<&TerminalView>) {
    let Some(pane) = pane else { return };
    if owns(pane) {
        return say(tabs, "This tab already shows a tmux session.");
    }
    let Some(profile) = window::host_profile_of(settings, pane) else {
        return say(tabs, "Attach to tmux on this host: this pane is not on an SSH host. Open one from an \"SSH - host\" profile first.");
    };
    attach_to_host(tabs, settings, profile, pane.working_directory(), false);
}

/// Whether a new tab of `profile` opens in a tmux session on its host (`tmuxSession`), which
/// [`open_in_session`] then does.
pub fn opens_in_session(settings: &Settings, profile: &st_settings::Profile) -> bool {
    settings.tmux_control_mode && profile.tmux_session.is_some() && profile.ssh.as_ref().is_some_and(|host| !host.remote_command)
}

/// Whether the session of `profile` is shown, or on its way, in a window of this process.
pub fn session_known(profile: &st_settings::Profile) -> bool {
    let Some(host) = profile.ssh.as_ref() else { return false };
    let session = profile.tmux_session.as_deref().unwrap_or(SESSION);
    HOST_GATEWAYS.with_borrow(|gateways| {
        gateways.iter().any(|entry| {
            entry.host == host.name && entry.session == session && !entry.left && entry.pane.upgrade().is_some_and(|pane| pane.exit_code().is_none())
        })
    })
}

/// A new tab of a profile that opens in its tmux session: the session's tabs, or, when they
/// are already there, one more window in it.
pub fn open_in_session(tabs: &adw::TabView, settings: &Settings, profile: &st_settings::Profile, cwd: Option<std::path::PathBuf>) {
    attach_to_host(tabs, settings, profile, cwd, true);
}

/// Show the tmux session on the host of `profile`, a profile that is an SSH host. `cwd` is
/// where `ssh` starts on this machine. A session that is already shown is gone to; with
/// `another` it is given one more window, which becomes the tab in front.
fn attach_to_host(tabs: &adw::TabView, settings: &Settings, profile: &st_settings::Profile, cwd: Option<std::path::PathBuf>, another: bool) {
    let Some(host) = profile.ssh.as_ref() else { return };
    let session = profile.tmux_session.as_deref().unwrap_or(SESSION);
    if !settings.tmux_control_mode {
        return say(tabs, "tmux sessions as tabs are turned off (\"tmuxControlMode\": false).");
    }
    // The gateway of this host, if its ssh still runs: go to its session. One that ended
    // while still a tab (the login failed, tmux is missing there) is closed by the new one.
    let (known, ended) = HOST_GATEWAYS.with_borrow_mut(|gateways| {
        let mut ended = Vec::new();
        gateways.retain(|entry| {
            let Some(pane) = entry.pane.upgrade() else { return false };
            let shown = panes::root_of(&pane).is_some();
            // One the user has left is on its way out.
            let runs = pane.exit_code().is_none() && !entry.left && (shown || entry.hidden.is_some());
            if !runs && shown && entry.host == host.name && entry.session == session {
                ended.push(pane);
            }
            runs
        });
        (gateways.iter().find(|entry| entry.host == host.name && entry.session == session).and_then(|entry| entry.pane.upgrade()), ended)
    });
    no_longer_awaited(&host.name, session);
    if let Some(gateway) = known {
        let shown = CLIENTS.with_borrow(|clients| {
            let client = clients.values().find(|client| client.gateway.as_ref().and_then(|g| g.upgrade()).as_ref() == Some(&gateway))?;
            Some((client.tabs.upgrade()?, client.windows.values().next()?.clone()))
        });
        // One more window in the session: its tab comes to the front when tmux reports it.
        if another
            && let Some(pane) = shown.as_ref().and_then(|(_, root)| panes::terminals(root).into_iter().next())
        {
            return new_window(&pane);
        }
        // Its session's first tab; while it is still logging in, the gateway's own.
        let (tabs_of, root) = shown.map_or_else(|| (tabs.clone(), panes::root_of(&gateway)), |(tabs_of, root)| (tabs_of, Some(root)));
        if let Some(page) = root.and_then(|root| window::page_of(&tabs_of, &root)) {
            tabs_of.set_selected_page(&page);
        }
        return;
    }
    let auto = profile.tmux_session.is_some();
    let Some(arguments) = crate::ssh::arguments_running(host, &remote_client(session), if auto { &KEEPALIVE } else { &[] }) else {
        return say(tabs, &format!("The SSH configuration already gives {} a RemoteCommand, so tmux cannot be started there from here.", host.name));
    };
    let Some((program, _)) = profile.command() else { return };
    let mut command = st_pty::Command::new(program).args(arguments);
    command.cwd = cwd.or_else(|| profile.starting_directory.clone());
    let command = window::with_control_socket(command);
    let title = format!("tmux on {}", host.name);
    match window::open_tab(tabs, &command, &window::options_for(settings, profile), Some(&title), false) {
        Some(gateway) => HOST_GATEWAYS.with_borrow_mut(|gateways| {
            gateways.push(HostGateway {
                session: session.to_string(),
                auto,
                started: Instant::now(),
                pane: gateway.downgrade(),
                hidden: None,
                host: host.name.clone(),
                profile: profile.name.clone(),
                tabs: tabs.downgrade(),
                left: false,
                closed: None,
                exited: None,
            })
        }),
        None => return say(tabs, "ssh could not be started."),
    }
    // What the ended ones said (why they failed) has been seen by whoever asks again.
    for gateway in ended {
        window::close_pane(tabs, &gateway);
    }
}

/// What happens to a pane's program as a tmux control-mode client (`tmux -CC`).
pub fn control_event(tabs: &adw::TabView, pane: &TerminalView, event: ControlEvent) {
    let gateway_of = || {
        CLIENTS.with_borrow(|clients| {
            clients.iter().find(|(_, client)| client.gateway.as_ref().and_then(|gateway| gateway.upgrade()).as_ref() == Some(pane)).map(|(id, _)| *id)
        })
    };
    match event {
        ControlEvent::Started(ControlClient { output, input }) => {
            let settings = window::current_settings();
            // The tabs look like the pane the session came from.
            let name = pane.profile();
            let profile = settings.profiles.iter().find(|profile| profile.name == name).unwrap_or(settings.default_profile());
            let options = window::options_for(&settings, profile);
            let size = client_size(tabs, &options);
            match Session::from_streams(output, input) {
                Ok(session) => {
                    pane.show_text(GATEWAY_NOTICE.as_bytes());
                    start(tabs, options, session, size, Some(pane), None);
                }
                Err(err) => {
                    pane.leave_control_mode();
                    say(tabs, &format!("tmux could not be shown: {err}"));
                }
            }
        }
        ControlEvent::Escape => {
            if let Some(id) = gateway_of() {
                detach_client(id, None);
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
                            pane.show_text(b"\r\n[tmux did not answer; the pane was taken back]\r\n");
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
fn start(tabs: &adw::TabView, options: TerminalOptions, session: Session, size: (u32, u32), gateway: Option<&TerminalView>, name: Option<&str>) {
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
    let id = NEXT_CLIENT.replace(NEXT_CLIENT.get() + 1);
    CLIENTS.with_borrow_mut(|clients| {
        clients.insert(id, Client {
            name: name.map(str::to_string),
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
        })
    });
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
                        feed_panes(id, &mut output);
                        apply(id, other);
                    }
                }
                if started.elapsed() < BATCH_BUDGET {
                    next = incoming.try_recv().ok();
                }
            }
            feed_panes(id, &mut output);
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
                let options = with_client(id, |client| client.options.clone());
                let Some(options) = options else { return glib::ControlFlow::Break };
                let size = client_size(&tabs, &options);
                with_client(id, |client| {
                    if size != client.size {
                        client.size = size;
                        client.handle.send(&commands::client_size(size.0, size.1)).ok();
                    }
                });
                glib::ControlFlow::Continue
            }
        ),
    );
}

/// Give each pane the output collected for it, in the order it came.
fn feed_panes(id: ClientId, output: &mut Vec<(PaneId, Vec<u8>)>) {
    for (pane, bytes) in output.drain(..) {
        let view = with_client(id, |client| client.panes.get(&pane).cloned()).flatten();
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
fn apply(id: ClientId, update: Update) {
    match update {
        Update::Started(snapshot) => {
            for window in &snapshot.windows {
                show_window(id, window);
            }
            // What each pane had on screen before we came.
            let views: Vec<(TerminalView, Vec<u8>)> = with_client(id, |client| {
                snapshot.panes.iter().filter_map(|state| Some((client.panes.get(&state.info.id)?.clone(), state.replay()))).collect()
            })
            .unwrap_or_default();
            for (view, bytes) in views {
                view.feed_output(&bytes);
            }
            select_active(id, &snapshot.windows);
            hide_host_gateway(id);
        }
        Update::Windows(windows) => {
            let known: Vec<WindowId> = with_client(id, |client| client.windows.keys().copied().collect()).unwrap_or_default();
            for window in &windows {
                show_window(id, window);
            }
            // A window made elsewhere opens behind the tab in view; one asked for here is
            // what the user wants to see and type into.
            if let Some(new) = windows.iter().find(|window| !known.contains(&window.id))
                && with_client(id, |client| std::mem::take(&mut client.awaiting_window)).unwrap_or(false)
            {
                select_active(id, std::slice::from_ref(new));
            }
        }
        Update::Said(notification) => said(id, notification),
        Update::Resynced(state) => {
            let view = with_client(id, |client| client.panes.get(&state.info.id).cloned()).flatten();
            if let Some(view) = view {
                // A clean terminal first: the picture is drawn onto an empty one.
                let mut bytes = b"\x1bc\x1b[3J".to_vec();
                bytes.extend_from_slice(&state.replay());
                let (rows, cols) = view.grid();
                view.feed_snapshot(rows, cols, &bytes);
            }
        }
        Update::Closed(reason) => {
            let Some(client) = take_client(id) else { return };
            let reason = reason.trim();
            let gateway = client.gateway.as_ref().and_then(|gateway| gateway.upgrade());
            if host_gateway_closed(gateway.as_ref(), reason) {
                return close_tabs(&client, None);
            }
            close_tabs(&client, Some(if reason.is_empty() { "the tmux session has ended" } else { reason }));
        }
    }
}

fn said(id: ClientId, notification: Notification) {
    if let Some((pane, data)) = notification.pane_output() {
        let view = with_client(id, |client| client.panes.get(&pane).cloned()).flatten();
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
            let gateway = with_client(id, |client| client.gateway.as_ref()?.upgrade()).flatten();
            let Some(gateway) = gateway else { return };
            gateway.leave_control_mode();
            gateway.show_text(format!("{rest}\r\n").as_bytes());
            if let Some(client) = take_client(id) {
                let hidden = host_gateway_closed(Some(&gateway), "the tmux client there stopped without detaching");
                close_tabs(&client, (!hidden).then_some("the tmux client in the pane stopped without detaching"));
            }
        }
        Notification::LayoutChange { window, layout, .. } => {
            if let Ok(layout) = Layout::parse(&layout) {
                show_layout(id, window, &layout);
            }
        }
        // A new window is only named here; its layout has to be asked for.
        Notification::WindowAdd { .. } => {
            with_client(id, |client| client.requests.send(Request::Windows).ok());
        }
        // tmux moved to another pane (after a split, to the new one): the keyboard follows, if
        // that tab is the one in view.
        Notification::WindowPaneChanged { window, pane } => {
            let view = with_client(id, |client| {
                // Remembered too: the pane's terminal may only come with the next layout.
                client.active.insert(window, pane);
                let view = client.panes.get(&pane)?.clone();
                let tabs = client.tabs.upgrade()?;
                let page = panes::root_of(&view).and_then(|root| window::page_of(&tabs, &root))?;
                (tabs.selected_page() == Some(page)).then_some(view)
            })
            .flatten();
            if let Some(view) = view {
                panes::focus_later(&view);
            }
        }
        Notification::WindowClose { window } | Notification::UnlinkedWindowClose { window } => close_window(id, window),
        Notification::WindowRenamed { window, name } => {
            let found = with_client(id, |client| Some((client.windows.get(&window)?.clone(), client.tabs.upgrade()?))).flatten();
            if let Some((root, tabs)) = found {
                window::name_tab(&tabs, &root, Some(&name));
            }
        }
        _ => {}
    }
}

/// A tab for a tmux window, if it has none yet, then its panes as tmux lays them out.
fn show_window(id: ClientId, info: &WindowInfo) {
    let known = with_client(id, |client| client.windows.contains_key(&info.id)).unwrap_or(true);
    if !known {
        let Some((tabs, first)) = with_client(id, |client| {
            let tabs = client.tabs.upgrade()?;
            let first = info.layout.panes().first().map(|geometry| pane_view(client, &tabs, geometry.pane))?;
            Some((tabs, first))
        })
        .flatten() else {
            return;
        };
        window::add_page(&tabs, first.upcast_ref(), &first, None, true);
        let Some(root) = panes::root_of(&first) else { return };
        window::name_tab(&tabs, &root, Some(&info.name));
        with_client(id, |client| client.windows.insert(info.id, root));
    }
    with_client(id, |client| client.active.insert(info.id, info.active_pane));
    show_layout(id, info.id, &info.layout);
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
fn show_layout(id: ClientId, window: WindowId, layout: &Layout) {
    let rebuilt = with_client(id, |client| {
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
    })
    .flatten();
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
                    follow_divider(&paned, client.handle.clone(), first.pane, horizontal, cell, now);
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
fn follow_divider(paned: &gtk::Paned, handle: Handle, pane: PaneId, horizontal: bool, cell: f32, cells: u32) {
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
                            handle.send(&command).ok();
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
fn close_window(id: ClientId, window: WindowId) {
    let left = with_client(id, |client| {
        let root = client.windows.remove(&window)?;
        client.active.remove(&window);
        let gone = panes::terminals(&root);
        client.panes.retain(|_, view| !gone.contains(view));
        let tabs = client.tabs.upgrade()?;
        Some((tabs, root, client.windows.is_empty()))
    })
    .flatten();
    let Some((tabs, root, last)) = left else { return };
    if last {
        // tmux says `%exit` next; nothing of ours is left to close then.
        take_client(id);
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
    // Back to the pane the session was started from, unless that pane is out of view.
    if let Some(gateway) = client.gateway.as_ref().and_then(|gateway| gateway.upgrade())
        && let Some(page) = panes::root_of(&gateway).and_then(|root| window::page_of(&tabs, &root))
    {
        tabs.set_selected_page(&page);
        panes::focus_later(&gateway);
    }
}

/// Select the tab of the window tmux has as its current one.
fn select_active(id: ClientId, windows: &[WindowInfo]) {
    let active = windows.iter().find(|window| window.active).or(windows.first());
    let found = with_client(id, |client| Some((client.tabs.upgrade()?, client.windows.get(&active?.id)?.clone()))).flatten();
    let Some((tabs, root)) = found else { return };
    if let Some(page) = window::page_of(&tabs, &root) {
        tabs.set_selected_page(&page);
    }
    if let Some(pane) = panes::terminals(&root).first() {
        panes::focus_later(pane);
    }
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
pub(crate) fn client_size(tabs: &adw::TabView, options: &TerminalOptions) -> (u32, u32) {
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
