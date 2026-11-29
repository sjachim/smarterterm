//! The layout a window was closed with: its tabs, how each is split, and which profile and
//! directory every pane had. Kept between runs so that a window can open the way the last one
//! was left (`"firstWindowPreference": "persistedWindowLayout"`). Programs are not kept: each
//! pane starts its profile afresh in the remembered directory. What each pane showed is kept
//! beside the layout (unless `"restoreScrollback"` is off) and put back above the new program's
//! first prompt.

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
    /// The colour the user chose for the tab (`#rrggbb`), if any.
    #[serde(default)]
    pub color: Option<String>,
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
        /// The file, in [`texts_dir`], that holds what the pane showed, if that was kept.
        #[serde(default)]
        text: Option<String>,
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

/// Where what the panes showed is kept: `scrollback/` beside the layout, the user's alone.
pub fn texts_dir() -> Option<PathBuf> {
    Some(path()?.parent()?.join("scrollback"))
}

/// Forget what the panes of the last remembered window showed.
pub fn clear_texts() {
    if let Some(dir) = texts_dir() {
        std::fs::remove_dir_all(dir).ok();
    }
}

/// Keep what a pane showed (a terminal snapshot: its size and the bytes that rebuild it)
/// under `name`. Returns the name if it was written.
pub fn save_text(name: &str, rows: usize, cols: usize, bytes: &[u8]) -> Option<String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let dir = texts_dir()?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).ok()?;
    // Terminal text can hold anything that was on screen: nobody else's to read.
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(dir.join(name)).ok()?;
    file.write_all(format!("{rows} {cols}\n").as_bytes()).ok()?;
    file.write_all(bytes).ok()?;
    Some(name.to_string())
}

/// What was kept under `name`: the size and the bytes. `None` for a name that is not one of
/// ours or a file that is not what [`save_text`] writes.
pub fn load_text(name: &str) -> Option<(usize, usize, Vec<u8>)> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') || name.starts_with('.') {
        return None;
    }
    let bytes = std::fs::read(texts_dir()?.join(name)).ok()?;
    let end = bytes.iter().position(|byte| *byte == b'\n')?;
    let (rows, cols) = std::str::from_utf8(&bytes[..end]).ok()?.split_once(' ')?;
    let (rows, cols): (usize, usize) = (rows.parse().ok()?, cols.parse().ok()?);
    ((1..=1000).contains(&rows) && (1..=2000).contains(&cols)).then(|| (rows, cols, bytes[end + 1..].to_vec()))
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
        let pane = |profile: &str, cwd: &str| Node::Pane { profile: profile.into(), cwd: Some(cwd.into()), session: None, text: None };
        let window = SavedWindow {
            width: 1200,
            height: 700,
            selected: 1,
            sidebar: true,
            tabs: vec![
                SavedTab { name: None, color: None, panes: pane("Bash", "/home/u") },
                SavedTab {
                    name: Some("build".into()),
                    color: Some("#3e63dd".into()),
                    panes: Node::Split {
                        down: false,
                        fraction: 0.4,
                        first: Box::new(pane("Zsh", "/src")),
                        second: Box::new(Node::Split {
                            down: true,
                            fraction: 0.5,
                            first: Box::new(pane("Python", "/src")),
                            second: Box::new(Node::Pane { profile: "Bash".into(), cwd: None, session: Some("abc-1".into()), text: Some("pane-3".into()) }),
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
        // A layout written before panes' texts were kept is still read.
        let old = r#"{"width":1,"height":1,"selected":0,"sidebar":false,"tabs":[{"name":null,"panes":{"pane":{"profile":"Bash","cwd":null}}}]}"#;
        assert_eq!(serde_json::from_str::<SavedWindow>(old).unwrap().tabs[0].panes, Node::Pane { profile: "Bash".into(), cwd: None, session: None, text: None });
    }

    #[test]
    fn only_names_of_ours_are_read_as_kept_texts() {
        for name in ["", "../layout.json", "a/b", ".hidden", "pane 1"] {
            assert_eq!(load_text(name), None, "{name:?}");
        }
    }
}
