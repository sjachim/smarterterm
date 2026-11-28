//! The hosts of the user's OpenSSH client configuration (`~/.ssh/config`), which become
//! profiles as they do in Windows Terminal ("SSH - host").
//!
//! Only what smarterterm needs is read: which hosts are named outright, and whether the
//! configuration already says how a host's connection is shared or what it runs, so that
//! nothing the user set is overridden. The file is never written, and `ssh` itself stays the
//! judge of what it means: this reading errs on the side of "the user configured that".

use std::path::{Path, PathBuf};

/// What Windows Terminal calls the generator of these profiles; the name to put in
/// `"disabledProfileSources"` to turn it off.
pub const SSH_SOURCE: &str = "Windows.Terminal.SSH";

/// How deep `Include` is followed (OpenSSH stops at 16).
const MAX_DEPTH: usize = 8;
/// How many included files are read in all: a guard against a wildcard over a large folder.
const MAX_FILES: usize = 64;

/// A host named in the SSH configuration, and what the configuration already decides for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshHost {
    /// The name as written after `Host`, and as given to `ssh`; for a command line written
    /// by hand, its destination as written (`me@box`).
    pub name: String,
    /// The options a command line written by hand gives before the destination, kept for
    /// every pane of the host; none for a host of the configuration.
    pub options: Vec<String>,
    /// The configuration sets `ControlMaster`, `ControlPath` or `ControlPersist` where this
    /// host can be reached by it: connection sharing is then the user's, and left alone.
    pub own_sharing: bool,
    /// The configuration gives a `RemoteCommand` where this host can be reached by it: `ssh`
    /// then refuses a command of ours.
    pub remote_command: bool,
}

/// A stretch of the configuration and whom it applies to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Scope {
    /// Before any `Host` or `Match` line: every host.
    All,
    /// Under `Host` with these patterns.
    Host(Vec<String>),
    /// Under `Match`: its conditions are not evaluated here, so it may be any host.
    Match,
}

