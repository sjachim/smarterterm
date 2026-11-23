//! Pseudo-terminal spawning for smarterterm.
//!
//! Starts a program on a new PTY and hands back the two byte streams the rest of the app needs:
//! what the program prints (to feed the emulator) and what it should receive (keyboard input and
//! the emulator's replies to queries).

use std::io::{Read, Write};
use std::path::PathBuf;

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

#[cfg(test)]
mod tests {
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
}
