//! Profiles that are SSH hosts: every pane and tab of a host shares one connection, through
//! OpenSSH's own connection sharing, so a split or a new tab on a host opens at once and asks
//! for no second login.
//!
//! The first `ssh` to a host becomes the master (`ControlMaster=auto`), listening on a socket
//! in a directory of ours that only the user can enter; the others find the socket and open a
//! session over the connection that is already there. With `ControlPersist` the master is a
//! process of its own in the background, so closing the first pane does not take the others
//! with it, and it ends by itself a little after the last session has.
//!
//! A host whose configuration already says how its connection is shared is left exactly as
//! the user set it up: options on the command line would override the file.

use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use st_settings::SshHost;

/// Seconds the shared connection stays open after its last session has ended: long enough to
/// close a tab and open another without logging in again, short enough that a connection is
/// not left behind.
const PERSIST_SECONDS: u32 = 30;

/// The longest directory a control socket fits in: a Unix socket path holds 107 bytes, and
/// `ssh` appends to the directory a slash, the 40 characters of `%C` and, while the master
/// starts, a dot and 16 more.
const MAX_DIR_LEN: usize = 107 - (1 + 40 + 1 + 16);

/// The directory for control sockets, `$XDG_RUNTIME_DIR/smarterterm/ssh`, made if need be.
/// `None` if there is no such place that is ours alone: connections are then not shared.
fn control_dir() -> Option<PathBuf> {
    let dir = st_proto::socket_dir()?.join("ssh");
    (fits_an_option(&dir) && make_private(&dir)).then_some(dir)
}

/// Whether a directory can be named in an `ssh` option as it is: absolute, of characters that
/// `ssh` neither splits at nor expands, and short enough to leave room for the socket's name.
fn fits_an_option(dir: &Path) -> bool {
    let text = dir.to_string_lossy();
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+' | ',' | ':' | '@');
    dir.is_absolute() && text.len() <= MAX_DIR_LEN && text.chars().all(plain)
}

/// Make `dir` a directory only this user can enter (mode 0700), and say whether it now is
/// one: ours, a real directory, private.
fn make_private(dir: &Path) -> bool {
    if std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).is_err() {
        return false;
    }
    // Not through a link, and not somebody else's: a socket there would be theirs to answer.
    let Ok(meta) = std::fs::symlink_metadata(dir) else { return false };
    // SAFETY: getuid has no failure mode and touches no memory.
    if !meta.is_dir() || meta.uid() != unsafe { libc::getuid() } {
        return false;
    }
    if meta.mode() & 0o777 != 0o700 && std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).is_err() {
        return false;
    }
    true
}

/// The options that make `ssh` share one connection per host through a socket in `dir`.
fn sharing_options(dir: &Path) -> Vec<String> {
    vec![
        "-o".into(),
        "ControlMaster=auto".into(),
        "-o".into(),
        // %C is ssh's own hash of the local host, the remote host, the port and the user.
        format!("ControlPath={}/%C", dir.display()),
        "-o".into(),
        format!("ControlPersist={PERSIST_SECONDS}"),
    ]
}

/// The command that puts a login shell in `dir` on the host, for the host's own shell to
/// run; `None` for a folder that cannot be named the same way in every shell.
///
/// The folder goes between single quotes, which bash, zsh, sh, fish and csh all read as the
/// characters themselves, as long as it holds none of the few characters some of them still
/// act on there (a quote, a backslash, an exclamation mark, a line break). The rest is kept
/// to what those shells have in common (no redirection: csh has no `2>`), so a folder that
/// has gone since is said so by the shell there, which then starts in the home directory.
fn remote_shell_in(dir: &Path) -> Option<String> {
    let dir = dir.to_str()?;
    let safe = dir.starts_with('/') && !dir.chars().any(|c| matches!(c, '\'' | '\\' | '!') || c.is_control());
    safe.then(|| format!("cd '{dir}'; exec \"$SHELL\" -l"))
}

/// The arguments for `ssh` to open a pane on `host`: the connection shared with the host's
/// other panes unless the user's configuration has its own way, and in `remote_dir` there if
/// that can be asked for.
pub fn arguments(host: &SshHost, remote_dir: Option<&Path>) -> Vec<String> {
    let control_dir = if host.own_sharing { None } else { control_dir() };
    arguments_with(host, remote_dir, control_dir.as_deref())
}