impl Scope {
    fn may_apply(&self, host: &str) -> bool {
        match self {
            Scope::All | Scope::Match => true,
            Scope::Host(patterns) => {
                let negated = |p: &&String| p.starts_with('!');
                patterns.iter().filter(|p| !negated(p)).any(|p| wildcard_match(p, host))
                    && !patterns.iter().filter(negated).any(|p| wildcard_match(&p[1..], host))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Section {
    scope: Scope,
    sharing: bool,
    remote_command: bool,
}

/// What was read from an SSH configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SshConfig {
    /// The hosts named outright, in the order they first appear.
    names: Vec<String>,
    sections: Vec<Section>,
}

impl SshConfig {
    /// Read the text of a configuration file. `include` is asked for the texts of the files
    /// an `Include` line names (its argument as written, one call per argument).
    pub fn parse(text: &str, include: &mut dyn FnMut(&str) -> Vec<String>) -> Self {
        let mut config = Self::default();
        let mut files = 0;
        config.read(text, Scope::All, include, 0, &mut files);
        config
    }

    /// Read the user's configuration from `home/.ssh/config`, following `Include`. A file that
    /// is missing or unreadable is an empty one.
    pub fn load(home: &Path) -> Self {
        Self::load_file(&home.join(".ssh"), "config", home)
    }

    /// Read the configuration file `name` in `dir`, where the relative paths of its `Include`
    /// lines start.
    pub fn load_file(dir: &Path, name: &str, home: &Path) -> Self {
        match std::fs::read_to_string(dir.join(name)) {
            Ok(text) => Self::parse(&text, &mut |pattern| included_files(pattern, home, dir)),
            Err(_) => Self::default(),
        }
    }

    /// Also take the settings (not the hosts) of another configuration into account: the
    /// system-wide one, which `ssh` reads after the user's.
    pub fn with_settings_of(mut self, other: SshConfig) -> Self {
        self.sections.extend(other.sections);
        self
    }

    /// The hosts to offer, each with what the configuration decides for it.
    pub fn hosts(&self) -> Vec<SshHost> {
        self.names.iter().map(|name| self.host(name)).collect()
    }

    /// What the configuration decides for a host of this name.
    pub fn host(&self, name: &str) -> SshHost {
        let applying = || self.sections.iter().filter(|section| section.scope.may_apply(name));
        SshHost {
            name: name.to_string(),
            options: Vec::new(),
            own_sharing: applying().any(|section| section.sharing),
            remote_command: applying().any(|section| section.remote_command),
        }
    }

    /// The host a command line written by hand connects to, if all it does is open a shell
    /// there: `ssh`, options that leave it that, and one destination (`ssh -p 2222 me@box`).
    /// Its panes can then share a connection like those of a host of the configuration.
    ///
    /// `None` for anything else, which is then run as written and never repeated: a remote
    /// command, port forwarding, a session without a terminal or a shell, an option this
    /// does not know. With a configuration file of its own (`-F`) nothing is known of what
    /// that file sets, so the host is treated as having its own sharing and command.
    pub fn host_of_command(&self, program: &str, arguments: &[String]) -> Option<SshHost> {
        if Path::new(program).file_name().and_then(|name| name.to_str()) != Some("ssh") {
            return None;
        }
        let written = Written::read(arguments)?;
        let configured = self.host(host_of_destination(&written.destination));
        Some(SshHost {
            name: written.destination,
            options: written.options,
            own_sharing: written.sharing || written.own_file || configured.own_sharing,
            remote_command: written.remote_command || written.own_file || configured.remote_command,
        })
    }

    fn read(&mut self, text: &str, scope: Scope, include: &mut dyn FnMut(&str) -> Vec<String>, depth: usize, files: &mut usize) {
        self.sections.push(Section { scope: scope.clone(), sharing: false, remote_command: false });
        for line in text.lines() {
            let Some((keyword, arguments)) = split_line(line) else { continue };
            match keyword.to_ascii_lowercase().as_str() {
                "host" => {
                    for pattern in &arguments {
                        if is_plain_host(pattern) && !self.names.contains(pattern) {
                            self.names.push(pattern.clone());
                        }
                    }
                    self.sections.push(Section { scope: Scope::Host(arguments), sharing: false, remote_command: false });
                }
                "match" => self.sections.push(Section { scope: Scope::Match, sharing: false, remote_command: false }),
                "controlmaster" | "controlpath" | "controlpersist" => self.current().sharing = true,
                "remotecommand" => {
                    // `RemoteCommand none` is how a later, more specific block is spared one.
                    if !arguments.first().is_some_and(|a| a.eq_ignore_ascii_case("none")) {
                        self.current().remote_command = true;
                    }
                }
                "include" if depth < MAX_DEPTH => {
                    // What an included file says before its first `Host` belongs to the block
                    // the `Include` is in, and that block goes on after it.
                    let outer = self.current().scope.clone();
                    for argument in &arguments {
                        for text in include(argument) {
                            if *files >= MAX_FILES {
                                break;
                            }
                            *files += 1;
                            self.read(&text, outer.clone(), include, depth + 1, files);
                        }
                    }
                    self.sections.push(Section { scope: outer, sharing: false, remote_command: false });
                }
                _ => {}
            }
        }
    }

    fn current(&mut self) -> &mut Section {
        self.sections.last_mut().expect("reading starts by opening a section")
    }
}

/// Options of `ssh` that take no argument and leave the session a shell on the host.
const PLAIN_FLAGS: &str = "46AaCKkMqtvXxYy";
/// Options of `ssh` that take an argument and leave the session a shell on the host.
const PLAIN_VALUED: &str = "BbcEeFIiJlmoPpS";
/// Keywords of `-o` that make the session something else than a shell in a terminal, or that
/// a second pane could not repeat (a forwarded port is already taken).
const OTHER_SESSION_KEYWORDS: [&str; 9] = [
    "localforward",
    "remoteforward",
    "dynamicforward",
    "tunnel",
    "sessiontype",
    "requesttty",
    "forkafterauthentication",
    "stdinnull",
    "permitremoteopen",
];

/// An `ssh` command line that opens a shell on a host, taken apart.
#[derive(Debug, PartialEq, Eq)]
struct Written {
    /// Everything before the destination.
    options: Vec<String>,
    destination: String,
    /// It says itself how the connection is shared (`-M`, `-S`, `-o ControlPath=…`).
    sharing: bool,
    /// It gives a `RemoteCommand`.
    remote_command: bool,
    /// It names a configuration file of its own (`-F`).
    own_file: bool,
}

impl Written {
    /// Read the arguments the way `ssh` does (letters may be run together, `-p2222`, and an
    /// option's argument may be the next word). `None` unless they are options of the two
    /// lists above followed by exactly one destination.
    fn read(arguments: &[String]) -> Option<Self> {
        let (mut sharing, mut remote_command, mut own_file) = (false, false, false);
        let mut at = 0;
        while let Some(letters) = arguments.get(at).and_then(|word| word.strip_prefix('-')) {
            // "-" is no option, and after "--" a word of ours (`-t`) would be the destination.
            if letters.is_empty() || letters.starts_with('-') {
                return None;
            }
            for (index, letter) in letters.char_indices() {
                if PLAIN_FLAGS.contains(letter) {
                    sharing |= letter == 'M';
                    continue;
                }
                if !PLAIN_VALUED.contains(letter) {
                    return None;
                }
                let rest = &letters[index + letter.len_utf8()..];
                let value = if rest.is_empty() {
                    at += 1;
                    arguments.get(at)?.as_str()
                } else {
                    rest
                };
                match letter {
                    'S' => sharing = true,
                    'F' => own_file = true,
                    'o' => {
                        let keyword = value.trim_start().split(|c: char| c == '=' || c.is_whitespace()).next().unwrap_or_default().to_ascii_lowercase();
                        match keyword.as_str() {
                            "controlmaster" | "controlpath" | "controlpersist" => sharing = true,
                            "remotecommand" => remote_command = true,
                            other if OTHER_SESSION_KEYWORDS.contains(&other) => return None,
                            _ => {}
                        }
                    }
                    _ => {}
                }
                break;
            }
            at += 1;
        }
        let destination = arguments.get(at).filter(|word| is_plain_host(word))?;
        // Anything after the destination is a command, or more options: not ours to repeat.
        (at + 1 == arguments.len()).then(|| Written {
            options: arguments[..at].to_vec(),
            destination: destination.clone(),
            sharing,
            remote_command,
            own_file,
        })
    }
}

/// The host of a destination as `ssh` takes one: `host`, `user@host` or
/// `ssh://[user@]host[:port]`. It is what the `Host` lines of the configuration are matched
/// against.
fn host_of_destination(destination: &str) -> &str {
    match destination.strip_prefix("ssh://") {
        Some(uri) => {
            let authority = uri.split('/').next().unwrap_or_default();
            let host = authority.rsplit('@').next().unwrap_or_default();
            match host.strip_prefix('[').and_then(|v6| v6.split_once(']')) {
                Some((v6, _)) => v6,
                None => host.split(':').next().unwrap_or_default(),
            }
        }
        None => destination.rsplit('@').next().unwrap_or_default(),
    }
}

/// A `Host` pattern that names one host: no wildcard, not a negation, and nothing `ssh` could
/// take for an option or that a tab could not be named by.
fn is_plain_host(pattern: &str) -> bool {
    !pattern.is_empty()
        && !pattern.starts_with(['-', '!'])
        && !pattern.chars().any(|c| matches!(c, '*' | '?') || c.is_whitespace() || c.is_control())
}

/// One line as its keyword and arguments; `None` for a blank line or a comment. The keyword
/// ends at blanks or an `=`; arguments are separated by blanks and may be quoted; an argument
/// that starts with `#` starts a comment.
fn split_line(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(line.len());
    let (keyword, rest) = line.split_at(end);
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest);

    let mut arguments = Vec::new();
    let mut chars = rest.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let Some(&first) = chars.peek() else { break };
        if first == '#' {
            break;
        }
        let mut argument = String::new();
        let mut quote = None;
        for c in chars.by_ref() {
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => argument.push(c),
                None if c == '"' || c == '\'' => quote = Some(c),
                None if c.is_whitespace() => break,
                None => argument.push(c),
            }
        }
        arguments.push(argument);
    }
    Some((keyword.to_string(), arguments))
}

