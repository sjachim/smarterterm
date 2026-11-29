//! Shells on an SSH host that outlive the connection without tmux there: smarterterm's own
//! session host (`sthost`, crate `st-session`) run on the host.
//!
//! Each such pane is a session on the host: `sthost` keeps its program on a PTY there, with a
//! picture of the screen and its history. The window reaches it through `ssh`, which runs
//! `sthost on-host attach ID` at the far end and carries the session's protocol on its
//! standard input and output, over the connection the host's panes share. When the connection
//! goes, the sessions stay; attaching again shows each as a tab, as it is by then.
//!
//! The helper is one file, copied to `~/.local/share/smarterterm/` on the host when the user
//! says so, under a name that tells its build apart from others. It is the program this
//! machine runs, so the host has to be the same kind of machine.

use std::cell::RefCell;
use std::collections::HashSet;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

use st_gtk::{Backend, TerminalView};
use st_pty::PtyGeometry;
use st_session::{Control, DetachReason, Event};
use st_settings::{Profile, Settings, SshHost};

use crate::panes::{self, Split};
use crate::window;

/// What stands for "the kept sessions" of a host where a tmux session has its name: no tmux
/// session can be called this.
const AWAITED_AS: &str = "(kept sessions)";
/// As for a tmux session that comes back by itself (`tmux::KEEPALIVE`).
const KEEPALIVE: [&str; 4] = ["-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4"];
/// Panes of one host that lose their connection do so together: they are said as one.
const SAID_AFTER: Duration = Duration::from_millis(400);

/// A pane that shows a session on a host.
struct RemotePane {
    pane: glib::WeakRef<TerminalView>,
    host: String,
    /// The session's name on the host.
    id: String,
}

/// Panes of a host whose connection was lost, until the window has been told.
struct Lost {
    host: String,
    profile: String,
    tabs: glib::WeakRef<adw::TabView>,
    count: usize,
}

thread_local! {
    static PANES: RefCell<Vec<RemotePane>> = const { RefCell::new(Vec::new()) };
    static LOST: RefCell<Vec<Lost>> = const { RefCell::new(Vec::new()) };
    /// Hosts whose sessions are being asked for: a second request meanwhile is dropped.
    static ASKING: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// Whether `pane` shows a session kept on a host.
pub fn owns(pane: &TerminalView) -> bool {
    PANES.with_borrow(|all| all.iter().any(|entry| entry.pane.upgrade().as_ref() == Some(pane)))
}

fn shown_on(host: &str) -> Vec<(String, TerminalView)> {
    PANES.with_borrow_mut(|all| {
        all.retain(|entry| entry.pane.upgrade().is_some_and(|pane| panes::root_of(&pane).is_some()));
        all.iter().filter(|entry| entry.host == host).filter_map(|entry| Some((entry.id.clone(), entry.pane.upgrade()?))).collect()
    })
}

/// The helper as it is here and as it is called on a host.
#[derive(Clone)]
struct Helper {
    /// The one built for this machine.
    local: PathBuf,
    /// Those built for hosts of other kinds (`tools/build-host-helpers.sh`), each with what
    /// `uname -sm` says on a host it runs on.
    others: Vec<(String, PathBuf)>,
    /// Its place on a host, from the home directory there.
    remote: String,
}

impl Helper {
    /// The file to copy to a host where `uname -sm` says `kind`. One built for hosts is taken
    /// before this machine's own: it is static, so the host's C library does not matter to it.
    fn for_kind(&self, kind: &str) -> Option<&std::path::Path> {
        let built = self.others.iter().find(|(its, _)| its == kind).map(|(_, path)| path.as_path());
        built.or_else(|| (kind == this_kind()).then_some(self.local.as_path()))
    }

    /// The kinds of host there is a helper for, for a message.
    fn kinds(&self) -> String {
        let mut kinds = vec![this_kind()];
        kinds.extend(self.others.iter().map(|(kind, _)| kind.clone()).filter(|kind| *kind != this_kind()));
        kinds.join(", ")
    }
}

/// Where the helpers for hosts of other kinds are: named by `SMARTERTERM_HOST_HELPERS`, in
/// the package (`/usr/libexec/smarterterm/hosts`), or in a checkout's `target/host-helpers`.
fn host_helpers() -> Vec<(String, PathBuf)> {
    let exe = std::env::current_exe().ok();
    let prefix = exe.as_deref().and_then(|exe| exe.parent()).and_then(|dir| dir.parent());
    let places = [
        std::env::var_os("SMARTERTERM_HOST_HELPERS").map(PathBuf::from),
        prefix.map(|prefix| prefix.join("libexec/smarterterm/hosts")),
        prefix.map(|target| target.join("host-helpers")),
    ];
    let Some(entries) = places.into_iter().flatten().find_map(|place| std::fs::read_dir(place).ok()) else { return Vec::new() };
    let mut found: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| Some((kind_of_helper(entry.file_name().to_str()?)?, entry.path())))
        .filter(|(_, path)| path.is_file())
        .collect();
    found.sort();
    found
}