/// The arguments for `ssh` to run `command` in a terminal on `host`, over the connection the
/// host's panes share. `None` for a host whose configuration gives it a `RemoteCommand`:
/// `ssh` refuses a second command. `more` are options of ours for this one connection; they
/// come after the user's own, which `ssh` then prefers.
pub fn arguments_running(host: &SshHost, command: &str, more: &[&str]) -> Option<Vec<String>> {
    let control_dir = if host.own_sharing { None } else { control_dir() };
    if host.remote_command {
        return None;
    }
    let with_more = SshHost { options: host.options.iter().cloned().chain(more.iter().map(|option| option.to_string())).collect(), ..host.clone() };
    Some(assemble(&with_more, Some(command.into()), control_dir.as_deref()))
}

/// The arguments for `ssh` to run `command` on `host` for a program to talk to: no terminal
/// there (its bytes pass as they are) and no questions asked here, where nobody could answer
/// them. Over the connection the host's panes share; `more` as for [`arguments_running`].
pub fn arguments_piped(host: &SshHost, command: &str, more: &[&str]) -> Option<Vec<String>> {
    // (Nor is a host that does not answer waited for longer than a person would.)
    let quiet = ["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10"];
    let mut arguments = arguments_running(host, command, &[more, &quiet[..]].concat())?;
    // `-t` is for a command a person looks at.
    let at = arguments.iter().rposition(|argument| argument == "-t")?;
    arguments.remove(at);
    Some(arguments)
}

/// Where `ssh` would connect for `host`, as `ssh -G` tells it: the name or address and the
/// port. `None` when it goes through another host or a command of the user's (a proxy), or
/// cannot be told: there is then no address to try from here.
pub fn address(program: &str, host: &SshHost) -> Option<(String, u16)> {
    let output = std::process::Command::new(program).arg("-G").args(&host.options).arg(&host.name).stdin(std::process::Stdio::null()).output().ok()?;
    if !output.status.success() {
        return None;
    }
    address_in(&String::from_utf8_lossy(&output.stdout))
}

fn address_in(configuration: &str) -> Option<(String, u16)> {
    let value = |key: &str| configuration.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(' ')).map(str::trim);
    let set = |key: &str| value(key).is_some_and(|value| !value.is_empty() && !value.eq_ignore_ascii_case("none"));
    if set("proxyjump") || set("proxycommand") {
        return None;
    }
    Some((value("hostname").filter(|name| !name.is_empty())?.to_string(), value("port")?.parse().ok()?))
}

fn arguments_with(host: &SshHost, remote_dir: Option<&Path>, control_dir: Option<&Path>) -> Vec<String> {
    // A host with a RemoteCommand of its own takes no command from us.
    let command = remote_dir.filter(|_| !host.remote_command).and_then(remote_shell_in);
    assemble(host, command, control_dir)
}

