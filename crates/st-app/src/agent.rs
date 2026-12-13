//! The agent side of the terminal: starting the agent tooling and building the chat pane's command.
//!
//! The chat pane is not drawn by smarterterm. It is a terminal program, `wta` (the agent
//! orchestrator vendored from Microsoft's Intelligent Terminal), running in a pane: one master
//! process per smarterterm, which owns the connection to the agent, and one helper per chat pane,
//! which draws the conversation. They reach the terminal through `stctl`.

use std::cell::RefCell;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};

use st_pty::Command;
use st_settings::{Machine, PanePosition, ResolvedAgent, Settings};

/// The running master, if the agent pane has been used.
struct Master {
    process: Child,
    /// The name helpers connect to (a socket under the runtime directory).
    name: String,
    agent: ResolvedAgent,
}

thread_local! {
    static MASTER: RefCell<Option<Master>> = const { RefCell::new(None) };
}

/// Find one of our helper programs: named by an environment variable, next to our own
/// executable, in the build tree of a development checkout, or on `$PATH`.
fn locate(program: &str, variable: &str, build_dirs: &[&str]) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(path);
    }
    let exe = std::env::current_exe().ok()?;
    let beside = exe.parent()?.join(program);
    if beside.is_file() {
        return Some(beside);
    }
    // Installed from the package: helpers that are not commands of their own live in
    // `../libexec/smarterterm` from the executable (`/usr/libexec/smarterterm`).
    let private = exe.parent()?.parent()?.join("libexec/smarterterm").join(program);
    if private.is_file() {
        return Some(private);
    }
    // Run from a checkout (`target/<profile>/smarterterm`): look in the checkout's build output.
    for root in exe.ancestors().skip(1) {
        for dir in build_dirs {
            let candidate = root.join(dir).join(program);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    std::env::var_os("PATH")
        .and_then(|path| std::env::split_paths(&path).map(|dir| dir.join(program)).find(|p| p.is_file()))
}

/// A tool that ships with smarterterm (`stex`, say): named by `variable`, or beside our
/// executable, or on `PATH`.
pub fn locate_tool(program: &str, variable: &str) -> Option<PathBuf> {
    locate(program, variable, &[])
}

fn locate_wta() -> Result<PathBuf, String> {
    const BUILDS: [&str; 2] = [
        "vendor/intelligent-terminal/tools/wta/target/release",
        "vendor/intelligent-terminal/tools/wta/target/debug",
    ];
    locate("wta", "SMARTERTERM_WTA", &BUILDS).ok_or_else(|| {
        "the agent helper `wta` was not found; build it with `cargo build --release` in vendor/intelligent-terminal/tools/wta".to_string()
    })
}

fn locate_stctl() -> Result<PathBuf, String> {
    locate("stctl", "SMARTERTERM_STCTL", &[])
        .ok_or_else(|| "`stctl` was not found next to smarterterm or on PATH; build it with `cargo build -p stctl`".to_string())
}

/// The agent the settings name, with our own agent program (`stlocal`, for a local model) found
/// the way our other programs are, since the helper only looks on `PATH`.
pub fn resolve_agent(settings: &Settings) -> Result<ResolvedAgent, String> {
    let mut agent = settings.agent.resolve(&Machine::detect())?;
    if let Some(rest) = agent.command.strip_prefix("stlocal ") {
        let path = locate("stlocal", "SMARTERTERM_STLOCAL", &[])
            .ok_or_else(|| "`stlocal`, the agent for local models, was not found next to smarterterm or on PATH; build it with `cargo build -p stlocal`".to_string())?;
        agent.command = format!("{} {rest}", shell_words::quote(&path.to_string_lossy()));
    }
    Ok(agent)
}

/// What `wta` needs in its environment to reach this terminal. It looks for the variable that
/// identifies an Intelligent Terminal and for the path of that terminal's control tool; ours is
/// `stctl`, which speaks the same commands.
fn environment(stctl: &Path) -> Vec<(String, String)> {
    let mut env = vec![
        ("WT_COM_CLSID".to_string(), format!("smarterterm-{}", std::process::id())),
        ("WT_WTCLI_PATH".to_string(), stctl.to_string_lossy().into_owned()),
        // The helper's list of sessions leaves out those that ran in an agent pane until
        // upstream's "manage" view is ready (`MVP_SESSIONS_ORIGIN_FILTER`). They are the only
        // sessions a local model has, and the ones a user of the pane is most likely to want back.
        ("WTA_SESSIONS_SHOW_AGENT_PANE".to_string(), "1".to_string()),
    ];
    if let Some(socket) = crate::control::socket() {
        env.push((st_proto::SOCKET_ENV.to_string(), socket.to_string_lossy().into_owned()));
    }
    // `wta` keeps its logs and state under the directory Windows names in LOCALAPPDATA, and
    // falls back to a shared directory in /tmp without it. Give it ours.
    if std::env::var_os("LOCALAPPDATA").is_none()
        && let Some(state) = state_dir()
    {
        env.push(("LOCALAPPDATA".to_string(), state.to_string_lossy().into_owned()));
    }
    env
}

/// Where smarterterm keeps state that is not configuration: `$XDG_STATE_HOME/smarterterm`,
/// by default `~/.local/state/smarterterm`.
fn state_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
    Some(base.join("smarterterm"))
}

