//! Which AI agent the agent pane talks to.
//!
//! smarterterm does not call any model itself: it runs an agent program that speaks the Agent
//! Client Protocol (ACP) and passes prompts and terminal context to it. The setting names are
//! those of Microsoft's Intelligent Terminal.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use crate::Machine;

/// An agent smarterterm knows how to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownAgent {
    /// The name used in settings (`"acpAgent": "claude"`).
    pub id: &'static str,
    pub name: &'static str,
    /// The program whose presence on `$PATH` means the agent is installed.
    pub program: &'static str,
    /// The command that starts it speaking ACP on its standard input and output.
    pub acp_command: &'static str,
    /// Whether upstream's helper knows the agent by this id. One it does not know is handed
    /// to it as a custom agent (`custom:<id>`), which it runs just the same.
    pub in_helper_registry: bool,
    /// Whether the program, run in a terminal, takes a first prompt as its argument and stays
    /// to talk (`claude "fix the build"`): what handing it a task in a tab of its own needs.
    /// Set for the programs whose help says so; the others have not been looked at.
    pub takes_prompt: bool,
    /// What the program, run in a terminal, takes before a session's id to resume that session
    /// (`claude --resume ID`, `codex resume ID`), as upstream's registry and the programs' help say.
    pub resume: &'static str,
    /// It runs a model on this machine: chosen only by name, never as the first one installed,
    /// and it needs `acpModel`.
    pub local: bool,
}

impl KnownAgent {
    /// The known agent the helper calls `id` (`claude`, or `custom:grok` for one it does not know).
    pub fn by_helper_id(id: &str) -> Option<&'static KnownAgent> {
        KNOWN_AGENTS.iter().find(|agent| !agent.local && agent.helper_id() == id)
    }

    /// The command line that resumes session `session` in a terminal, or `None` when the id has
    /// characters an id does not need (it is put on a command line).
    pub fn resume_command(&self, program: &str, session: &str) -> Option<Vec<String>> {
        let safe = !session.is_empty()
            && !session.starts_with('-')
            && session.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        safe.then(|| vec![program.to_string(), self.resume.to_string(), session.to_string()])
    }

    /// The id the helper is given for this agent.
    fn helper_id(&self) -> String {
        if self.in_helper_registry { self.id.to_string() } else { format!("custom:{}", self.id) }
    }
}

/// The agents with built-in support, in the order they are tried when none is chosen.
/// Commands are the ones upstream uses (its agent registry, pinned adapter versions included).
pub const KNOWN_AGENTS: [KnownAgent; 7] = [
    KnownAgent {
        id: "claude",
        name: "Claude",
        program: "claude",
        acp_command: "npx -y @agentclientprotocol/claude-agent-acp@0.65.0",
        in_helper_registry: true,
        takes_prompt: true,
        resume: "--resume",
        local: false,
    },
    KnownAgent {
        id: "codex",
        name: "Codex",
        program: "codex",
        acp_command: "npx -y @agentclientprotocol/codex-acp@1.1.13",
        in_helper_registry: true,
        takes_prompt: true,
        resume: "resume",
        local: false,
    },
    KnownAgent {
        id: "gemini",
        name: "Gemini",
        program: "gemini",
        acp_command: "gemini --acp",
        in_helper_registry: true,
        takes_prompt: true,
        resume: "--resume",
        local: false,
    },
    // Not in upstream's registry: xAI's own command-line agent speaks ACP on `agent stdio`.
    KnownAgent {
        id: "grok",
        name: "Grok",
        program: "grok",
        acp_command: "grok agent stdio",
        in_helper_registry: false,
        takes_prompt: true,
        resume: "--resume",
        local: false,
    },
    KnownAgent {
        id: "copilot",
        name: "GitHub Copilot",
        program: "copilot",
        acp_command: "copilot --acp --stdio",
        in_helper_registry: true,
        takes_prompt: false,
        resume: "--resume",
        local: false,
    },
    KnownAgent {
        id: "opencode",
        name: "OpenCode",
        program: "opencode",
        acp_command: "opencode acp",
        in_helper_registry: true,
        takes_prompt: false,
        resume: "--session",
        local: false,
    },
    // A model on this machine, served by Ollama (`OLLAMA_HOST`, by default localhost:11434),
    // through smarterterm's own agent `stlocal`. The model is `acpModel`. (Codex's adapter can
    // also use Ollama, but its large prompt and namespaced tools were too much for a 26B model.)
    KnownAgent {
        id: "ollama",
        name: "Local model (Ollama)",
        program: "ollama",
        acp_command: "stlocal",
        in_helper_registry: false,
        takes_prompt: false,
        resume: "",
        local: true,
    },
];

