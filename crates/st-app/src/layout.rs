//! The layout a window was closed with: its tabs, how each is split, and which profile and
//! directory every pane had. Kept between runs so that a window can open the way the last one
//! was left (`"firstWindowPreference": "persistedWindowLayout"`). Programs and their output are
//! not kept: each pane starts its profile afresh in the remembered directory.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    pub width: i32,
    pub height: i32,
    /// Position of the tab that was selected.
    pub selected: usize,
    pub sidebar: bool,
    pub tabs: Vec<SavedTab>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedTab {
    /// The name the user gave the tab, if any.
    pub name: Option<String>,
    pub panes: Node,
}

/// A tab's pane tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Node {
    Pane {
        profile: String,
        cwd: Option<PathBuf>,
        /// The hosted session the pane showed, if it was one: still running, it is attached
        /// to again instead of starting the profile anew.
        #[serde(default)]
        session: Option<String>,
    },
    Split {
        /// The second half is below the first rather than to its right.
        down: bool,
        /// The share of the space the first half has, from 0 to 1.
        fraction: f64,
        first: Box<Node>,
        second: Box<Node>,
    },
}

/// Where the layout is kept: `$XDG_STATE_HOME/smarterterm/layout.json`, by default under
/// `~/.local/state`.
pub fn path() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
    Some(state.join("smarterterm").join("layout.json"))
}

/// Remember a window. Failing to is not worth interrupting the user for.
pub fn save(window: &SavedWindow) {
    let Some(path) = path() else { return };
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, serde_json::to_vec_pretty(window).unwrap_or_default()));
    if let Err(err) = written {
        eprintln!("smarterterm: {}: {err}", path.display());
    }
}

/// The remembered window, if there is one that can be read and has a tab.
pub fn load() -> Option<SavedWindow> {
    let text = std::fs::read_to_string(path()?).ok()?;
    serde_json::from_str::<SavedWindow>(&text).ok().filter(|window| !window.tabs.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_survives_being_written_and_read() {
        let pane = |profile: &str, cwd: &str| Node::Pane { profile: profile.into(), cwd: Some(cwd.into()), session: None };
        let window = SavedWindow {
            width: 1200,
            height: 700,
            selected: 1,
            sidebar: true,
            tabs: vec![
                SavedTab { name: None, panes: pane("Bash", "/home/u") },
                SavedTab {
                    name: Some("build".into()),
                    panes: Node::Split {
                        down: false,
                        fraction: 0.4,
                        first: Box::new(pane("Zsh", "/src")),
                        second: Box::new(Node::Split {
                            down: true,
                            fraction: 0.5,
                            first: Box::new(pane("Python", "/src")),
                            second: Box::new(Node::Pane { profile: "Bash".into(), cwd: None, session: Some("abc-1".into()) }),
                        }),
                    },
                },
            ],
        };
        let text = serde_json::to_string(&window).unwrap();
        assert_eq!(serde_json::from_str::<SavedWindow>(&text).unwrap(), window);
        // A file from something else, or cut short, is no layout.
        assert!(serde_json::from_str::<SavedWindow>("{}").is_err());
        assert!(serde_json::from_str::<SavedWindow>(&text[..text.len() / 2]).is_err());
    }
}
