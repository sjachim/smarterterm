//! Pseudo-terminal spawning for smarterterm.
//!
//! Starts a program on a new PTY and hands back the two byte streams the rest of the app needs:
//! what the program prints (to feed the emulator) and what it should receive (keyboard input and
//! the emulator's replies to queries).

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// Size of the terminal as the kernel reports it to the program (`TIOCGWINSZ`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtyGeometry {
    pub rows: u16,
    pub cols: u16,
    /// Pixel size of the whole grid; programs use it to scale inline images.
    pub pixel_width: u16,
    pub pixel_height: u16,
}

impl PtyGeometry {
    pub fn new(rows: u16, cols: u16) -> Self {
        Self { rows, cols, pixel_width: 0, pixel_height: 0 }
    }
}

impl From<PtyGeometry> for PtySize {
    fn from(g: PtyGeometry) -> Self {
        PtySize {
            rows: g.rows,
            cols: g.cols,
            pixel_width: g.pixel_width,
            pixel_height: g.pixel_height,
        }
    }
}

/// The program to run in a pane.
#[derive(Debug, Clone)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
    /// Working directory; the app's own when `None`.
    pub cwd: Option<PathBuf>,
    /// Variables set on top of the inherited environment and the terminal's own
    /// (`TERM`, `COLORTERM`, `TERM_PROGRAM`). Later entries win.
    pub env: Vec<(String, String)>,
}

impl Command {
    pub fn new(program: impl Into<String>) -> Self {
        Self { program: program.into(), args: Vec::new(), cwd: None, env: Vec::new() }
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }
}

/// A running program attached to a PTY.
pub struct Pty {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
}

/// A freshly started program with its two byte streams.
pub struct Spawned {
    pub pty: Pty,
    /// What the program prints. Reading fails or returns 0 once the program has exited.
    pub output: Box<dyn Read + Send>,
    /// What the program reads: typed input and the emulator's replies.
    pub input: Box<dyn Write + Send>,
}

/// Start `command` on a new PTY of the given size.
pub fn spawn(command: &Command, geometry: PtyGeometry) -> Result<Spawned> {
    let pair = native_pty_system().openpty(geometry.into()).context("opening a PTY")?;

    let mut builder = CommandBuilder::new(&command.program);
    builder.args(&command.args);
    // When the terminal itself was started with `cargo run`, cargo's and rustup's own variables
    // are in our environment. They are about building smarterterm, not about the user's shell,
    // where they would, for one, override the Rust toolchain of every project.
    for (key, _) in std::env::vars_os() {
        if key.to_str().is_some_and(is_build_tool_variable) {
            builder.env_remove(&key);
        }
    }
    // cargo also puts its build directories and the toolchain's libraries on the library search
    // path. Take those entries out again, and only those.
    if std::env::var_os("CARGO").is_some()
        && let Some(path) = std::env::var_os("LD_LIBRARY_PATH")
    {
        let exe = std::env::current_exe().ok();
        let rustup_home = std::env::var_os("RUSTUP_HOME").map(PathBuf::from);
        match library_path_without_build_dirs(&path, exe.as_deref(), rustup_home.as_deref()) {
            Some(cleaned) => builder.env("LD_LIBRARY_PATH", cleaned),
            None => builder.env_remove("LD_LIBRARY_PATH"),
        }
    }
    builder.env("TERM", "xterm-256color");
    builder.env("COLORTERM", "truecolor");
    builder.env("TERM_PROGRAM", "smarterterm");
    builder.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
    for (key, value) in &command.env {
        builder.env(key, value);
    }
    if let Some(cwd) = &command.cwd {
        builder.cwd(cwd);
    }

    let child = pair
        .slave
        .spawn_command(builder)
        .with_context(|| format!("starting {:?}", command.program))?;
    // Keep only the master side: with the slave closed here, reads end when the program exits.
    drop(pair.slave);

    let output = pair.master.try_clone_reader().context("opening the PTY for reading")?;
    let input = pair.master.take_writer().context("opening the PTY for writing")?;
    Ok(Spawned { pty: Pty { master: pair.master, child }, output, input })
}

/// Variables cargo and rustup set for the programs they run. `CARGO_HOME` and other settings a
/// user makes on purpose are not among them.
fn is_build_tool_variable(key: &str) -> bool {
    matches!(
        key,
        "CARGO"
            | "CARGO_MANIFEST_DIR"
            | "CARGO_MANIFEST_PATH"
            | "CARGO_CRATE_NAME"
            | "CARGO_BIN_NAME"
            | "CARGO_PRIMARY_PACKAGE"
            | "CARGO_SBOM_PATH"
            | "RUST_RECURSION_COUNT"
    ) || key.starts_with("CARGO_PKG_")
        // RUSTUP_TOOLCHAIN and what rustup sets beside it, such as RUSTUP_TOOLCHAIN_SOURCE.
        || key.starts_with("RUSTUP_TOOLCHAIN")
}