/// Where the agent pane docks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PanePosition {
    Top,
    #[default]
    Bottom,
    Left,
    Right,
}

/// The agent settings as written in the file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentSettings {
    /// `acpAgent`: a known agent's id, or `custom:<name>` together with `acpCustomCommand`.
    /// `None` means "the first known agent that is installed".
    pub agent: Option<String>,
    /// `acpCustomCommand`: the command of a custom agent.
    pub custom_command: Option<String>,
    /// `acpModel`: a model name passed to the agent, if it takes one.
    pub model: Option<String>,
    /// `agentPanePosition`.
    pub pane_position: PanePosition,
    /// `autoErrorDetectionEnabled`: notice failed commands. On by default.
    pub error_detection: bool,
    /// `autoFixEnabled`: send a failed command's context to the agent without being asked.
    /// Off by default, because it sends terminal output to a model on its own.
    pub auto_fix: bool,
    /// `agentSessionManagement`: let the agent tooling install its hook plugins into the agents'
    /// own configuration (`~/.claude`, `~/.codex`, `~/.gemini`) to track their sessions. Off by
    /// default in smarterterm, because it edits other programs' settings.
    pub session_management: bool,
}

/// The agent to run, worked out from the settings and what is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAgent {
    pub id: String,
    pub name: String,
    pub command: String,
}

impl AgentSettings {
    /// Which agent to start. `Err` says, in words for the user, why none can be.
    pub fn resolve(&self, machine: &Machine) -> Result<ResolvedAgent, String> {
        let installed = |agent: &KnownAgent| machine.has_program(agent.program);
        let with_model = |command: &str| match &self.model {
            Some(model) if !model.is_empty() => format!("{command} --model {model}"),
            _ => command.to_string(),
        };
        match self.agent.as_deref() {
            Some(id) if id.starts_with("custom:") => {
                let command = self.custom_command.as_deref().filter(|c| !c.trim().is_empty()).ok_or_else(|| {
                    format!("the agent \"{id}\" needs \"acpCustomCommand\" in the settings: the command that starts it")
                })?;
                let name = id.trim_start_matches("custom:");
                Ok(ResolvedAgent { id: id.to_string(), name: name.to_string(), command: command.to_string() })
            }
            Some(id) => {
                let agent = KNOWN_AGENTS.iter().find(|a| a.id == id).ok_or_else(|| {
                    let known: Vec<_> = KNOWN_AGENTS.iter().map(|a| a.id).collect();
                    format!("\"{id}\" is not an agent smarterterm knows ({}); use \"custom:<name>\" with \"acpCustomCommand\" for others", known.join(", "))
                })?;
                if !installed(agent) {
                    return Err(format!("{} is selected but the `{}` command is not installed", agent.name, agent.program));
                }
                if agent.local {
                    let model = self.model.as_deref().map(str::trim).filter(|model| !model.is_empty()).ok_or_else(|| {
                        format!("{} needs \"acpModel\" in the settings: an Ollama model that can call tools, such as gemma4:26b (`ollama list` shows yours)", agent.name)
                    })?;
                    let command = format!("{} --model {}", agent.acp_command, shell_words::quote(model));
                    return Ok(ResolvedAgent { id: agent.helper_id(), name: format!("{model} (Ollama)"), command });
                }
                Ok(ResolvedAgent { id: agent.helper_id(), name: agent.name.into(), command: with_model(agent.acp_command) })
            }
            None => {
                let agent = KNOWN_AGENTS.iter().find(|a| !a.local && installed(a)).ok_or_else(|| {
                    let programs: Vec<_> = KNOWN_AGENTS.iter().filter(|a| !a.local).map(|a| a.program).collect();
                    format!("no agent is installed; smarterterm looks for {}", programs.join(", "))
                })?;
                Ok(ResolvedAgent { id: agent.helper_id(), name: agent.name.into(), command: with_model(agent.acp_command) })
            }
        }
    }
}