/// What `uname -sm` says where the helper in a file of this name runs: `sthost-linux-aarch64`
/// is for `Linux aarch64`.
fn kind_of_helper(file_name: &str) -> Option<String> {
    let machine = file_name.strip_prefix("sthost-linux-")?;
    (!machine.is_empty() && machine.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')).then(|| format!("Linux {machine}"))
}

/// The helper of this build: `sthost`, named on the host after its contents, so that a host
/// that has another build is seen to lack this one.
fn helper() -> Result<Helper, String> {
    thread_local! {
        static HELPER: RefCell<Option<Helper>> = const { RefCell::new(None) };
    }
    if let Some(helper) = HELPER.with_borrow(|helper| helper.clone()) {
        return Ok(helper);
    }
    let local = crate::agent::locate_tool("sthost", "SMARTERTERM_STHOST").ok_or("`sthost` was not found next to smarterterm or on PATH")?;
    let others = host_helpers();
    // FNV-1a over all of them, so that the name is one build's whatever the kind of host:
    // only to tell builds apart, nothing is trusted because of it.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for path in std::iter::once(&local).chain(others.iter().map(|(_, path)| path)) {
        let bytes = std::fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
        hash = bytes.iter().fold(hash, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3));
    }
    let helper = Helper { local, others, remote: format!(".local/share/smarterterm/sthost-{hash:016x}") };
    HELPER.with_borrow_mut(|slot| *slot = Some(helper.clone()));
    Ok(helper)
}

/// The command a host's shell runs for the helper: its place is named from `$HOME`, in
/// double quotes, which sh, bash, zsh, fish and csh all read alike.
fn on_host(helper: &Helper, rest: &str) -> String {
    format!("\"$HOME/{}\" on-host {rest}", helper.remote)
}

/// Why a host's sessions could not be had.
enum Trouble {
    /// The host has no helper of this build.
    NoHelper,
    Other(String),
}

/// Run `ssh` to `host` with `command` there, without a terminal and without questions, and
/// give its exit code, output and what it complained of.
fn run_on(program: &str, host: &SshHost, command: &str, input: Option<&std::path::Path>) -> Result<(i32, String, String), String> {
    let arguments = crate::ssh::arguments_piped(host, command, &[]).ok_or("the SSH configuration gives this host a RemoteCommand of its own")?;
    let stdin = match input {
        Some(path) => Stdio::from(std::fs::File::open(path).map_err(|err| format!("{}: {err}", path.display()))?),
        None => Stdio::null(),
    };
    let output = std::process::Command::new(program).args(arguments).stdin(stdin).output().map_err(|err| format!("ssh could not be started: {err}"))?;
    Ok((output.status.code().unwrap_or(255), String::from_utf8_lossy(&output.stdout).into_owned(), String::from_utf8_lossy(&output.stderr).trim().to_string()))
}

/// What `ssh` said when it could not log in, in words for the user.
fn connection_trouble(host: &str, complaint: &str) -> String {
    let last = complaint.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("the connection failed").trim();
    if last.contains("Permission denied") {
        format!("{host} wants a password or a key that was not offered. Open a pane on {host} first (its login is then shared), and try again.")
    } else if last.contains("Host key verification failed") {
        // Asked without a terminal, ssh cannot put its question about a host it has not met.
        format!("{host} is new to ssh, or its key has changed: nothing was sent. Open a pane on {host} first and answer ssh there, then try again.")
    } else {
        format!("{host}: {last}")
    }
}

