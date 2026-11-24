//! A tmux control-mode client started by a terminal's program: `tmux -CC` typed at the prompt,
//! also at the end of `ssh -t`. Its output goes to whoever shows the session (see
//! [`TerminalView::connect_control_mode`](crate::TerminalView::connect_control_mode)) instead of
//! the screen, and the keyboard stops reaching it: on its input, keystrokes would be read as
//! tmux commands.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// The two ends of a control-mode client, for a protocol client such as `st_tmux::Session`.
pub struct ControlClient {
    /// What tmux prints, without the opening and closing sequences.
    pub output: Box<dyn Read + Send>,
    /// tmux's input: the program's terminal, written to directly.
    pub input: Box<dyn Write + Send>,
}

/// What happens to a terminal's program as a control-mode client.
pub enum ControlEvent {
    /// A client has started.
    Started(ControlClient),
    /// The user pressed Escape in the terminal while the client runs: the usual way to leave.
    Escape,
    /// The client has exited; the terminal shows the program's output again.
    Ended,
}

/// What a terminal's emulator writes to its program through: held back while a control-mode
/// client reads the program's input.
#[derive(Clone)]
pub(crate) struct ProgramInput {
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    held: Arc<AtomicBool>,
}

impl ProgramInput {
    pub(crate) fn new(writer: Box<dyn Write + Send>) -> Self {
        ProgramInput { writer: Arc::new(Mutex::new(writer)), held: Arc::new(AtomicBool::new(false)) }
    }

    pub(crate) fn hold(&self, held: bool) {
        self.held.store(held, Ordering::SeqCst);
    }

    /// A writer for the control-mode client, which is never held back.
    pub(crate) fn for_client(&self) -> ClientInput {
        ClientInput(Arc::clone(&self.writer))
    }
}

impl Write for ProgramInput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.held.load(Ordering::SeqCst) {
            return Ok(bytes.len());
        }
        self.writer.lock().unwrap_or_else(PoisonError::into_inner).write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.lock().unwrap_or_else(PoisonError::into_inner).flush()
    }
}

pub(crate) struct ClientInput(Arc<Mutex<Box<dyn Write + Send>>>);

impl Write for ClientInput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).write(bytes)
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        // One lock for the whole command, so that a keystroke cannot land inside it.
        self.0.lock().unwrap_or_else(PoisonError::into_inner).write_all(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).flush()
    }
}

/// What the main loop tells the thread that reads the program's output.
#[derive(Default)]
pub(crate) struct Switch {
    /// Someone shows control-mode clients; without it, the output all goes to the screen.
    pub(crate) enabled: AtomicBool,
    /// Stop treating the output as protocol, although its end was not seen.
    pub(crate) abandon: AtomicBool,
}
