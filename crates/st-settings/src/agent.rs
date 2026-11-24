//! Which AI agent the agent pane talks to.
//!
//! smarterterm does not call any model itself: it runs an agent program that speaks the Agent
//! Client Protocol (ACP) and passes prompts and terminal context to it. The setting names are
//! those of Microsoft's Intelligent Terminal.

use serde::Deserialize;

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
}

impl KnownAgent {
    /// The id the helper is given for this agent.
    fn helper_id(&self) -> String {
        if self.in_helper_registry { self.id.to_string() } else { format!("custom:{}", self.id) }
    }
}

/// The agents with built-in support, in the order they are tried when none is chosen.
/// Commands are the ones upstream uses (its agent registry, pinned adapter versions included).
pub const KNOWN_AGENTS: [KnownAgent; 6] = [
    KnownAgent {
        id: "claude",
        name: "Claude",
        program: "claude",
        acp_command: "npx -y @agentclientprotocol/claude-agent-acp@0.65.0",
        in_helper_registry: true,
    },
    KnownAgent {
        id: "codex",
        name: "Codex",
        program: "codex",
        acp_command: "npx -y @agentclientprotocol/codex-acp@1.1.13",
        in_helper_registry: true,
    },
    KnownAgent { id: "gemini", name: "Gemini", program: "gemini", acp_command: "gemini --acp", in_helper_registry: true },
    // Not in upstream's registry: xAI's own command-line agent speaks ACP on `agent stdio`.
    KnownAgent { id: "grok", name: "Grok", program: "grok", acp_command: "grok agent stdio", in_helper_registry: false },
    KnownAgent {
        id: "copilot",
        name: "GitHub Copilot",
        program: "copilot",
        acp_command: "copilot --acp --stdio",
        in_helper_registry: true,
    },
    KnownAgent { id: "opencode", name: "OpenCode", program: "opencode", acp_command: "opencode acp", in_helper_registry: true },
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
                Ok(ResolvedAgent { id: agent.helper_id(), name: agent.name.into(), command: with_model(agent.acp_command) })
            }
            None => {
                let agent = KNOWN_AGENTS.iter().find(|a| installed(a)).ok_or_else(|| {
                    let programs: Vec<_> = KNOWN_AGENTS.iter().map(|a| a.program).collect();
                    format!("no agent is installed; smarterterm looks for {}", programs.join(", "))
                })?;
                Ok(ResolvedAgent { id: agent.helper_id(), name: agent.name.into(), command: with_model(agent.acp_command) })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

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
}
