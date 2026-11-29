//! What a window opens with, written as Windows Terminal writes it: `startupActions` in the
//! settings and the same words on the command line.
//!
//! ```text
//! new-tab -p "SSH - build" ; split-pane -H -d ~/src htop ; new-tab --title logs ; focus-tab -t 0
//! ```
//!
//! The commands are separated by `;` and read left to right. Those smarterterm has:
//!
//! - `new-tab` (`nt`): `-p`/`--profile NAME`, `-d`/`--startingDirectory DIR`, `--title TEXT`, then
//!   optionally a program and its arguments to run instead of the profile's own.
//! - `split-pane` (`sp`): the same, and `-H`/`--horizontal` for a pane below or `-V`/`--vertical`
//!   for one to the right (the default). It splits the pane made last.
//! - `focus-tab` (`ft`): `-t`/`--target INDEX`, counted from 0.

use std::path::PathBuf;

/// One step of what a window opens with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupAction {
    NewTab(Start),
    /// Split the pane made last; `down` puts the new pane below it instead of to its right.
    SplitPane { down: bool, start: Start },
    /// Bring the tab at this place, counted from 0, to the front.
    FocusTab(usize),
}

/// What a new tab or pane runs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Start {
    /// The profile by name; `None` is the default profile.
    pub profile: Option<String>,
    pub directory: Option<PathBuf>,
    pub title: Option<String>,
    /// A program and its arguments to run instead of the profile's command line.
    pub command: Vec<String>,
}

/// Whether a word starts a command of this language: what tells `smarterterm new-tab …` from
/// an option on the command line.
pub fn is_command(word: &str) -> bool {
    matches!(word, "new-tab" | "nt" | "split-pane" | "sp" | "focus-tab" | "ft")
}

/// Read a line of commands as a shell would split it (quotes hold words together).
pub fn parse(text: &str) -> Result<Vec<StartupAction>, String> {
    let words = shell_words::split(text).map_err(|_| "a quote is not closed".to_string())?;
    parse_words(&words)
}

/// Read commands from words that are already apart, as a command line's arguments are. A `;`
/// separates commands whether it stands alone or ends a word.
pub fn parse_words(words: &[String]) -> Result<Vec<StartupAction>, String> {
    let mut commands: Vec<Vec<String>> = vec![Vec::new()];
    for word in words {
        match word.strip_suffix(';') {
            // `\;` is a semicolon that belongs to the word.
            Some(rest) if rest.ends_with('\\') => commands.last_mut().expect("never empty").push(format!("{};", &rest[..rest.len() - 1])),
            Some(rest) => {
                if !rest.is_empty() {
                    commands.last_mut().expect("never empty").push(rest.to_string());
                }
                commands.push(Vec::new());
            }
            None => commands.last_mut().expect("never empty").push(word.clone()),
        }
    }
    commands.iter().filter(|command| !command.is_empty()).map(|command| one(command)).collect()
}

fn one(words: &[String]) -> Result<StartupAction, String> {
    let (name, rest) = words.split_first().expect("empty commands are left out");
    match name.as_str() {
        "new-tab" | "nt" => Ok(StartupAction::NewTab(start(name, rest, &mut |_| false)?)),
        "split-pane" | "sp" => {
            let mut down = false;
            let start = start(name, rest, &mut |option| match option {
                "-H" | "--horizontal" => {
                    down = true;
                    true
                }
                "-V" | "--vertical" => {
                    down = false;
                    true
                }
                _ => false,
            })?;
            Ok(StartupAction::SplitPane { down, start })
        }
        "focus-tab" | "ft" => match rest {
            [option, index] if option == "-t" || option == "--target" => {
                index.parse().map(StartupAction::FocusTab).map_err(|_| format!("{name}: \"{index}\" is not the place of a tab (0 is the first)"))
            }
            _ => Err(format!("{name} wants -t and the place of a tab, as in \"{name} -t 0\"")),
        },
        other => Err(format!("\"{other}\" is not a command smarterterm has here (new-tab, split-pane, focus-tab)")),
    }
}

/// The options new-tab and split-pane share, then the program to run. `own` is asked about
/// each option first and says whether it took it (split-pane's direction).
fn start(name: &str, words: &[String], own: &mut dyn FnMut(&str) -> bool) -> Result<Start, String> {
    let mut start = Start::default();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let mut value = |what: &str| words.next().cloned().ok_or_else(|| format!("{name}: {word} needs {what}"));
        match word.as_str() {
            "-p" | "--profile" => start.profile = Some(value("a profile's name")?),
            "-d" | "--startingDirectory" => start.directory = Some(PathBuf::from(value("a directory")?)),
            "--title" => start.title = Some(value("a title")?),
            option if own(option) => {}
            option if option.starts_with('-') && option.len() > 1 => return Err(format!("{name}: {option} is not an option smarterterm has")),
            // The first word that is not an option starts the program to run.
            program => {
                start.command = std::iter::once(program.to_string()).chain(words.cloned()).collect();
                break;
            }
        }
    }
    Ok(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_of_commands_is_read_as_windows_terminal_reads_it() {
        let read = parse(r#"new-tab -p "SSH - build" ; split-pane -H -d ~/src htop -d 5 ; nt --title logs; ft -t 0"#).unwrap();
        assert_eq!(
            read,
            [
                StartupAction::NewTab(Start { profile: Some("SSH - build".into()), ..Start::default() }),
                StartupAction::SplitPane {
                    down: true,
                    start: Start { directory: Some("~/src".into()), command: vec!["htop".into(), "-d".into(), "5".into()], ..Start::default() },
                },
                StartupAction::NewTab(Start { title: Some("logs".into()), ..Start::default() }),
                StartupAction::FocusTab(0),
            ]
        );
        // The short and long names mean the same; a pane goes to the right unless told otherwise.
        assert_eq!(parse("sp").unwrap(), [StartupAction::SplitPane { down: false, start: Start::default() }]);
        assert_eq!(parse("split-pane --vertical --profile Zsh").unwrap(), parse("sp -V -p Zsh").unwrap());
        // Nothing, or only separators, is no command at all.
        assert_eq!(parse("  ").unwrap(), []);
        assert_eq!(parse("; ;").unwrap(), []);
        // A semicolon the program is to get is written with a backslash.
        let kept = parse(r"new-tab sh -c 'echo a\; echo b'").unwrap();
        assert_eq!(kept, [StartupAction::NewTab(Start { command: vec!["sh".into(), "-c".into(), r"echo a\; echo b".into()], ..Start::default() })]);
        assert_eq!(
            parse_words(&["new-tab".into(), "echo".into(), r"a\;".into(), "b".into()]).unwrap(),
            [StartupAction::NewTab(Start { command: vec!["echo".into(), "a;".into(), "b".into()], ..Start::default() })]
        );
    }

    #[test]
    fn what_cannot_be_read_is_said() {
        for (text, said) in [
            ("new-tab -p", "needs a profile's name"),
            ("new-tab --colour red", "--colour is not an option"),
            ("focus-tab", "wants -t"),
            ("focus-tab -t first", "not the place of a tab"),
            ("move-focus left", "is not a command smarterterm has here"),
            ("new-tab 'unclosed", "a quote is not closed"),
        ] {
            let err = parse(text).unwrap_err();
            assert!(err.contains(said), "{text}: {err}");
        }
        assert!(is_command("nt") && is_command("split-pane") && !is_command("-e") && !is_command("htop"));
    }
}