/// `LD_LIBRARY_PATH` without the entries cargo adds when it runs a program: directories under
/// the build's `target` directory (found from our own executable, `target/<profile>/<name>`)
/// and under rustup's toolchains. `None` if nothing is left.
fn library_path_without_build_dirs(path: &OsStr, exe: Option<&Path>, rustup_home: Option<&Path>) -> Option<OsString> {
    let target_dir = exe.and_then(|exe| exe.parent()?.parent());
    let toolchains = rustup_home.map(|home| home.join("toolchains"));
    let kept: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|entry| {
            let from_build = target_dir.is_some_and(|dir| entry.starts_with(dir));
            let from_toolchain = toolchains.as_deref().is_some_and(|dir| entry.starts_with(dir));
            !from_build && !from_toolchain
        })
        .collect();
    if kept.is_empty() {
        return None;
    }
    std::env::join_paths(kept).ok()
}

impl Pty {
    /// Tell the program its window changed size (it receives `SIGWINCH`).
    pub fn resize(&self, geometry: PtyGeometry) -> Result<()> {
        self.master.resize(geometry.into()).context("resizing the PTY")
    }

    pub fn process_id(&self) -> Option<u32> {
        self.child.process_id()
    }

    /// Wait for the program to exit and return its exit code.
    pub fn wait(&mut self) -> Result<u32> {
        Ok(self.child.wait().context("waiting for the program")?.exit_code())
    }

    /// The exit code if the program has already exited.
    pub fn try_wait(&mut self) -> Result<Option<u32>> {
        Ok(self.child.try_wait().context("polling the program")?.map(|s| s.exit_code()))
    }

    pub fn kill(&mut self) -> Result<()> {
        self.child.kill().context("killing the program")
    }
}

/// Have `command`'s program inherit only its standard input, output and error.
///
/// A program started with [`std::process::Command`] keeps every file descriptor of ours that
/// lacks the close-on-exec flag, and libraries in a GTK process leave some without it (GVfs's
/// metadata files, PulseAudio's shared memory, pipes). For a program that outlives us, a tmux
/// server or a session host, that holds deleted files open for as long as it runs. Programs on
/// a PTY ([`spawn`]) need none of this: portable-pty closes the rest itself.
///
/// The descriptors are marked close-on-exec rather than closed, so the pipe through which the
/// standard library reports a failed `exec` keeps working.
pub fn inherit_only_stdio(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs in the child between fork and exec and makes only
    // async-signal-safe system calls (close_range, getrlimit, fcntl), allocating nothing.
    unsafe {
        command.pre_exec(|| {
            mark_close_on_exec_from(3);
            Ok(())
        });
    }
}

fn mark_close_on_exec_from(first: libc::c_int) {
    // close_range(2), Linux 5.11 and later.
    let marked = unsafe { libc::syscall(libc::SYS_close_range, first as libc::c_uint, libc::c_uint::MAX, libc::CLOSE_RANGE_CLOEXEC) };
    if marked == 0 {
        return;
    }
    // An older kernel: each descriptor up to the limit, one by one.
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    let last = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == 0 {
        limit.rlim_cur.min(65_536) as libc::c_int
    } else {
        1024
    };
    for fd in first..last {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags >= 0 && flags & libc::FD_CLOEXEC == 0 {
            unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) };
        }
    }
}

#[cfg(test)]
mod tests {

    /// A descriptor of ours without close-on-exec, as a library would leave one.
    fn leaky_descriptor() -> (std::fs::File, i32) {
        use std::os::fd::AsRawFd;
        let file = std::fs::File::open("/dev/null").unwrap();
        let fd = file.as_raw_fd();
        unsafe { libc::fcntl(fd, libc::F_SETFD, 0) };
        (file, fd)
    }

    fn sees(fd: i32, only_stdio: bool) -> String {
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", &format!("[ -e /proc/self/fd/{fd} ] && echo open || echo closed")]);
        if only_stdio {
            inherit_only_stdio(&mut command);
        }
        String::from_utf8(command.output().unwrap().stdout).unwrap().trim().to_string()
    }

    #[test]
    fn a_started_program_gets_only_its_standard_streams() {
        let (_file, fd) = leaky_descriptor();
        assert_eq!(sees(fd, false), "open", "the test needs a descriptor that leaks");
        assert_eq!(sees(fd, true), "closed");
    }