/// `ssh`'s arguments in their order: sharing, the user's own options, the host, the command.
fn assemble(host: &SshHost, command: Option<String>, control_dir: Option<&Path>) -> Vec<String> {
    let mut arguments = control_dir.map(sharing_options).unwrap_or_default();
    // What a command line written by hand asks for (a port, a key) holds for every pane.
    arguments.extend(host.options.iter().cloned());
    if command.is_some() {
        // A command would otherwise run without a terminal.
        arguments.push("-t".into());
    }
    arguments.push(host.name.clone());
    arguments.extend(command);
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str) -> SshHost {
        SshHost { name: name.into(), options: Vec::new(), own_sharing: false, remote_command: false }
    }

    #[test]
    fn panes_of_a_host_share_a_connection() {
        let dir = Path::new("/run/user/1000/smarterterm/ssh");
        assert_eq!(
            arguments_with(&host("build"), None, Some(dir)),
            ["-o", "ControlMaster=auto", "-o", "ControlPath=/run/user/1000/smarterterm/ssh/%C", "-o", "ControlPersist=30", "build"]
        );
        // Without a private directory, or with sharing the user set up, it is plain `ssh HOST`.
        assert_eq!(arguments_with(&host("build"), None, None), ["build"]);
        // A command line written by hand keeps its options, in every pane of the host.
        let hand = SshHost { options: vec!["-p".into(), "2222".into()], ..host("me@box") };
        assert_eq!(arguments_with(&hand, None, Some(dir))[6..], ["-p", "2222", "me@box"]);
        assert_eq!(arguments_with(&hand, Some(Path::new("/srv")), None), ["-p", "2222", "-t", "me@box", "cd '/srv'; exec \"$SHELL\" -l"]);
    }

    #[test]
    fn a_new_pane_starts_in_the_folder_the_remote_shell_reported() {
        let args = arguments_with(&host("build"), Some(Path::new("/srv/my data")), None);
        assert_eq!(args, ["-t", "build", "cd '/srv/my data'; exec \"$SHELL\" -l"]);
        let shared = arguments_with(&host("build"), Some(Path::new("/srv")), Some(Path::new("/run/x")));
        assert_eq!(shared[6..], ["-t", "build", "cd '/srv'; exec \"$SHELL\" -l"]);
        // Folders that not every shell reads the same way between quotes: left at home.
        for odd in ["/srv/it's", "/srv/a\\b", "/srv/wow!", "/srv/two\nlines", "relative/path", ""] {
            assert_eq!(arguments_with(&host("build"), Some(Path::new(odd)), None), ["build"], "{odd:?}");
        }
        use std::os::unix::ffi::OsStrExt;
        let not_text = Path::new(std::ffi::OsStr::from_bytes(b"/srv/\xff"));
        assert_eq!(arguments_with(&host("build"), Some(not_text), None), ["build"]);
        // The host's own RemoteCommand and a command of ours cannot both be given.
        let mux = SshHost { remote_command: true, ..host("mux") };
        assert_eq!(arguments_with(&mux, Some(Path::new("/srv")), None), ["mux"]);
    }

    #[test]
    fn a_command_on_a_host_runs_in_a_terminal_over_the_shared_connection() {
        let hand = SshHost { options: vec!["-p".into(), "2222".into()], ..host("me@box") };
        let dir = Path::new("/run/x");
        assert_eq!(assemble(&hand, Some("tmux -CC new -A -s work".into()), Some(dir))[6..], ["-p", "2222", "-t", "me@box", "tmux -CC new -A -s work"]);
        // Where the configuration already runs a command there, ours cannot be given.
        let mux = SshHost { remote_command: true, ..host("mux") };
        assert_eq!(arguments_running(&mux, "tmux -CC new", &[]), None);
        let own = SshHost { own_sharing: true, ..host("own") };
        assert_eq!(arguments_running(&own, "tmux -CC new", &[]).unwrap(), ["-t", "own", "tmux -CC new"]);
        // For a program to talk to, there is no terminal and nothing is asked.
        assert_eq!(arguments_piped(&own, "helper list", &[]).unwrap(), ["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "own", "helper list"]);
        // Options of ours for the one connection come after the user's own.
        let ported = SshHost { options: vec!["-p".into(), "2222".into()], ..own.clone() };
        assert_eq!(
            arguments_running(&ported, "tmux -CC new", &["-o", "ServerAliveInterval=15"]).unwrap(),
            ["-p", "2222", "-o", "ServerAliveInterval=15", "-t", "own", "tmux -CC new"]
        );
    }

    #[test]
    fn where_ssh_would_connect_is_read_from_its_own_account() {
        assert_eq!(address_in("user me\nhostname 192.168.1.7\nport 2222\nproxyjump none\n"), Some(("192.168.1.7".into(), 2222)));
        assert_eq!(address_in("hostname box.local\nport 22\n"), Some(("box.local".into(), 22)));
        // Through another host or a command, there is nothing to reach from here.
        assert_eq!(address_in("hostname inner\nport 22\nproxyjump gate\n"), None);
        assert_eq!(address_in("hostname inner\nport 22\nproxycommand nc %h %p\n"), None);
        assert_eq!(address_in("port 22\n"), None);
    }

    #[test]
    fn the_socket_directory_is_private() {
        let base = std::env::temp_dir().join(format!("st-ssh-{}", std::process::id()));
        let dir = base.join("ssh");
        assert!(make_private(&dir));
        assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        // One that was left open to others is closed again.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(make_private(&dir));
        assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        // A link is not followed to wherever it leads, and a file is not a directory.
        let link = base.join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(!make_private(&link));
        std::fs::write(base.join("file"), "").unwrap();
        assert!(!make_private(&base.join("file")));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn only_a_directory_ssh_can_be_given_is_used() {
        assert!(fits_an_option(Path::new("/run/user/1000/smarterterm/ssh")));
        assert!(fits_an_option(Path::new("/tmp/st-smoke.Ab12Cd/run/smarterterm/ssh")));
        // Names that would need quoting or that `ssh` would expand, and one that leaves no
        // room for the socket's name.
        for odd in ["/run/with space/ssh", "/run/per%cent/ssh", "/run/~user/ssh", "/run/a\"b/ssh", "relative/ssh"] {
            assert!(!fits_an_option(Path::new(odd)), "{odd}");
        }
        assert!(fits_an_option(Path::new(&format!("/{}", "x".repeat(MAX_DIR_LEN - 1)))));
        assert!(!fits_an_option(Path::new(&format!("/{}", "x".repeat(MAX_DIR_LEN)))));
    }
}