/// Whether `text` matches a pattern in which `*` stands for any run of characters and `?` for
/// one, as in `Host` lines and `Include` file names. Letter case is not told apart: `ssh`
/// lower-cases the host it is given, and a match too many only makes us more careful.
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let text: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    // The usual two-pointer walk: on a mismatch go back to the last `*` and let it take one more.
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) && pattern[p] != '*' {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, t));
            p += 1;
        } else if let Some((star_p, star_t)) = star {
            p = star_p + 1;
            t = star_t + 1;
            star = Some((star_p, star_t + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// The texts of the files an `Include` argument names: `~` is the home directory, a relative
/// path starts at `~/.ssh`, and the file name (only the last part of the path) may hold `*`
/// and `?`. Files are read in alphabetical order, as `ssh` does.
fn included_files(argument: &str, home: &Path, ssh_dir: &Path) -> Vec<String> {
    let path = match argument.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if Path::new(argument).is_absolute() => PathBuf::from(argument),
        None => ssh_dir.join(argument),
    };
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else { return Vec::new() };
    if !name.contains(['*', '?']) {
        return std::fs::read_to_string(&path).into_iter().collect();
    }
    let Some(dir) = path.parent() else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut matching: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        // As a shell's wildcard, `*` does not take files whose names start with a dot.
        .filter(|file| {
            file.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| (!n.starts_with('.') || name.starts_with('.')) && wildcard_match(name, n))
        })
        .collect();
    matching.sort();
    matching.into_iter().filter_map(|file| std::fs::read_to_string(file).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> SshConfig {
        SshConfig::parse(text, &mut |_| Vec::new())
    }

    fn names(config: &SshConfig) -> Vec<String> {
        config.hosts().into_iter().map(|host| host.name).collect()
    }

    #[test]
    fn hosts_named_outright_are_found() {
        let config = parse(
            "# my machines\n\
             Host build\n    HostName build.example.org\n    User me\n\
             host=pi   nas  # two on one line, and a comment\n\
             Host *.example.org !bastion.example.org\n    ForwardAgent no\n\
             Host web? -oops !not \"quoted name\" 'db'\n\
             Match host laptop\n    Port 2222\n\
             Host build\n    Port 22\n\
             Host *\n    ServerAliveInterval 30\n",
        );
        // Wildcards, negations, a name `ssh` would read as an option and one with a blank in
        // it are left out; a host named twice is offered once.
        assert_eq!(names(&config), ["build", "pi", "nas", "db"]);
        assert!(config.hosts().iter().all(|host| !host.own_sharing && !host.remote_command));
    }

    #[test]
    fn an_empty_or_odd_file_gives_no_hosts() {
        assert_eq!(names(&parse("")), Vec::<String>::new());
        assert_eq!(names(&parse("Host\n=\nHost *\n\tUser x\n   # Host commented\n")), Vec::<String>::new());
    }

    #[test]
    fn the_users_own_connection_sharing_is_noticed_where_it_applies() {
        let config = parse(
            "Host alone\n    ControlPath ~/.ssh/cm-%C\n\
             Host plain\n    User me\n\
             Host *.corp jump\n    controlmaster auto\n\
             Host a.corp b.corp jump other\n    Port 22\n\
             Host !b.lab *.lab\n    ControlPersist=10m\n\
             Host a.lab b.lab\n",
        );
        let sharing = |name: &str| config.host(name).own_sharing;
        assert!(sharing("alone"));
        assert!(!sharing("plain") && !sharing("other"));
        assert!(sharing("a.corp") && sharing("b.corp") && sharing("jump") && sharing("A.CORP"));
        assert!(sharing("a.lab") && !sharing("b.lab"), "a negated pattern takes a host out of its block");
    }

    #[test]
    fn sharing_set_for_everyone_or_under_match_counts_for_every_host() {
        let before_any_host = parse("ControlMaster auto\nHost a\n");
        assert!(before_any_host.host("a").own_sharing);
        let star = parse("Host a\nHost *\n  ControlPath /tmp/%C\n");
        assert!(star.host("a").own_sharing);
        // What a Match block asks is not worked out here, so it may be about this host.
        let matched = parse("Host a\nMatch exec \"test -f /x\"\n  ControlPath /tmp/%C\n");
        assert!(matched.host("a").own_sharing);
        let system = parse("Host a\n").with_settings_of(parse("Host *\n    ControlMaster auto\nHost fromsystem\n"));
        assert!(system.host("a").own_sharing);
        assert_eq!(names(&system), ["a"], "the system file adds settings, not hosts");
    }

    #[test]
    fn a_remote_command_is_noticed() {
        let config = parse("Host mux\n  RemoteCommand tmux new -A -s main\n  RequestTTY yes\nHost plain\n  RemoteCommand none\n");
        assert!(config.host("mux").remote_command);
        assert!(!config.host("plain").remote_command);
    }

    #[test]
    fn included_files_are_read_where_they_are_included() {
        let mut asked = Vec::new();
        let config = SshConfig::parse(
            "Include work.conf \"conf.d/*\"\nHost last\nHost scoped\n    Include scoped.conf\n    User me\nHost after\n",
            &mut |pattern| {
                asked.push(pattern.to_string());
                match pattern {
                    "work.conf" => vec!["Host work1 work2\n    Include deeper.conf\n".into()],
                    "deeper.conf" => vec!["ControlMaster auto\nHost deep\n".into()],
                    "conf.d/*" => vec!["Host one\n".into(), "Host two\n".into()],
                    // Before its first Host line, an included file speaks for the block it is in.
                    "scoped.conf" => vec!["ControlPath /tmp/%C\n".into()],
                    _ => Vec::new(),
                }
            },
        );
        assert_eq!(asked, ["work.conf", "deeper.conf", "conf.d/*", "scoped.conf"]);
        assert_eq!(names(&config), ["work1", "work2", "deep", "one", "two", "last", "scoped", "after"]);
        let sharing = |name: &str| config.host(name).own_sharing;
        assert!(sharing("work1") && sharing("work2") && sharing("scoped"));
        assert!(!sharing("deep") && !sharing("one") && !sharing("last") && !sharing("after"));
    }

    #[test]
    fn a_file_that_includes_itself_ends() {
        let mut calls = 0;
        let config = SshConfig::parse("Include self\nHost a\n", &mut |_| {
            calls += 1;
            vec!["Include self\nHost b\n".into()]
        });
        assert_eq!(calls, MAX_DEPTH);
        assert_eq!(names(&config), ["b", "a"]);
    }

    #[test]
    fn wildcards_match_as_in_a_host_line() {
        for (pattern, text) in [("*", ""), ("*", "abc"), ("a*c", "abbbc"), ("a?c", "abc"), ("*.example.org", "x.example.org"), ("a*b*c", "a-b-b-c"), ("Web", "web")] {
            assert!(wildcard_match(pattern, text), "{pattern} {text}");
        }
        for (pattern, text) in [("a?c", "ac"), ("a*c", "abd"), ("abc", "abcd"), ("", "a"), ("*.org", "org")] {
            assert!(!wildcard_match(pattern, text), "{pattern} {text}");
        }
    }

    #[test]
    fn include_reads_files_from_a_folder_of_the_tests_own() {
        // A scratch home, never the real one.
        let home = std::env::temp_dir().join(format!("st-settings-ssh-{}", std::process::id()));
        let dir = home.join(".ssh");
        std::fs::create_dir_all(dir.join("conf.d")).unwrap();
        std::fs::create_dir_all(home.join("elsewhere")).unwrap();
        std::fs::write(dir.join("config"), "Include conf.d/*.conf ~/elsewhere/hosts missing/*\nHost main\n").unwrap();
        std::fs::write(dir.join("conf.d/20-b.conf"), "Host b\n").unwrap();
        std::fs::write(dir.join("conf.d/10-a.conf"), "Host a\n    ControlMaster auto\n").unwrap();
        std::fs::write(dir.join("conf.d/.hidden.conf"), "Host hidden\n").unwrap();
        std::fs::write(dir.join("conf.d/notes.txt"), "Host notes\n").unwrap();
        std::fs::write(home.join("elsewhere/hosts"), "Host far\n").unwrap();
        let config = SshConfig::load(&home);
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(names(&config), ["a", "b", "far", "main"]);
        assert!(config.host("a").own_sharing && !config.host("b").own_sharing);
        assert_eq!(SshConfig::load(&home), SshConfig::default(), "no file, no hosts");
    }

    #[test]
    fn a_system_wide_file_is_read_with_the_files_it_includes() {
        // A stand-in for /etc/ssh in a scratch folder.
        let etc = std::env::temp_dir().join(format!("st-settings-ssh-etc-{}", std::process::id()));
        std::fs::create_dir_all(etc.join("ssh_config.d")).unwrap();
        std::fs::write(etc.join("ssh_config"), format!("Include {}/ssh_config.d/*.conf\nHost *\n    SendEnv LANG\n", etc.display())).unwrap();
        std::fs::write(etc.join("ssh_config.d/sharing.conf"), "Host *.corp\n    ControlMaster auto\n").unwrap();
        let system = SshConfig::load_file(&etc, "ssh_config", Path::new("/nonexistent"));
        std::fs::remove_dir_all(&etc).unwrap();
        let config = parse("Host a.corp b.lab\n").with_settings_of(system);
        assert!(config.host("a.corp").own_sharing && !config.host("b.lab").own_sharing);
        assert_eq!(names(&config), ["a.corp", "b.lab"]);
    }
    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn a_command_line_that_only_opens_a_shell_on_a_host_is_a_host() {
        let config = SshConfig::parse("Host shared\n    ControlPath ~/.ssh/cm-%C\nHost mux\n    RemoteCommand tmux new -A\n", &mut |_| Vec::new());
        let host = |line: &str| config.host_of_command("ssh", &words(line));
        let plain = host("-p 2222 -i ~/.ssh/box me@box").unwrap();
        assert_eq!((plain.name.as_str(), plain.options.join(" ")), ("me@box", "-p 2222 -i ~/.ssh/box".into()));
        assert!(!plain.own_sharing && !plain.remote_command);
        // Letters run together, an argument stuck to its letter, a jump host, an option by name.
        assert_eq!(host("-4Cp2222 box").unwrap().options, ["-4Cp2222"]);
        assert_eq!(host("-tt -J gate -o ServerAliveInterval=30 box").unwrap().options.len(), 5);
        assert_eq!(host("box").unwrap().options, Vec::<String>::new());
        // By its full path too, but no other program, however it is named.
        assert!(config.host_of_command("/usr/bin/ssh", &words("box")).is_some());
        for other in ["mosh", "autossh", "ssh-add", "/opt/ssh/sshpass", ""] {
            assert_eq!(config.host_of_command(other, &words("box")), None, "{other}");
        }

        // What the configuration says of the host is found behind a user name and in an address.
        assert!(host("me@shared").unwrap().own_sharing);
        assert!(host("ssh://me@shared:2222").unwrap().own_sharing);
        assert!(host("mux").unwrap().remote_command && !host("mux").unwrap().own_sharing);
        // And what the command line says itself.
        for own in ["-M box", "-S ~/.ssh/s box", "-o ControlPath=none box", "-oControlMaster=auto box", "-o ControlPersist=5 box"] {
            assert!(host(own).unwrap().own_sharing, "{own}");
        }
        let said = config.host_of_command("ssh", &["-o".into(), "RemoteCommand tmux new -A".into(), "box".into()]).unwrap();
        assert!(said.remote_command && !said.own_sharing);
        // A configuration file of its own: unknown, so nothing of ours is added.
        let own_file = host("-F ~/work.conf box").unwrap();
        assert!(own_file.own_sharing && own_file.remote_command);
    }

    #[test]
    fn other_ssh_command_lines_are_left_as_written() {
        let config = SshConfig::default();
        for other in [
            "",                                // nowhere to go
            "-p 2222",                         // an option and no destination
            "-p",                              // an option without its argument
            "box uptime",                      // a command to run there
            "-t box tmux new -A",              // the same, in a terminal
            "box -p 2222",                     // options after the destination
            "-N -L 8080:localhost:80 box",     // forwarding only
            "-L 8080:localhost:80 box",        // a port a second pane could not take
            "-D 1080 box",
            "-R 9000:localhost:9000 box",
            "-o LocalForward=8080 localhost:80 box",
            "-oRequestTTY=no box",
            "-T box",                          // no terminal
            "-f box",                          // goes to the background
            "-W gate:22 box",                  // a pipe, not a shell
            "-s box",                          // a subsystem
            "-O check box",                    // a word to a running connection
            "-G box",                          // prints the configuration
            "-V",
            "-- box",                          // an end of options before our own
            "- box",
            "-Z box",                          // an option that does not exist
            "*.example.org",
        ] {
            assert_eq!(config.host_of_command("ssh", &words(other)), None, "{other:?}");
        }
    }

    #[test]
    fn the_host_of_a_destination() {
        for (destination, host) in [
            ("box", "box"),
            ("me@box", "box"),
            ("ssh://box", "box"),
            ("ssh://me@box:2222", "box"),
            ("ssh://me@[fe80::1]:2222", "fe80::1"),
            ("ssh://box/", "box"),
        ] {
            assert_eq!(host_of_destination(destination), host, "{destination}");
        }
    }

}