/// The names of the sessions alive on a host.
fn list(program: &str, host: &SshHost, helper: &Helper) -> Result<Vec<String>, Trouble> {
    let (code, output, complaint) = run_on(program, host, &on_host(helper, "list"), None).map_err(Trouble::Other)?;
    let lower = complaint.to_lowercase();
    match code {
        // A name is taken only if it is one a session can have: it goes back to the host in a command.
        0 => Ok(output.lines().filter_map(|line| line.split('\t').next()).filter(|id| is_session_name(id)).map(str::to_string).collect()),
        255 => Err(Trouble::Other(connection_trouble(&host.name, &complaint))),
        _ if code == 127 || code == 126 || lower.contains("not found") || lower.contains("no such file") => Err(Trouble::NoHelper),
        _ => Err(Trouble::Other(format!("{}: {}", host.name, if complaint.is_empty() { format!("the session helper ended with code {code}") } else { complaint }))),
    }
}

/// Whether `id` can name a session: what `sthost` takes, letters, digits, `-` and `_`.
fn is_session_name(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// What `uname -sm` says on a machine this build's helper runs on.
fn this_kind() -> String {
    format!("Linux {}", std::env::consts::ARCH)
}

/// Copy the helper to a host and see that it runs there.
fn install(program: &str, host: &SshHost, helper: &Helper) -> Result<(), String> {
    let (code, kind, complaint) = run_on(program, host, "uname -sm", None)?;
    if code != 0 {
        return Err(connection_trouble(&host.name, &complaint));
    }
    let kind = kind.trim();
    let Some(local) = helper.for_kind(kind) else {
        return Err(format!(
            "{} is a kind of machine ({kind}) this smarterterm has no session helper for: it has them for {}.",
            host.name,
            helper.kinds()
        ));
    };
    let place = format!("\"$HOME/{}\"", helper.remote);
    let part = format!("\"$HOME/{}.part\"", helper.remote);
    // Older builds of the helper go; sessions they still run are not disturbed by that. On
    // its own, since a shell may count a pattern that matches nothing as a failure.
    run_on(program, host, "rm -f \"$HOME\"/.local/share/smarterterm/sthost-*", None).ok();
    let copy = format!("mkdir -p \"$HOME/.local/share/smarterterm\" && cat > {part} && chmod 700 {part} && mv {part} {place}");
    let (code, _, complaint) = run_on(program, host, &copy, Some(local))?;
    if code != 0 {
        return Err(format!("{}: the helper could not be copied: {}", host.name, if complaint.is_empty() { format!("code {code}") } else { complaint }));
    }
    let (code, said, complaint) = run_on(program, host, &on_host(helper, "version"), None)?;
    if code != 0 || !said.starts_with("sthost ") {
        run_on(program, host, &format!("rm -f {place}"), None).ok();
        return Err(format!("{}: the helper does not run there: {}", host.name, if complaint.is_empty() { format!("code {code}") } else { complaint }));
    }
    Ok(())
}

/// Whether a new tab of `profile` opens in sessions kept on its host (`hostSessions`), which
/// [`open_in_sessions`] then does.
pub fn opens_in_sessions(profile: &Profile) -> bool {
    profile.host_sessions && profile.ssh.as_ref().is_some_and(|host| !host.remote_command)
}

/// A new tab of a profile whose shells are kept on the host: the sessions that are there,
/// each in a tab; one more when they are all shown already, or when there is none.
pub fn open_in_sessions(tabs: &adw::TabView, profile: &Profile) {
    show_sessions(tabs, profile, true);
}

/// "Attach to kept sessions on this host", from a pane on the host.
pub fn attach_on_host(tabs: &adw::TabView, settings: &Settings, pane: Option<&TerminalView>) {
    let Some(pane) = pane else { return };
    let Some(profile) = window::host_profile_of(settings, pane) else {
        return say(tabs, "Attach to kept sessions on this host: this pane is not on an SSH host. Open one from an \"SSH - host\" profile first.");
    };
    show_sessions(tabs, profile, false);
}

/// Show the sessions kept on the host of `profile` that are not shown yet, each in a tab.
/// If there is none at all, one is started. If all are shown, `another` starts one more;
/// without it the first of them is gone to.
fn show_sessions(tabs: &adw::TabView, profile: &Profile, another: bool) {
    let Some(host) = profile.ssh.clone() else { return };
    if host.remote_command {
        return say(tabs, &format!("The SSH configuration already gives {} a RemoteCommand, so sessions cannot be kept there from here.", host.name));
    }
    let helper = match helper() {
        Ok(helper) => helper,
        Err(message) => return say(tabs, &message),
    };
    let Some((program, _)) = profile.command() else { return };
    if !ASKING.with_borrow_mut(|asking| asking.insert(host.name.clone())) {
        return;
    }
    crate::tmux::no_longer_awaited(&host.name, AWAITED_AS);
    let (sender, receiver) = async_channel::bounded(1);
    {
        let (program, host, helper) = (program.clone(), host.clone(), helper.clone());
        std::thread::spawn(move || sender.send_blocking(list(&program, &host, &helper)).ok());
    }
    let profile_name = profile.name.clone();
    glib::spawn_future_local(glib::clone!(
        #[weak]
        tabs,
        async move {
            let listed = receiver.recv().await;
            ASKING.with_borrow_mut(|asking| asking.remove(&host.name));
            let settings = window::current_settings();
            let Some(profile) = settings.profiles.iter().chain(&settings.hidden_profiles).find(|profile| profile.name == profile_name) else { return };
            match listed {
                Ok(Ok(there)) => {
                    let shown = shown_on(&host.name);
                    let mut open: Vec<String> = there.into_iter().filter(|id| !shown.iter().any(|(known, _)| known == id)).collect();
                    if open.is_empty() && (another || shown.is_empty()) {
                        open.push(new_id());
                    }
                    if open.is_empty() {
                        // All are shown: go to the first.
                        if let Some(page) = shown.first().and_then(|(_, pane)| panes::root_of(pane)).and_then(|root| window::page_of(&tabs, &root)) {
                            tabs.set_selected_page(&page);
                        }
                        return;
                    }
                    for id in open {
                        if let Some(pane) = open_session(&tabs, &settings, profile, &id) {
                            window::add_page(&tabs, pane.upcast_ref(), &pane, Some(&host.name), false);
                            panes::focus_later(&pane);
                        }
                    }
                }
                Ok(Err(Trouble::NoHelper)) => offer_install(&tabs, profile, &program, &host, &helper, another),
                Ok(Err(Trouble::Other(message))) => say(&tabs, &message),
                Err(_) => {}
            }
        }
    ));
}

/// The host lacks the helper: say so, with a button that copies it there and carries on.
fn offer_install(tabs: &adw::TabView, profile: &Profile, program: &str, host: &SshHost, helper: &Helper, another: bool) {
    let Some(toasts) = tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() else { return };
    let text = format!(
        "{} has no session helper of this smarterterm yet: a program of ours that keeps shells running there. It would be copied to ~/{} on {0}.",
        host.name, helper.remote
    );
    eprintln!("smarterterm: {text}");
    let (program, host, helper, profile_name) = (program.to_string(), host.clone(), helper.clone(), profile.name.clone());
    window::toast_with_button(&toasts, &text, "Install It", glib::clone!(
        #[weak]
        tabs,
        move || {
            let (sender, receiver) = async_channel::bounded(1);
            {
                let (program, host, helper) = (program.clone(), host.clone(), helper.clone());
                std::thread::spawn(move || sender.send_blocking(install(&program, &host, &helper)).ok());
            }
            let (host, profile_name) = (host.name.clone(), profile_name.clone());
            glib::spawn_future_local(glib::clone!(
                #[weak]
                tabs,
                async move {
                    match receiver.recv().await {
                        Ok(Ok(())) => {
                            say(&tabs, &format!("The session helper is on {host} now."));
                            let settings = window::current_settings();
                            if let Some(profile) = settings.profiles.iter().chain(&settings.hidden_profiles).find(|profile| profile.name == profile_name) {
                                show_sessions(&tabs, profile, another);
                            }
                        }
                        Ok(Err(message)) => say(&tabs, &message),
                        Err(_) => {}
                    }
                }
            ));
        }
    ));
}

/// A name for a new session: random, so that it meets no session another window started.
fn new_id() -> String {
    let id: String = st_proto::new_session_id().chars().filter(char::is_ascii_alphanumeric).take(10).collect();
    format!("s{id}")
}

/// One more session on the host of `beside`, a pane that shows one: in a new tab, or beside
/// it when `split` says how.
pub fn open_another(tabs: &adw::TabView, settings: &Settings, beside: &TerminalView, split: Option<Split>) {
    let Some(profile) = window::host_profile_of(settings, beside) else { return };
    let Some(pane) = open_session(tabs, settings, profile, &new_id()) else { return };
    match split {
        Some(how) => panes::split(beside, &pane, how),
        None => {
            let title = profile.ssh.as_ref().map(|host| host.name.as_str());
            window::add_page(tabs, pane.upcast_ref(), &pane, title, false);
        }
    }
    panes::focus_later(&pane);
}

/// A session on a host as the terminal widget sees it.
struct RemoteBackend {
    control: Control,
    /// False once the session has ended or the connection has gone.
    ours: Arc<AtomicBool>,
}

impl Backend for RemoteBackend {
    fn resize(&mut self, geometry: PtyGeometry) {
        if self.ours.load(Ordering::Relaxed) {
            self.control.resize(geometry).ok();
        }
    }

    /// Closing the pane ends its program on the host, as closing any pane does.
    fn kill(&mut self) {
        if self.ours.swap(false, Ordering::Relaxed) {
            self.control.kill().ok();
        }
    }

    /// The window closes: the session is let go and runs on.
    fn release(&mut self) {
        if self.ours.swap(false, Ordering::Relaxed) {
            self.control.detach().ok();
        }
    }
}

/// A terminal attached to the session `id` on the host of `profile`, which is started there
/// if it is not running. The terminal is not in a tab yet. `None`, with the reason said in
/// the window, when `ssh` could not be started.
fn open_session(tabs: &adw::TabView, settings: &Settings, profile: &Profile, id: &str) -> Option<TerminalView> {
    let host = profile.ssh.as_ref()?;
    let helper = helper().map_err(|message| say(tabs, &message)).ok()?;
    let (program, _) = profile.command()?;
    let options = window::options_for(settings, profile);
    let (cols, rows) = crate::tmux::client_size(tabs, &options);
    let command = format!("exec {} --rows {rows} --cols {cols} --scrollback {}", on_host(&helper, &format!("attach {id}")), options.emulator.scrollback);
    let arguments = crate::ssh::arguments_piped(host, &command, if profile.host_sessions { &KEEPALIVE } else { &[] })?;
    let spawned = std::process::Command::new(&program).args(arguments).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(err) => {
            say(tabs, &format!("ssh could not be started: {err}"));
            return None;
        }
    };
    let (mut to_host, mut from_host, mut complaints) = (child.stdin.take()?, child.stdout.take()?, child.stderr.take()?);
    // The session's client speaks to a socket; a pair of them stands between it and ssh.
    let (ours, theirs) = UnixStream::pair().ok()?;
    let mut towards_us = theirs.try_clone().ok()?;
    let mut from_us = theirs;
    std::thread::spawn(move || {
        let mut buffer = vec![0u8; 64 * 1024];
        while let Ok(read) = from_host.read(&mut buffer) {
            if read == 0 || towards_us.write_all(&buffer[..read]).is_err() {
                break;
            }
        }
        towards_us.shutdown(std::net::Shutdown::Both).ok();
    });
    std::thread::spawn(move || {
        let mut buffer = vec![0u8; 64 * 1024];
        while let Ok(read) = from_us.read(&mut buffer) {
            if read == 0 || to_host.write_all(&buffer[..read]).is_err() || to_host.flush().is_err() {
                break;
            }
        }
    });
    // How ssh ended and what it complained of, for when the session's bytes stop.
    let ended: Arc<Mutex<Option<(i32, String)>>> = Arc::default();
    {
        let ended = ended.clone();
        std::thread::spawn(move || {
            let mut said = String::new();
            complaints.read_to_string(&mut said).ok();
            let code = child.wait().ok().and_then(|status| status.code()).unwrap_or(255);
            *ended.lock().expect("no panic while held") = Some((code, said));
        });
    }

    let session = st_session::attach_over(ours, Some(PtyGeometry::new(rows as u16, cols as u16))).ok()?;
    let (mut events, control) = session.split();
    let ours = Arc::new(AtomicBool::new(true));
    let view = TerminalView::attach(Box::new(control.clone()), Box::new(RemoteBackend { control, ours: ours.clone() }), &options);
    window::wire_terminal(tabs, &view);
    PANES.with_borrow_mut(|all| all.push(RemotePane { pane: view.downgrade(), host: host.name.clone(), id: id.to_string() }));

    let (sender, receiver) = async_channel::bounded::<Event>(32);
    std::thread::Builder::new()
        .name("remote-session-reader".into())
        .spawn(move || {
            while let Ok(Some(event)) = events.next_event() {
                if sender.send_blocking(event).is_err() {
                    break;
                }
            }
        })
        .ok()?;
    let weak = view.downgrade();
    let (host, profile_name, auto) = (host.clone(), profile.name.clone(), profile.host_sessions);
    glib::spawn_future_local(glib::clone!(
        #[weak]
        tabs,
        async move {
            // How the session ended, when it said so itself.
            let mut said = None;
            let mut seen = false;
            while let Ok(event) = receiver.recv().await {
                let Some(view) = weak.upgrade() else { return };
                match event {
                    Event::Snapshot(snapshot) => {
                        seen = true;
                        view.feed_snapshot(snapshot.rows, snapshot.cols, &snapshot.bytes);
                    }
                    Event::Output(bytes) => view.feed_output(&bytes),
                    other => {
                        said = Some(other);
                        break;
                    }
                }
            }
            let was_ours = ours.swap(false, Ordering::Relaxed);
            let Some(view) = weak.upgrade() else { return };
            PANES.with_borrow_mut(|all| all.retain(|entry| entry.pane.upgrade().as_ref() != Some(&view)));
            match said {
                Some(Event::Exited(code)) => view.report_exit(code),
                Some(Event::Detached(DetachReason::TakenOver)) => view.show_taken(),
                Some(_) => view.report_exit(0),
                // The bytes stopped without a word: the connection, or the helper at its end.
                None => {
                    // ssh's own end follows at once; it is waited for a moment.
                    let mut how = None;
                    for _ in 0..40 {
                        how = ended.lock().expect("no panic while held").clone();
                        if how.is_some() {
                            break;
                        }
                        glib::timeout_future(Duration::from_millis(50)).await;
                    }
                    let (code, complaint) = how.unwrap_or((255, String::new()));
                    if !was_ours {
                        // Let go on purpose (the window is closing): nothing to say.
                    } else if seen && code == 255 {
                        lost(&tabs, &view, &host, &profile_name, auto);
                    } else {
                        let complaint = complaint.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("the session could not be attached to").trim().to_string();
                        let message = if code == 255 { connection_trouble(&host.name, &complaint) } else { format!("{}: {complaint}", host.name) };
                        say(&tabs, &message);
                        window::take_out(&tabs, &view);
                    }
                }
            }
        }
    ));
    Some(view)
}