/// The options that name the agent, shared by the master and its helpers: its command, and the
/// model to choose over ACP for an agent that takes it that way.
fn agent_arguments(agent: &ResolvedAgent) -> Vec<String> {
    let mut args = vec!["--agent".into(), agent.command.clone(), "--agent-id".into(), agent.id.clone()];
    match (agent.custom_model(), &agent.model) {
        // An endpoint of the user's own: the helper reads the provider from the settings and
        // its key from the keyring.
        (Some(model), _) => args.extend(["--custom-model-selection".into(), model.to_string()]),
        (None, Some(model)) => args.extend(["--acp-model".into(), model.clone()]),
        (None, None) => {}
    }
    args
}

/// Start the master if it is not running, and return the name helpers connect to.
fn ensure_master(settings: &Settings, wta: &Path, stctl: &Path) -> Result<(String, ResolvedAgent), String> {
    MASTER.with_borrow_mut(|slot| {
        // A master that has died (the agent could not start, say) is replaced.
        if let Some(master) = slot.as_mut() {
            match master.process.try_wait() {
                Ok(None) => return Ok((master.name.clone(), master.agent.clone())),
                _ => *slot = None,
            }
        }
        let agent = resolve_agent(settings)?;
        let name = format!("smarterterm-{}", std::process::id());
        let mut command = std::process::Command::new(wta);
        command.arg("--master").arg(&name).args(agent_arguments(&agent));
        // Only the chosen agent: by default the master would start every agent it finds
        // installed, downloading their adapters and touching their configuration.
        command.arg("--allowed-agent-ids").arg(&agent.id);
        if !settings.agent.session_management {
            command.arg("--no-session-management");
        }
        command.envs(environment(stctl));
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        // Nor hand our open files down to the agents it starts.
        st_pty::inherit_only_stdio(&mut command);
        // The master must not outlive the terminal, however the terminal ends (a crash or a
        // kill runs no shutdown code). Ask the kernel to send it SIGTERM when we die.
        //
        // SAFETY: the closure runs in the child between fork and exec and only makes one
        // async-signal-safe system call, prctl, with constant arguments.
        unsafe {
            command.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let process = command.spawn().map_err(|err| format!("the agent helper could not be started: {err}"))?;
        *slot = Some(Master { process, name: name.clone(), agent: agent.clone() });
        Ok((name, agent))
    })
}

/// One of the agent's sessions as the helper's master knows it: a conversation in an agent
/// pane or in an agent's own program, running now or from earlier.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSession {
    pub id: String,
    /// The agent it belongs to, by the helper's name for it (`claude`, `custom:mock`).
    pub provider: String,
    pub title: Option<String>,
    pub cwd: Option<PathBuf>,
    /// The helper's word for its state (`Idle`, `Working`, `Ended`, `Historical`, …).
    pub status: String,
    /// When something last happened in it, in milliseconds since 1970.
    pub last_activity_ms: Option<u64>,
    /// `host`, or `wsl` on Windows: the helper wants it back to tell the session apart.
    location: String,
    universe: Option<String>,
}