/// A task handed to an agent's own program, to be run in a tab of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delegation {
    /// The agent's name, for telling the user who has the task.
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
}

impl AgentSettings {
    /// How to start the agent's own program on `task`: the chosen agent, or the first one
    /// installed that can be started that way. `Err` says, in words for the user, why not.
    pub fn delegate(&self, machine: &Machine, task: &str) -> Result<Delegation, String> {
        let task = task.trim();
        if task.is_empty() {
            return Err("type the task after the question mark".into());
        }
        let able: Vec<&str> = KNOWN_AGENTS.iter().filter(|a| a.takes_prompt).map(|a| a.name).collect();
        let agent = match self.agent.as_deref() {
            Some(id) if id.starts_with("custom:") => {
                return Err(format!("a custom agent cannot be handed a task in a tab; choose one of {} as \"acpAgent\"", able.join(", ")));
            }
            Some(id) => {
                let agent = KNOWN_AGENTS.iter().find(|a| a.id == id).ok_or_else(|| format!("\"{id}\" is not an agent smarterterm knows"))?;
                if !agent.takes_prompt {
                    return Err(format!("smarterterm does not know how to hand {} a task in a tab; {} can take one", agent.name, able.join(", ")));
                }
                if !machine.has_program(agent.program) {
                    return Err(format!("{} is selected but the `{}` command is not installed", agent.name, agent.program));
                }
                agent
            }
            None => KNOWN_AGENTS
                .iter()
                .find(|a| a.takes_prompt && !a.local && machine.has_program(a.program))
                .ok_or_else(|| format!("none of {} is installed", able.join(", ")))?,
        };
        let mut args = Vec::new();
        if let Some(model) = self.model.as_deref().filter(|model| !model.is_empty()) {
            args.extend(["--model".to_string(), model.to_string()]);
        }
        // The task is the program's argument: it must not read as one of its options.
        args.push(if task.starts_with('-') { format!("Task: {task}") } else { task.to_string() });
        Ok(Delegation { name: agent.name.to_string(), program: agent.program.to_string(), args })
    }
}

impl ResolvedAgent {
    /// Whether this is Google's Gemini CLI, chosen by name or started by a custom command.
    fn is_gemini(&self) -> bool {
        self.id == "gemini"
            || crate::split_command_line(&self.command).is_some_and(|(program, _)| Path::new(&program).file_name().is_some_and(|name| name == "gemini"))
    }