/// The connection of a pane's session was lost: its tab goes (the session is on the host),
/// and the window is told once for all the panes of that host.
fn lost(tabs: &adw::TabView, pane: &TerminalView, host: &SshHost, profile: &str, auto: bool) {
    window::take_out(tabs, pane);
    let first = LOST.with_borrow_mut(|all| match all.iter_mut().find(|entry| entry.host == host.name) {
        Some(entry) => {
            entry.count += 1;
            false
        }
        None => {
            all.push(Lost { host: host.name.clone(), profile: profile.to_string(), tabs: tabs.downgrade(), count: 1 });
            true
        }
    });
    if !first {
        return;
    }
    let host = host.clone();
    glib::timeout_add_local_once(SAID_AFTER, move || {
        let Some(entry) = LOST.with_borrow_mut(|all| all.iter().position(|entry| entry.host == host.name).map(|at| all.remove(at))) else { return };
        let Some(tabs) = entry.tabs.upgrade() else { return };
        let settings = window::current_settings();
        let program = settings.profiles.iter().chain(&settings.hidden_profiles).find(|profile| profile.name == entry.profile).and_then(|profile| Some(profile.command()?.0));
        let look = program.filter(|_| auto);
        let sessions = if entry.count == 1 { "Its session keeps".to_string() } else { format!("Its {} sessions keep", entry.count) };
        let text = match look {
            Some(_) => format!("The connection to {0} was lost. {sessions} running there, and shown again when {0} answers.", host.name),
            None => format!("The connection to {}  was lost. {sessions} running there.", host.name).replace("  ", " "),
        };
        eprintln!("smarterterm: {text}");
        let Some(toasts) = tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() else { return };
        let profile = entry.profile.clone();
        let again = glib::clone!(
            #[weak]
            tabs,
            move || {
                let settings = window::current_settings();
                if let Some(profile) = settings.profiles.iter().chain(&settings.hidden_profiles).find(|candidate| candidate.name == profile) {
                    show_sessions(&tabs, profile, false);
                }
            }
        );
        let toast = window::toast_with_button(&toasts, &text, "Attach Again", again.clone());
        if let Some(program) = look {
            crate::tmux::await_host(host.name.clone(), AWAITED_AS.to_string(), toast, program, host.clone(), again);
        }
    });
}