/// How the helper's command-line face is run to ask the master about sessions.
#[derive(Clone)]
pub struct MasterQuery {
    wta: PathBuf,
    master: String,
    env: Vec<(String, String)>,
}

/// A way to ask the running master about the agent's sessions, if the agent pane has been
/// used in this run (the master is not started for the asking).
pub fn master_query() -> Option<MasterQuery> {
    let master = MASTER.with_borrow_mut(|slot| {
        let master = slot.as_mut()?;
        matches!(master.process.try_wait(), Ok(None)).then(|| master.name.clone())
    })?;
    Some(MasterQuery { wta: locate_wta().ok()?, master, env: environment(&locate_stctl().ok()?) })
}

impl MasterQuery {
    fn run(&self, arguments: &[&str]) -> Result<String, String> {
        let output = std::process::Command::new(&self.wta)
            .args(arguments)
            .envs(self.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::null())
            .output()
            .map_err(|err| format!("the agent helper could not be run: {err}"))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            let said = String::from_utf8_lossy(&output.stderr);
            Err(said.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("the agent helper failed").trim().to_string())
        }
    }

    /// The agent's sessions, the most recently used first. Waits for the helper: for a
    /// thread of its own.
    pub fn sessions(&self) -> Result<Vec<AgentSession>, String> {
        let listed = self.run(&["sessions", "list", "--master", &self.master, "--json"])?;
        Ok(parse_sessions(&listed))
    }

    /// Go to a session: the tab that shows it, if one does; else it is opened again, in a
    /// new tab of window `window`, as choosing it in the helper's own list does. Waits for
    /// the helper.
    pub fn activate(&self, session: &AgentSession, window: u64) -> Result<(), String> {
        let (window, activation) = (window.to_string(), st_proto::new_session_id());
        let mut arguments = vec![
            "sessions", "activate", "--master", &self.master, "--session-id", &session.id, "--provider", &session.provider,
            "--location", &session.location, "--window-id", &window, "--activation-id", &activation, "--json",
        ];
        if let Some(universe) = &session.universe {
            arguments.extend(["--universe", universe]);
        }
        self.run(&arguments).map(|_| ())
    }
}

/// The helper's list of sessions, one JSON object per line, as [`AgentSession`]s. Lines that
/// are not a session are passed over.
fn parse_sessions(listed: &str) -> Vec<AgentSession> {
    listed
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|row| {
            let text = |key: &str| row.get(key).and_then(serde_json::Value::as_str).filter(|text| !text.trim().is_empty()).map(str::to_string);
            Some(AgentSession {
                id: text("session_id")?,
                provider: text("provider_id")?,
                title: text("title"),
                cwd: text("cwd").map(PathBuf::from),
                status: text("status").unwrap_or_default(),
                last_activity_ms: row.get("last_activity_at_ms").and_then(serde_json::Value::as_u64),
                location: text("location").unwrap_or_else(|| "host".into()).to_lowercase(),
                universe: text("session_universe"),
            })
        })
        .collect()
}