    /// What the user should know before the agent's session starts in `folder`, if anything.
    ///
    /// Gemini CLI connects to the tools a client offers only in a folder it trusts, and says
    /// nothing when it does not: the agent pane then works, but Gemini cannot put a command into
    /// the terminal. `env` reads an environment variable (a parameter for the tests).
    pub fn folder_warning(&self, folder: &Path, env: impl Fn(&str) -> Option<String>) -> Option<String> {
        if !self.is_gemini() {
            return None;
        }
        // Gemini's own switches, as its 0.68 release reads them.
        match env("GEMINI_CLI_TRUST_WORKSPACE").as_deref() {
            Some("true") => return None,
            Some("false") => return Some(gemini_warning(folder)),
            _ => {}
        }
        let home = env("GEMINI_CLI_HOME").or_else(|| env("HOME")).map(PathBuf::from)?;
        let read = |file: PathBuf| std::fs::read_to_string(file).ok().and_then(|text| serde_json::from_str::<Value>(&crate::jsonc::to_json(&text)).ok());
        // Folder trust can be switched off altogether; every folder is trusted then.
        let settings = read(home.join(".gemini/settings.json"));
        if settings.as_ref().and_then(|s| s.pointer("/security/folderTrust/enabled")) == Some(&Value::Bool(false)) {
            return None;
        }
        let file = env("GEMINI_CLI_TRUSTED_FOLDERS_PATH").map_or_else(|| home.join(".gemini/trustedFolders.json"), PathBuf::from);
        let rules = read(file).unwrap_or(Value::Null);
        (gemini_trust(&rules, folder) != Some(true)).then(|| gemini_warning(folder))
    }
}

fn gemini_warning(folder: &Path) -> String {
    format!(
        "Gemini does not trust {}, so it cannot run commands for you here. Start `gemini` in this folder once, trust it, and open the agent pane again.",
        folder.display()
    )
}