    #[test]
    fn a_program_that_cannot_be_started_is_still_an_error() {
        let mut command = std::process::Command::new("/nonexistent/program");
        inherit_only_stdio(&mut command);
        assert_eq!(command.spawn().unwrap_err().kind(), std::io::ErrorKind::NotFound);
    }
    use super::*;
    use st_core::{Color, Emulator, GridSize};

    fn sh(script: &str) -> Command {
        Command::new("/bin/sh").args(["-c", script])
    }

    /// Run `command` to completion, feeding everything it prints into a fresh emulator.
    fn run(command: &Command, rows: u16, cols: u16, stdin: &[u8]) -> (Emulator, u32) {
        let Spawned { mut pty, mut output, mut input } =
            spawn(command, PtyGeometry::new(rows, cols)).unwrap();
        let mut emulator =
            Emulator::new(GridSize::new(rows.into(), cols.into()), Box::new(std::io::sink()));
        input.write_all(stdin).unwrap();
        let mut buf = [0u8; 4096];
        // On Linux the read fails with EIO once the program has exited and closed the PTY.
        while let Ok(n) = output.read(&mut buf) {
            if n == 0 {
                break;
            }
            emulator.feed(&buf[..n]);
        }
        (emulator, pty.wait().unwrap())
    }

    #[test]
    fn program_output_reaches_the_emulator_in_colour() {
        let (emulator, code) = run(&sh(r"printf '\033[38;2;9;8;7mhi'"), 24, 80, b"");
        assert_eq!(emulator.row_text(0), "hi");
        assert_eq!(emulator.cell(0, 0).unwrap().fg, Color::Rgb(9, 8, 7));
        assert_eq!(code, 0);
    }

    #[test]
    fn program_sees_terminal_environment() {
        let script = r#"printf '%s/%s/%s' "$TERM" "$COLORTERM" "$TERM_PROGRAM""#;
        let (emulator, _) = run(&sh(script), 24, 80, b"");
        assert_eq!(emulator.row_text(0), "xterm-256color/truecolor/smarterterm");
    }

    #[test]
    fn program_sees_window_size() {
        let (emulator, _) = run(&sh("stty size"), 30, 100, b"");
        assert_eq!(emulator.row_text(0), "30 100");
    }

    #[test]
    fn input_round_trip_and_exit_code() {
        let script = r#"read line; printf 'got:%s' "$line"; exit 3"#;
        let (emulator, code) = run(&sh(script), 24, 80, b"ping\n");
        // The kernel echoes what was typed, then the program answers on the next row.
        assert_eq!(emulator.row_text(0), "ping");
        assert_eq!(emulator.row_text(1), "got:ping");
        assert_eq!(code, 3);
    }

    #[test]
    fn extra_environment_and_working_directory() {
        let mut command = sh(r#"printf '%s %s' "$ST_TEST" "$PWD""#);
        command.env.push(("ST_TEST".into(), "yes".into()));
        command.cwd = Some("/tmp".into());
        let (emulator, _) = run(&command, 24, 80, b"");
        assert_eq!(emulator.row_text(0), "yes /tmp");
    }

    #[test]
    fn library_path_loses_only_cargos_entries() {
        let clean = |path: &str| {
            library_path_without_build_dirs(
                OsStr::new(path),
                Some(Path::new("/src/app/target/release/smarterterm")),
                Some(Path::new("/home/u/.rustup")),
            )
        };
        let cargo_added = "/src/app/target/release/build/psm/1a2b/out:/src/app/target/release/deps:/src/app/target/release:\
/home/u/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/lib";
        assert_eq!(clean(cargo_added), None, "nothing of the user's: the variable goes away");
        assert_eq!(
            clean(&format!("{cargo_added}:/opt/cuda/lib64:/usr/local/lib")),
            Some("/opt/cuda/lib64:/usr/local/lib".into()),
        );
        // A directory that merely looks similar is the user's and stays.
        assert_eq!(clean("/src/app/targets/lib:/src/other/target/release"), Some("/src/app/targets/lib:/src/other/target/release".into()));
        assert!(is_build_tool_variable("RUSTUP_TOOLCHAIN_SOURCE") && !is_build_tool_variable("RUSTUP_HOME"));
    }

    #[test]
    fn build_tool_variables_do_not_reach_the_program() {
        // This test runs under cargo, which sets these for us; a user's own CARGO_HOME stays.
        assert!(std::env::var_os("CARGO_PKG_NAME").is_some() && std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let mut command = sh(r#"printf '[%s|%s|%s|%s]' "$CARGO_PKG_NAME" "$CARGO_MANIFEST_DIR" "$RUSTUP_TOOLCHAIN" "$CARGO_HOME""#);
        command.env.push(("CARGO_HOME".into(), "/custom".into()));
        let (emulator, _) = run(&command, 24, 80, b"");
        assert_eq!(emulator.row_text(0), "[|||/custom]");
    }
}