/// The command for a tab's chat pane, starting the master first if needed.
/// `Err` is a message for the user: no agent installed, helper not built, and so on.
///
/// `cwd` is where the tab's terminal pane is. The agent's session starts there, which is what
/// the user means by "here", and agents decide by that folder how far to trust it: Gemini,
/// for one, ignores the helper's "run this command" tools in a folder it does not trust.
///
/// `resume` names an earlier session of the agent's for the helper to load instead of starting
/// a new one: what the helper's list of sessions asks for (`resume_in_new_agent_tab`).
pub fn chat_command(
    settings: &Settings,
    tab_id: u32,
    window_id: u64,
    cwd: Option<&Path>,
    resume: Option<&str>,
) -> Result<Command, String> {
    let wta = locate_wta()?;
    let stctl = locate_stctl()?;
    let (master, agent) = ensure_master(settings, &wta, &stctl)?;

    let mut args = vec!["--connect-master".to_string(), master];
    args.extend(agent_arguments(&agent));
    args.extend(["--owner-tab-id".into(), tab_id.to_string(), "--owner-window-id".into(), window_id.to_string()]);
    // Without this the helper asks the agent about every failed command by itself; with it, it
    // only reports the failure and waits to be asked.
    if !settings.agent.auto_fix || !settings.agent.error_detection {
        args.push("--no-autofix".into());
    }
    let side = match settings.agent.pane_position {
        PanePosition::Top => "top",
        PanePosition::Bottom => "bottom",
        PanePosition::Left => "left",
        PanePosition::Right => "right",
    };
    args.extend(["--initial-pane-position".into(), side.into()]);
    if let Some(cwd) = cwd {
        args.extend(["--agent-source-cwd".into(), cwd.to_string_lossy().into_owned()]);
    }
    if let Some(session) = resume {
        args.extend(["--initial-load-session-id".into(), session.to_string()]);
        if let Some(cwd) = cwd {
            args.extend(["--initial-load-cwd".into(), cwd.to_string_lossy().into_owned()]);
        }
    }
    let mut command = Command::new(wta.to_string_lossy()).args(args);
    command.env = environment(&stctl);
    command.cwd = cwd.map(Path::to_path_buf);
    Ok(command)
}

/// What to tell the user about starting the agent's session in `folder`, if anything (see
/// `ResolvedAgent::folder_warning`). The agent is the running master's.
pub fn folder_warning(folder: &Path) -> Option<String> {
    let agent = MASTER.with_borrow(|slot| slot.as_ref().map(|master| master.agent.clone()))?;
    agent.folder_warning(folder, |name| std::env::var(name).ok())
}

/// The agent the running master talks to: its helper id and its name.
pub fn running_agent() -> Option<(String, String)> {
    MASTER.with_borrow(|slot| slot.as_ref().map(|master| (master.agent.id.clone(), master.agent.name.clone())))
}

/// Stop the master; called when the application shuts down.
pub fn stop() {
    MASTER.with_borrow_mut(|slot| {
        if let Some(mut master) = slot.take() {
            master.process.kill().ok();
            master.process.wait().ok();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_is_named_to_the_helper_with_its_model_the_way_it_takes_one() {
        let agent = |model: Option<&str>| ResolvedAgent {
            id: "claude".into(),
            name: "Claude".into(),
            command: "claude-code-acp".into(),
            model: model.map(str::to_string),
        };
        let base = ["--agent", "claude-code-acp", "--agent-id", "claude"];
        assert_eq!(agent_arguments(&agent(None)), base);
        assert_eq!(agent_arguments(&agent(Some("opus"))), [&base[..], &["--acp-model", "opus"]].concat());
        assert_eq!(
            agent_arguments(&agent(Some("custom:mine:llama3"))),
            [&base[..], &["--custom-model-selection", "custom:mine:llama3"]].concat(),
            "an endpoint of one's own goes by another option"
        );
    }

    #[test]
    fn the_helpers_list_of_sessions_is_read() {
        let listed = concat!(
            r#"{"session_id":"abc","provider_id":"claude","session_universe":null,"cwd":"/src/app","title":"fix the build","status":"Historical","last_activity_at_ms":1795914015792,"origin":"AgentPane","location":"Host"}"#,
            "\n",
            r#"{"session_id":"m-1","provider_id":"custom:mock","cwd":null,"title":null,"status":"Idle","last_activity_at_ms":null,"location":"Host","session_universe":"u1"}"#,
            "\nnot json\n",
            r#"{"provider_id":"claude"}"#,
            "\n",
        );
        let sessions = parse_sessions(listed);
        assert_eq!(sessions.len(), 2);
        assert_eq!(
            sessions[0],
            AgentSession {
                id: "abc".into(),
                provider: "claude".into(),
                title: Some("fix the build".into()),
                cwd: Some("/src/app".into()),
                status: "Historical".into(),
                last_activity_ms: Some(1795914015792),
                location: "host".into(),
                universe: None,
            }
        );
        assert_eq!((sessions[1].title.as_deref(), sessions[1].universe.as_deref(), sessions[1].last_activity_ms), (None, Some("u1"), None));
    }
}