fn say(tabs: &adw::TabView, text: &str) {
    eprintln!("smarterterm: {text}");
    if let Some(toasts) = tabs.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
        window::toast(&toasts, text, 10);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_is_called_from_the_home_directory_of_the_host() {
        let helper = Helper { local: "/usr/bin/sthost".into(), others: Vec::new(), remote: ".local/share/smarterterm/sthost-00ff".into() };
        assert_eq!(on_host(&helper, "attach s1"), "\"$HOME/.local/share/smarterterm/sthost-00ff\" on-host attach s1");
    }

    #[test]
    fn a_host_gets_the_helper_built_for_its_kind() {
        let other = if this_kind() == "Linux aarch64" { "Linux riscv64" } else { "Linux aarch64" };
        let mut helper = Helper {
            local: "/usr/bin/sthost".into(),
            others: vec![(other.to_string(), "/hosts/sthost-linux-other".into())],
            remote: String::new(),
        };
        assert_eq!(helper.for_kind(other), Some(std::path::Path::new("/hosts/sthost-linux-other")));
        assert_eq!(helper.for_kind(&this_kind()), Some(std::path::Path::new("/usr/bin/sthost")));
        assert_eq!(helper.for_kind("Darwin arm64"), None);
        assert_eq!(helper.kinds(), format!("{}, {other}", this_kind()));
        // A static helper for this kind of machine is taken before the one that needs its C library.
        helper.others.push((this_kind(), "/hosts/sthost-linux-same".into()));
        assert_eq!(helper.for_kind(&this_kind()), Some(std::path::Path::new("/hosts/sthost-linux-same")));
    }

    #[test]
    fn a_helper_file_says_in_its_name_where_it_runs() {
        assert_eq!(kind_of_helper("sthost-linux-aarch64").as_deref(), Some("Linux aarch64"));
        assert_eq!(kind_of_helper("sthost-linux-x86_64").as_deref(), Some("Linux x86_64"));
        for odd in ["sthost", "sthost-linux-", "sthost-linux-a b", "sthost-linux-aarch64.part", "wta"] {
            assert_eq!(kind_of_helper(odd), None, "{odd}");
        }
    }

    #[test]
    fn a_new_session_has_a_name_a_host_takes() {
        let id = new_id();
        assert!(id.len() == 11 && id.starts_with('s') && id.chars().all(|c| c.is_ascii_alphanumeric()), "{id}");
        assert_ne!(id, new_id());
    }

    #[test]
    fn only_a_name_a_session_can_have_is_taken_from_a_host() {
        assert!(is_session_name("s1a2b3c4d5e") && is_session_name("work_2-b"));
        for odd in ["", "a b", "x;rm -rf ~", "$(id)", "../y", &"n".repeat(65)] {
            assert!(!is_session_name(odd), "{odd:?}");
        }
    }

    #[test]
    fn a_login_that_was_refused_is_explained() {
        assert!(connection_trouble("box", "me@box: Permission denied (publickey,password).").contains("Open a pane on box first"));
        assert!(connection_trouble("box", "No ED25519 host key is known for box and you have requested strict checking.\nHost key verification failed.\n").contains("answer ssh there"));
        assert_eq!(connection_trouble("box", "ssh: connect to host box port 22: No route to host\n"), "box: ssh: connect to host box port 22: No route to host");
    }
}
