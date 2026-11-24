//! Shell integration: making shells tell the terminal where prompts and command output start,
//! how commands end and which directory they are in (OSC 133 and OSC 7).
//!
//! The scripts are loaded through each shell's own start-up options, so the user's dotfiles
//! are never edited. fish (4.0 and later) and nushell emit the marks by themselves.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use st_pty::Command;

const BASH: &str = include_str!("../shell-integration/bash.sh");
const ZSH_ENV: &str = include_str!("../shell-integration/zsh/.zshenv");

/// Where the scripts were written for this run; `None` if they could not be.
static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Write the scripts where shells can read them: the per-user runtime directory, else the cache.
fn install() -> Option<PathBuf> {
    let base = st_proto::socket_dir().or_else(|| {
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
        Some(cache.join("smarterterm"))
    })?;
    let dir = base.join("shell-integration");
    std::fs::create_dir_all(dir.join("zsh")).ok()?;
    std::fs::write(dir.join("bash.sh"), BASH).ok()?;
    std::fs::write(dir.join("zsh").join(".zshenv"), ZSH_ENV).ok()?;
    Some(dir)
}

fn dir() -> Option<&'static Path> {
    DIR.get_or_init(install).as_deref()
}

/// Make `command` load the integration script, if it starts a shell we have one for and in a
/// way that leaves room for it. Anything else is returned unchanged.
pub fn apply(command: Command) -> Command {
    match dir() {
        Some(dir) => apply_from(command, dir, std::env::var_os("ZDOTDIR").map(|v| v.to_string_lossy().into_owned())),
        None => command,
    }
}

/// [`apply`] with the scripts' directory and the user's own `ZDOTDIR` given.
fn apply_from(mut command: Command, dir: &Path, zdotdir: Option<String>) -> Command {
    let shell = Path::new(&command.program).file_name().and_then(|name| name.to_str()).unwrap_or("");
    match shell {
        // Only a plain interactive bash reads an rc file: a login shell reads the profile
        // instead, and with a script or `-c` there is no prompt to mark.
        "bash" if command.args.iter().all(|arg| arg == "-i") => {
            let script = dir.join("bash.sh").to_string_lossy().into_owned();
            command.args.splice(0..0, ["--rcfile".to_string(), script]);
        }
        // zsh reads .zshenv from ZDOTDIR whatever its options, unless told to read nothing.
        "zsh" if !command.args.iter().any(|arg| matches!(arg.as_str(), "-f" | "--no-rcs" | "-c")) => {
            // The script puts the user's own ZDOTDIR back before reading their files.
            if let Some(original) = zdotdir {
                command.env.push(("SMARTERTERM_ZDOTDIR".into(), original));
            }
            command.env.push(("ZDOTDIR".into(), dir.join("zsh").to_string_lossy().into_owned()));
        }
        _ => {}
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn applied(program: &str, args: &[&str], zdotdir: Option<&str>) -> Command {
        apply_from(Command::new(program).args(args.iter().copied()), Path::new("/run/st/si"), zdotdir.map(String::from))
    }

    #[test]
    fn plain_bash_gets_the_rc_file() {
        assert_eq!(applied("/usr/bin/bash", &[], None).args, ["--rcfile", "/run/st/si/bash.sh"]);
        assert_eq!(applied("bash", &["-i"], None).args, ["--rcfile", "/run/st/si/bash.sh", "-i"]);
    }

    #[test]
    fn bash_that_would_not_read_an_rc_file_is_left_alone() {
        for args in [&["-l"][..], &["--login"], &["-c", "make"], &["script.sh"], &["--norc"], &["--rcfile", "mine"]] {
            let command = applied("bash", args, None);
            assert_eq!(command.args, args, "{args:?}");
            assert!(command.env.is_empty());
        }
    }

    #[test]
    fn zsh_is_pointed_at_our_directory_and_told_the_users() {
        let command = applied("/bin/zsh", &["-l"], Some("/home/u/.zsh"));
        assert_eq!(command.args, ["-l"], "zsh reads .zshenv as a login shell too");
        assert_eq!(
            command.env,
            [("SMARTERTERM_ZDOTDIR".to_string(), "/home/u/.zsh".to_string()), ("ZDOTDIR".to_string(), "/run/st/si/zsh".to_string())]
        );
        assert_eq!(applied("zsh", &[], None).env, [("ZDOTDIR".to_string(), "/run/st/si/zsh".to_string())]);
        assert!(applied("zsh", &["-f"], None).env.is_empty());
        assert!(applied("zsh", &["-c", "ls"], None).env.is_empty());
    }

    #[test]
    fn other_programs_are_untouched() {
        for program in ["fish", "nu", "python3", "/usr/bin/ssh", "bashful"] {
            let command = applied(program, &[], Some("/z"));
            assert!(command.args.is_empty() && command.env.is_empty(), "{program}");
        }
    }
}