/// What Gemini CLI's list of trusted folders (`~/.gemini/trustedFolders.json`, parsed) says about
/// `folder`: `Some(true)` trusted, `Some(false)` named as not trusted, `None` no rule at all,
/// which Gemini treats as not trusted.
///
/// The rule is Gemini's (read from its 0.68 release): of the rules whose folder contains this
/// one, the one written with the longest path decides, and a `TRUST_PARENT` rule stands for the
/// parent of the path it names.
pub fn gemini_trust(rules: &Value, folder: &Path) -> Option<bool> {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let folder = real(folder);
    let mut decided: Option<(usize, bool)> = None;
    for (path, level) in rules.as_object()? {
        let (covers, trusted) = match level.as_str() {
            Some("TRUST_FOLDER") => (Some(Path::new(path)), true),
            Some("TRUST_PARENT") => (Path::new(path).parent(), true),
            Some("DO_NOT_TRUST") => (Some(Path::new(path)), false),
            _ => continue,
        };
        let Some(covers) = covers else { continue };
        if folder.starts_with(real(covers)) && decided.is_none_or(|(length, _)| path.len() > length) {
            decided = Some((path.len(), trusted));
        }
    }
    decided.map(|(_, trusted)| trusted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A machine whose `$PATH` holds the given programs.
    fn machine_with(programs: &[&str]) -> (Machine, PathBuf) {
        let dir = std::env::temp_dir().join(format!("st-settings-agents-{}-{}", std::process::id(), programs.join("-")));
        std::fs::create_dir_all(&dir).unwrap();
        for program in programs {
            std::fs::write(dir.join(program), "").unwrap();
        }
        (Machine { path: vec![dir.clone()], ..Default::default() }, dir)
    }

    #[test]
    fn a_local_model_runs_through_stlocal_and_is_never_picked_by_itself() {
        let (machine, dir) = machine_with(&["ollama", "claude"]);
        // Never picked by itself: with nothing chosen, Claude is.
        assert_eq!(AgentSettings::default().resolve(&machine).unwrap().id, "claude");
        let local = AgentSettings { agent: Some("ollama".into()), ..Default::default() };
        assert!(local.resolve(&machine).unwrap_err().contains("acpModel"));
        let agent = AgentSettings { model: Some("gemma4:26b".into()), ..local }.resolve(&machine).unwrap();
        assert_eq!((agent.id.as_str(), agent.name.as_str()), ("custom:ollama", "gemma4:26b (Ollama)"));
        assert_eq!(agent.command, "stlocal --model gemma4:26b");
        // Its sessions are not resumed in a terminal: there is no program to resume them with.
        assert!(KnownAgent::by_helper_id("custom:ollama").is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_session_is_resumed_with_the_programs_own_option() {
        let claude = KnownAgent::by_helper_id("claude").unwrap();
        assert_eq!(claude.resume_command("claude", "0a1b-2c").unwrap(), ["claude", "--resume", "0a1b-2c"]);
        // Codex takes a subcommand; Grok is known to the helper as a custom agent.
        assert_eq!(KnownAgent::by_helper_id("codex").unwrap().resume_command("codex", "x").unwrap(), ["codex", "resume", "x"]);
        assert_eq!(KnownAgent::by_helper_id("custom:grok").unwrap().name, "Grok");
        assert!(KnownAgent::by_helper_id("grok").is_none());
        // What goes on the command line has to look like an id.
        for bad in ["", "--dangerously-skip-permissions", "a b", "a;rm", "$(x)"] {
            assert!(claude.resume_command("claude", bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_first_installed_agent_is_used_when_none_is_chosen() {
        let (machine, dir) = machine_with(&["gemini", "codex"]);
        let agent = AgentSettings::default().resolve(&machine).unwrap();
        assert_eq!((agent.id.as_str(), agent.name.as_str()), ("codex", "Codex"));
        assert_eq!(agent.command, "npx -y @agentclientprotocol/codex-acp@1.1.13");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_agent_the_helper_does_not_know_is_passed_as_a_custom_one() {
        let (machine, dir) = machine_with(&["grok"]);
        let agent = AgentSettings { agent: Some("grok".into()), ..Default::default() }.resolve(&machine).unwrap();
        assert_eq!((agent.id.as_str(), agent.name.as_str(), agent.command.as_str()), ("custom:grok", "Grok", "grok agent stdio"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_chosen_agent_must_be_installed() {
        let (machine, dir) = machine_with(&["gemini"]);
        let chosen = |id: &str| AgentSettings { agent: Some(id.into()), ..Default::default() };
        assert_eq!(chosen("gemini").resolve(&machine).unwrap().command, "gemini --acp");
        assert!(chosen("claude").resolve(&machine).unwrap_err().contains("`claude` command is not installed"));
        assert!(chosen("clippy").resolve(&machine).unwrap_err().contains("not an agent smarterterm knows"));
        let with_model = AgentSettings { agent: Some("gemini".into()), model: Some("pro".into()), ..Default::default() };
        assert_eq!(with_model.resolve(&machine).unwrap().command, "gemini --acp --model pro");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_task_goes_to_the_agents_own_program() {
        let (machine, dir) = machine_with(&["gemini", "grok", "copilot"]);
        let settings = |agent: Option<&str>| AgentSettings { agent: agent.map(String::from), ..Default::default() };
        let task = |settings: &AgentSettings, task: &str| settings.delegate(&machine, task);
        // No agent chosen: the first one installed that takes a task.
        let first = task(&settings(None), "  why does the build fail?  ").unwrap();
        assert_eq!((first.name.as_str(), first.program.as_str(), first.args), ("Gemini", "gemini", vec!["why does the build fail?".to_string()]));
        assert_eq!(task(&settings(Some("grok")), "tidy up").unwrap().program, "grok");
        // The model goes along, and a task cannot pass for an option.
        let with_model = AgentSettings { agent: Some("gemini".into()), model: Some("pro".into()), ..Default::default() };
        assert_eq!(task(&with_model, "--help me").unwrap().args, ["--model", "pro", "Task: --help me"]);
        // What cannot be done is said.
        assert!(task(&settings(None), "   ").unwrap_err().contains("after the question mark"));
        assert!(task(&settings(Some("claude")), "x").unwrap_err().contains("not installed"));
        assert!(task(&settings(Some("copilot")), "x").unwrap_err().contains("does not know how to hand GitHub Copilot a task"));
        assert!(task(&settings(Some("custom:mock")), "x").unwrap_err().contains("custom agent"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_custom_agent_needs_its_command() {
        let machine = Machine::default();
        let mut settings = AgentSettings { agent: Some("custom:mock".into()), ..Default::default() };
        assert!(settings.resolve(&machine).unwrap_err().contains("acpCustomCommand"));
        settings.custom_command = Some("python3 mock.py".into());
        let agent = settings.resolve(&machine).unwrap();
        assert_eq!((agent.id.as_str(), agent.name.as_str(), agent.command.as_str()), ("custom:mock", "mock", "python3 mock.py"));
    }

    #[test]
    fn no_agent_installed_is_explained() {
        let error = AgentSettings::default().resolve(&Machine::default()).unwrap_err();
        assert!(error.contains("no agent is installed") && error.contains("claude"));
    }

    #[test]
    fn gemini_trusts_a_folder_by_its_longest_rule() {
        let rules = json!({
            "/home/u": "TRUST_FOLDER",
            "/home/u/untrusted": "DO_NOT_TRUST",
            "/srv/work/app": "TRUST_PARENT",
            "/odd": "SOMETHING_ELSE",
        });
        let trust = |folder: &str| gemini_trust(&rules, Path::new(folder));
        assert_eq!(trust("/home/u"), Some(true));
        assert_eq!(trust("/home/u/src/project"), Some(true));
        assert_eq!(trust("/home/u/untrusted/deep"), Some(false));
        // The parent of the named path is what a TRUST_PARENT rule covers.
        assert_eq!(trust("/srv/work/other"), Some(true));
        assert_eq!(trust("/srv"), None);
        // A folder is not inside another because its name starts the same way.
        assert_eq!(trust("/home/user2"), None);
        assert_eq!(trust("/odd"), None);
        assert_eq!(gemini_trust(&Value::Null, Path::new("/home/u")), None);
    }

    #[test]
    fn only_gemini_in_a_folder_it_does_not_trust_gets_a_warning() {
        let home = std::env::temp_dir().join(format!("st-settings-gemini-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".gemini")).unwrap();
        let trusted = home.join("trusted");
        std::fs::write(home.join(".gemini/trustedFolders.json"), json!({ trusted.to_str().unwrap(): "TRUST_FOLDER" }).to_string()).unwrap();
        let agent = |id: &str, command: &str| ResolvedAgent { id: id.into(), name: id.into(), command: command.into() };
        let gemini = agent("gemini", "gemini --acp");
        let home_text = home.to_string_lossy().into_owned();
        let env = |extra: Option<(&'static str, &'static str)>| {
            let home = home_text.clone();
            move |name: &str| match (name, extra) {
                ("HOME", _) => Some(home.clone()),
                (name, Some((key, value))) if name == key => Some(value.to_string()),
                _ => None,
            }
        };
        let elsewhere = Path::new("/somewhere/else");
        assert_eq!(gemini.folder_warning(&trusted.join("project"), env(None)), None);
        let warning = gemini.folder_warning(elsewhere, env(None)).unwrap();
        assert!(warning.contains("does not trust /somewhere/else"), "{warning}");
        // Started by a custom command it is still Gemini; other agents have no such rule.
        assert!(agent("custom:g", "/opt/bin/gemini --acp").folder_warning(elsewhere, env(None)).is_some());
        assert_eq!(agent("claude", "npx -y adapter").folder_warning(elsewhere, env(None)), None);
        // Gemini's own switches.
        assert_eq!(gemini.folder_warning(elsewhere, env(Some(("GEMINI_CLI_TRUST_WORKSPACE", "true")))), None);
        std::fs::write(home.join(".gemini/settings.json"), "{ // off\n \"security\": { \"folderTrust\": { \"enabled\": false } } }").unwrap();
        assert_eq!(gemini.folder_warning(elsewhere, env(None)), None);
        std::fs::remove_dir_all(home).unwrap();
    }
}
