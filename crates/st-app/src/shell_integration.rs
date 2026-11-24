//! Shell integration: making shells tell the terminal where prompts and command output start,
//! how commands end and which directory they are in (OSC 133 and OSC 7).
//!
//! The scripts are loaded through each shell's own start-up options, so the user's dotfiles
//! are never edited. fish (4.0 and later) and nushell emit the marks by themselves. The Python
//! prompt gets a start-up file that marks its prompts too and shows pictures inline.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use st_pty::Command;

const BASH: &str = include_str!("../shell-integration/bash.sh");
const ZSH_ENV: &str = include_str!("../shell-integration/zsh/.zshenv");
const PYTHON_STARTUP: &str = include_str!("../shell-integration/python/startup.py");
const PYTHON_PLOTS: &str = include_str!("../shell-integration/python/smarterterm_mpl.py");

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
    std::fs::create_dir_all(dir.join("python")).ok()?;
    std::fs::write(dir.join("python").join("startup.py"), PYTHON_STARTUP).ok()?;
    std::fs::write(dir.join("python").join("smarterterm_mpl.py"), PYTHON_PLOTS).ok()?;
    Some(dir)
}

fn dir() -> Option<&'static Path> {
    DIR.get_or_init(install).as_deref()
}

/// Make `command` load the integration script, if it starts a shell we have one for and in a
/// way that leaves room for it. Anything else is returned unchanged.
pub fn apply(command: Command) -> Command {
    let variable = |name: &str| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned());
    match dir() {
        Some(dir) => {
            let mut command = apply_from(command, dir, variable("ZDOTDIR"), variable("PYTHONSTARTUP"));
            // The Python prompt typesets formulas with `stex`; say where ours is.
            if command.env.iter().any(|(key, _)| key == "PYTHONSTARTUP")
                && let Some(stex) = crate::agent::locate_tool("stex", "SMARTERTERM_STEX")
            {
                command.env.push(("SMARTERTERM_STEX".into(), stex.to_string_lossy().into_owned()));
            }
            command
        }
        None => command,
    }
}

/// Whether a program name is the Python interpreter (`python`, `python3`, `python3.12`) or
/// IPython (`ipython`, `ipython3`), which reads `PYTHONSTARTUP` as well.
fn is_python(name: &str) -> bool {
    let name = name.strip_prefix('i').unwrap_or(name);
    name.strip_prefix("python").is_some_and(|version| version.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

/// [`apply`] with the scripts' directory and the user's own `ZDOTDIR` and `PYTHONSTARTUP` given.
fn apply_from(mut command: Command, dir: &Path, zdotdir: Option<String>, pythonstartup: Option<String>) -> Command {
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
        // Python reads PYTHONSTARTUP only when it shows a prompt: with a script, `-c` or `-m`
        // it does not, so only the options that keep it interactive are let through.
        name if is_python(name) && command.args.iter().all(|arg| matches!(arg.as_str(), "-i" | "-q" | "-u" | "-B")) => {
            let python = dir.join("python");
            // The script runs the user's own start-up file first.
            if let Some(original) = pythonstartup {
                command.env.push(("SMARTERTERM_PYTHONSTARTUP".into(), original));
            }
            command.env.push(("SMARTERTERM_PYTHON_DIR".into(), python.to_string_lossy().into_owned()));
            command.env.push(("PYTHONSTARTUP".into(), python.join("startup.py").to_string_lossy().into_owned()));
        }
        _ => {}
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn applied(program: &str, args: &[&str], zdotdir: Option<&str>) -> Command {
        apply_from(Command::new(program).args(args.iter().copied()), Path::new("/run/st/si"), zdotdir.map(String::from), None)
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
        for program in ["fish", "nu", "pythonista", "bpython", "/usr/bin/ssh", "bashful"] {
            let command = applied(program, &[], Some("/z"));
            assert!(command.args.is_empty() && command.env.is_empty(), "{program}");
        }
    }

    #[test]
    fn the_python_prompt_gets_the_start_up_file_and_keeps_the_users() {
        let python = |program: &str, args: &[&str], own: Option<&str>| {
            apply_from(Command::new(program).args(args.iter().copied()), Path::new("/run/st/si"), None, own.map(String::from)).env
        };
        let ours = [
            ("SMARTERTERM_PYTHON_DIR".to_string(), "/run/st/si/python".to_string()),
            ("PYTHONSTARTUP".to_string(), "/run/st/si/python/startup.py".to_string()),
        ];
        assert_eq!(python("python3", &[], None), ours);
        assert_eq!(python("/usr/bin/python3.12", &["-q"], None), ours);
        assert_eq!(python("ipython3", &[], None), ours, "IPython reads the same file");
        let with_own = python("python", &[], Some("/home/u/.pythonrc"));
        assert_eq!(with_own[0], ("SMARTERTERM_PYTHONSTARTUP".to_string(), "/home/u/.pythonrc".to_string()));
        assert_eq!(with_own[1..], ours);
        // A script, a module or a one-liner shows no prompt.
        for args in [&["script.py"][..], &["-m", "http.server"], &["-c", "print(1)"]] {
            assert!(python("python3", args, None).is_empty(), "{args:?}");
        }
    }
}
