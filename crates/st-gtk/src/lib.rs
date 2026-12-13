//! GTK4 terminal widget for smarterterm.
//!
//! [`TerminalView`] runs a program on a PTY, keeps an [`st_core::Emulator`] fed with its output,
//! and paints the grid with GSK render nodes and Pango text.

mod boxdraw;
mod control;
mod render;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, gsk, pango};

use st_core::{Emulator, GridSize, Key, KeyAction, Modifiers, MouseAction, MouseButton, Point, Request};
pub use st_core::FailedCommand;
pub use st_core::{AdjustColors, CursorShape, Options as EmulatorOptions, Palette, ProgramState, ProgramStatus, Rgb, SearchQuery};
use st_core::{Match, SEARCH_MATCH_LIMIT, TextAttributes, UnderlineKind};
use st_pty::{Command, Pty, PtyGeometry, Spawned};

pub use control::{ControlClient, ControlEvent};
use control::{ProgramInput, Switch};
use st_core::control_mode::{Gate, Piece};

const DEFAULT_FONT: &str = "Monospace 11";
const MIN_FONT_PT: i32 = 6;
const MAX_FONT_PT: i32 = 72;
const INITIAL_ROWS: usize = 24;
const INITIAL_COLS: usize = 80;
/// The grid a terminal asks for as its natural size, columns then rows: what a window that
/// holds one terminal opens at unless it is given a size.
pub const NATURAL_GRID: (usize, usize) = (INITIAL_COLS, INITIAL_ROWS);
/// Rows of history moved per mouse-wheel step.
const WHEEL_ROWS: f64 = 3.0;
/// How long the bell flashes the terminal (`bellStyle` "window").
const BELL_FLASH: Duration = Duration::from_millis(150);
/// How long one batch of program output may be processed before the screen is repainted.
const FEED_BUDGET: Duration = Duration::from_millis(8);
/// How often the view scrolls while a selection is dragged beyond its top or bottom edge.
const AUTOSCROLL_EVERY: Duration = Duration::from_millis(50);
/// Half of the cursor's blink period.
const BLINK_INTERVAL: Duration = Duration::from_millis(530);

/// Pixel geometry of one cell for the current font.
#[derive(Debug, Clone, Copy)]
struct CellMetrics {
    width: f32,
    height: f32,
    /// Distance from the top of a cell to the text baseline. Every piece of text is placed on
    /// it, so glyphs from a taller fallback font line up with the main font.
    baseline: f32,
    /// Extra advance per glyph, in Pango units, that makes the font's own advance land exactly on
    /// the cell grid. Without it a long run of text drifts off the grid by a fraction of a pixel
    /// per character.
    letter_spacing: i32,
}

struct Session {
    emulator: Emulator,
    backend: Box<dyn Backend>,
}

/// What a terminal is connected to, beyond the bytes going each way: usually a program on a
/// PTY of our own, but it can be a pane of a tmux session or a program kept by another process.
pub trait Backend {
    /// The terminal's grid changed size.
    fn resize(&mut self, geometry: PtyGeometry);
    /// The program's process, if it is one of ours.
    fn process_id(&self) -> Option<u32> {
        None
    }
    /// The exit code, asked once the output has ended.
    fn wait(&mut self) -> u32 {
        0
    }
    /// Stop the program, or whatever closing the terminal means for this connection.
    fn kill(&mut self);
    /// The window is going away without the user having asked for the program to end. What
    /// can outlive its window is let go here; anything else ends as with [`kill`](Self::kill).
    fn release(&mut self) {
        self.kill();
    }
}

impl Backend for Pty {
    fn resize(&mut self, geometry: PtyGeometry) {
        // A failed resize only means the program has already gone.
        Pty::resize(self, geometry).ok();
    }

    fn process_id(&self) -> Option<u32> {
        Pty::process_id(self)
    }

    fn wait(&mut self) -> u32 {
        Pty::wait(self).unwrap_or(1)
    }

    fn kill(&mut self) {
        // Fails only if the program has already gone.
        Pty::kill(self).ok();
    }
}

/// How a terminal looks and behaves: what a profile decides.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalOptions {
    /// Name of the profile the terminal was opened with, for tools that list panes.
    pub profile: String,
    /// A Pango font description, such as `"JetBrains Mono 12"`.
    pub font: String,
    /// Colours, history size and default cursor.
    pub emulator: EmulatorOptions,
    /// Whether the terminal asks to stay on screen after its program has ended.
    pub keep_open: KeepOpen,
    /// Whether commands that failed get a mark beside them (needs shell integration).
    pub mark_failed_commands: bool,
    /// Room between the text and the widget's edges.
    pub padding: Padding,
    /// More environment variables given the pane's id, besides `$SMARTERTERM_PANE`.
    pub id_env: Vec<String>,
    /// A scrollbar at the right edge.
    pub scrollbar: bool,
    /// Failed commands marked on the scrollbar too (with `mark_failed_commands`).
    pub scrollbar_marks: bool,
    /// A copy also offers the text as HTML that keeps its colours and styles.
    pub copy_html: bool,
    /// A copy also offers the text as Rich Text Format, with the same looks.
    pub copy_rtf: bool,
    /// Scan lines over the text and a glow round it, as an old screen had
    /// (`experimental.retroTerminalEffect`).
    pub retro: bool,
    /// What the mouse, pastes and the bell do.
    pub behaviour: Behaviour,
    /// A picture behind the text.
    pub background: Option<Background>,
    /// How much of the background colour is drawn, from 0 to 1: under 1, what is behind the
    /// widget shows through it. Text and coloured cells stay as they are.
    pub opacity: f32,
    /// Another look for while the terminal does not have the keyboard, if it is to have one.
    pub unfocused: Option<Unfocused>,
    /// OpenType features for all text, as Pango writes them (`"liga" 0, "ss01" 1`); empty for
    /// the font's own.
    pub font_features: String,
}

/// What a terminal does with the mouse, pastes and the bell.
#[derive(Debug, Clone, PartialEq)]
pub struct Behaviour {
    /// What is selected is copied to the clipboard at once, not only to the primary selection.
    pub copy_on_select: bool,
    /// Characters that end a word for a double click, with white space; `None` for the
    /// emulator's own rule.
    pub word_delimiters: Option<String>,
    /// White space at the end of a one-line paste is left out.
    pub trim_paste: bool,
    /// A paste of several lines to a program that has not asked for bracketed paste is asked
    /// about first (through [`TerminalView::connect_paste_warning`]).
    pub warn_multi_line_paste: bool,
    /// A paste longer than [`LARGE_PASTE`] characters is asked about first.
    pub warn_large_paste: bool,
    /// Rows moved by a step of the wheel; `None` for the usual three.
    pub rows_to_scroll: Option<u32>,
    /// The terminal takes the keyboard when the pointer comes over it.
    pub focus_follows_mouse: bool,
    /// Typing scrolls back to the bottom.
    pub snap_on_input: bool,
    /// The bell plays the desktop's alert sound.
    pub bell_sound: bool,
    /// The bell flashes the terminal.
    pub bell_flash: bool,
    /// The bell is passed on to [`TerminalView::connect_attention`] (which marks the tab).
    pub bell_tells: bool,
    /// What goes between, and after, the paths of files dropped on the terminal.
    pub drop_delimiter: String,
    /// A click on the command line being typed moves the cursor there (with arrow keys), while
    /// the shell is at its prompt (shell integration tells).
    pub reposition_cursor: bool,
}

/// A paste longer than this many characters is asked about first when
/// [`Behaviour::warn_large_paste`] is on (5 KiB, as in Windows Terminal).
pub const LARGE_PASTE: usize = 5 * 1024;

impl Default for Behaviour {
    fn default() -> Self {
        Self {
            copy_on_select: false,
            word_delimiters: None,
            trim_paste: true,
            warn_multi_line_paste: true,
            warn_large_paste: true,
            rows_to_scroll: None,
            focus_follows_mouse: false,
            snap_on_input: true,
            bell_sound: true,
            bell_flash: false,
            bell_tells: true,
            drop_delimiter: " ".into(),
            reposition_cursor: false,
        }
    }
}

/// Told of a paste that is to be asked about (see [`TerminalView::connect_paste_warning`]).
type PasteWarningCallback = Box<dyn Fn(String, PasteWarning)>;

/// Why a paste is asked about before it is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteWarning {
    /// It has several lines, and the program has not asked for bracketed paste.
    pub lines: bool,
    /// It is longer than [`LARGE_PASTE`] characters.
    pub large: bool,
}

/// How a terminal looks while it does not have the keyboard, where that is to differ.
#[derive(Debug, Clone, PartialEq)]
pub struct Unfocused {
    /// Colours and cursor (the history size is the terminal's own either way).
    pub emulator: EmulatorOptions,
    pub background: Option<Background>,
    pub opacity: f32,
}

/// A terminal's colours, cursor, picture and opacity with the keyboard, and what it has without.
type Looks = (EmulatorOptions, Option<Background>, f32, Option<Unfocused>);

/// A picture behind a terminal's text.
#[derive(Debug, Clone, PartialEq)]
pub struct Background {
    pub path: std::path::PathBuf,
    /// How much of it shows over the background colour, from 0 to 1.
    pub opacity: f32,
    pub fit: Fit,
    /// Where it sits in the room left round it: 0 left or top, 0.5 the middle, 1 right or bottom.
    pub align: (f32, f32),
}

/// How a background picture is fitted to the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// At its own size, in the middle.
    Centre,
    /// Stretched to the terminal's size.
    Stretch,
    /// As large as fits whole, keeping its shape.
    Contain,
    /// Covering the terminal, keeping its shape.
    Cover,
}

impl Fit {
    /// Where a picture of `picture` size goes in an area of `area` size, in the middle: x, y,
    /// width, height.
    pub fn place(self, picture: (f32, f32), area: (f32, f32)) -> (f32, f32, f32, f32) {
        self.place_aligned(picture, area, (0.5, 0.5))
    }

    /// [`place`](Self::place), with the room left round it shared as `align` says (0 puts the
    /// picture at the left or top, 1 at the right or bottom).
    pub fn place_aligned(self, picture: (f32, f32), area: (f32, f32), align: (f32, f32)) -> (f32, f32, f32, f32) {
        let (pw, ph) = (picture.0.max(1.0), picture.1.max(1.0));
        let (width, height) = match self {
            Fit::Centre => (pw, ph),
            Fit::Stretch => area,
            Fit::Contain | Fit::Cover => {
                let (by_width, by_height) = (area.0 / pw, area.1 / ph);
                let scale = if self == Fit::Contain { by_width.min(by_height) } else { by_width.max(by_height) };
                (pw * scale, ph * scale)
            }
        };
        ((area.0 - width) * align.0.clamp(0.0, 1.0), (area.1 - height) * align.1.clamp(0.0, 1.0), width, height)
    }
}

/// Room round the text, in pixels, on each side of the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Padding {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// When a terminal stays on screen, showing the exit code, after its program has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeepOpen {
    /// Only if the program failed (a non-zero exit code).
    #[default]
    OnFailure,
    Never,
    Always,
}

impl Default for TerminalOptions {
    fn default() -> Self {
        Self {
            profile: String::new(),
            font: DEFAULT_FONT.into(),
            emulator: EmulatorOptions::default(),
            keep_open: KeepOpen::default(),
            mark_failed_commands: true,
            padding: Padding::default(),
            id_env: Vec::new(),
            scrollbar: true,
            scrollbar_marks: true,
            copy_html: false,
            copy_rtf: false,
            retro: false,
            behaviour: Behaviour::default(),
            background: None,
            opacity: 1.0,
            unfocused: None,
            font_features: String::new(),
        }
    }
}

/// A mouse button held down inside the widget.
#[derive(Debug, Clone, Copy)]
struct Press {
    button: MouseButton,
    mods: Modifiers,
    /// Where it went down: the cell (for selecting) and the widget position in pixels.
    anchor: Point,
    x: f64,
    y: f64,
    /// The press was sent to the program, so the moves and the release go there too.
    reported: bool,
    /// Last cell reported to the program, as (column, row) of the visible screen.
    cell: (usize, usize),
}

type ExitCallback = Box<dyn Fn(u32)>;
type TitleCallback = Box<dyn Fn(&str)>;
type FocusCallback = Box<dyn Fn()>;
type MarkCallback = Box<dyn Fn(&str)>;
type MenuCallback = Box<dyn Fn(f64, f64)>;
type AttentionCallback = Box<dyn Fn(Option<(&str, &str)>)>;
type ControlCallback = Box<dyn Fn(ControlEvent)>;

/// What the thread reading a program's output hands to the main loop, in order.
enum Chunk {
    Output(Vec<u8>),
    /// A tmux control-mode client has started; this is what it prints.
    ControlStarted(std::io::PipeReader),
    ControlEnded,
}

/// A search and what it found.
pub(crate) struct Search {
    query: SearchQuery,
    /// In the order of the text, oldest first.
    pub(crate) matches: Vec<Match>,
    /// The match the view was last moved to.
    pub(crate) current: Option<usize>,
}

/// Where a search stands, for the search box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchStatus {
    /// Index of the match being shown, counted from the oldest.
    pub current: Option<usize>,
    pub total: usize,
    /// There are more matches than are kept; `total` is the newest of them.
    pub capped: bool,
}

mod imp {
    use super::*;

    pub struct TerminalView {
        pub(super) session: RefCell<Option<Session>>,
        /// The pane's `session_id` in the control protocol.
        pub(super) id: RefCell<String>,
        pub(super) profile: RefCell<String>,
        /// Set once the program has ended.
        pub(super) exit_code: Cell<Option<u32>>,
        /// Exit code of the last command the shell reported as finished (OSC 133;D); cleared
        /// when the next command starts.
        pub(super) last_command: Cell<Option<i32>>,
        /// Between the shell's "command runs" and "command ended" marks.
        pub(super) running: Cell<bool>,
        /// Commands that failed, marked beside their rows; refreshed when a prompt starts.
        pub(super) failed: RefCell<Vec<FailedCommand>>,
        pub(super) mark_failed: Cell<bool>,
        /// A copy also offers HTML (`copy_html` of the options).
        pub(super) copy_html: Cell<bool>,
        /// A copy also offers Rich Text Format (`copy_rtf` of the options).
        pub(super) copy_rtf: Cell<bool>,
        /// Scan lines and a glow (`retro` of the options).
        pub(super) retro: Cell<bool>,
        /// What the mouse, pastes and the bell do (`behaviour` of the options).
        pub(super) behaviour: RefCell<super::Behaviour>,
        /// The shell is at its prompt, between the prompt's end (OSC 133;B) and the next mark.
        pub(super) typing_command: Cell<bool>,
        /// Until when the terminal is drawn flashed, for the bell.
        pub(super) flash_until: Cell<Option<Instant>>,
        /// Asked whether a paste is to be sent after all.
        pub(super) on_paste_warning: RefCell<Option<super::PasteWarningCallback>>,
        /// The font's family, for that HTML.
        pub(super) font_family: RefCell<String>,
        /// The profile's OpenType features (`font_features` of the options).
        pub(super) font_features: RefCell<String>,
        /// The picture behind the text, as asked for and as loaded (`None` if it cannot be read).
        pub(super) background: RefCell<Option<(super::Background, Option<gdk::Texture>)>>,
        /// The scrollbar at the right edge, a child of the view; its adjustment counts rows.
        pub(super) scrollbar: gtk::Scrollbar,
        pub(super) show_scrollbar: Cell<bool>,
        /// The selection is a block: the same columns of every row between its two corners
        /// (dragged with Alt held), not everything between two places in the text.
        pub(super) block: Cell<bool>,
        /// Mark mode: the keyboard moves a selection instead of going to the program. The
        /// selection's fixed end and its moving end, while the mode is on.
        pub(super) mark: Cell<Option<(Point, Point)>>,
        /// A word shown in a pill at the top right of the pane (see `set_badge`).
        pub(super) badge: RefCell<Option<String>>,
        pub(super) scrollbar_marks: Cell<bool>,
        /// Set while the scrollbar is brought up to date, so that this scrolls nothing.
        pub(super) syncing: Cell<bool>,
        /// An update of the scrollbar is waiting to run after the frame being drawn.
        pub(super) sync_queued: Cell<bool>,
        pub(super) padding: Cell<Padding>,
        pub(super) font: RefCell<pango::FontDescription>,
        /// The profile's font size in Pango units, which Ctrl+0 returns to.
        pub(super) base_font_size: Cell<i32>,
        pub(super) metrics: Cell<Option<CellMetrics>>,
        pub(super) grid: Cell<(usize, usize)>,
        /// The grid size when it is decided elsewhere rather than by the widget's size.
        pub(super) fixed_grid: Cell<Option<(usize, usize)>>,
        pub(super) scrolled_back: Cell<usize>,
        /// Fraction of a wheel step not yet acted on (touchpads scroll in small amounts).
        pub(super) wheel: Cell<f64>,
        pub(super) focused: Cell<bool>,
        /// The colours, cursor and picture the options give, and those for while the terminal
        /// does not have the keyboard, if they differ.
        pub(super) looks: RefCell<Option<Looks>>,
        /// How much of the background colour is drawn now, from 0 to 1.
        pub(super) opacity: Cell<f32>,
        /// Selected text as (anchor, head): where the drag started and where it is now.
        pub(super) selection: Cell<Option<(Point, Point)>>,
        /// The text that was selected, to notice when the program overwrites it.
        pub(super) selected: RefCell<String>,
        pub(super) press: Cell<Option<Press>>,
        /// Where the pointer is while a selection is being dragged, in widget pixels.
        pub(super) drag_at: Cell<Option<(f64, f64)>>,
        /// The timer that scrolls while the pointer is held beyond the top or bottom edge.
        pub(super) autoscroll: RefCell<Option<glib::SourceId>>,
        /// Last pointer position in widget pixels.
        pub(super) pointer: Cell<(f64, f64)>,
        /// One texture per image on screen; `None` for data that could not be decoded.
        pub(super) textures: RefCell<HashMap<[u8; 32], Option<crate::render::Picture>>>,
        /// The screen as text and the cursor's place in it, as assistive technology was last
        /// told (see `AccessibleTextImpl`).
        pub(super) a11y_text: RefCell<(String, usize)>,
        /// The part of the selection that is in that text, as a range of its characters.
        pub(super) a11y_selection: Cell<Option<(usize, usize)>>,
        /// A refresh of that text is waiting.
        pub(super) a11y_queued: Cell<bool>,
        /// When the terminal was made: animations run from it.
        pub(super) started: Instant,
        /// A redraw for an animation's next frame is waiting.
        pub(super) frame_due: Cell<bool>,
        /// What each visible row looked like last time, by [`st_core::RenderRow::fingerprint`].
        /// Rows that did not change are not laid out again, and GTK repaints only the others.
        pub(super) rows: RefCell<HashMap<u64, Option<gsk::RenderNode>>>,
        pub(super) im: gtk::IMMulticontext,
        /// Text being composed by an input method, not yet sent to the program.
        pub(super) preedit: RefCell<String>,
        pub(super) cursor_blinks: Cell<bool>,
        pub(super) blink_visible: Cell<bool>,
        pub(super) title: RefCell<String>,
        /// The folder the shell last reported (OSC 7), as it came.
        pub(super) directory: RefCell<Option<String>>,
        pub(super) on_exit: RefCell<Option<ExitCallback>>,
        pub(super) on_title: RefCell<Option<TitleCallback>>,
        pub(super) on_focus: RefCell<Option<FocusCallback>>,
        pub(super) on_mark: RefCell<Option<MarkCallback>>,
        pub(super) on_menu: RefCell<Option<MenuCallback>>,
        pub(super) on_dismiss: RefCell<Option<FocusCallback>>,
        /// Told of everything the user types or pastes here (see `connect_typed`).
        pub(super) on_typed: RefCell<Option<super::TypedCallback>>,
        pub(super) on_attention: RefCell<Option<AttentionCallback>>,
        pub(super) on_status: RefCell<Option<FocusCallback>>,
        /// What the program last reported itself to be doing (OSC 7501).
        pub(super) status: RefCell<Option<ProgramStatus>>,
        pub(super) keep_open: Cell<KeepOpen>,
        /// Someone asked for the program to be stopped: its pane is not kept for its exit code.
        pub(super) killed: Cell<bool>,
        /// The program has ended and the terminal only shows what is left; Enter dismisses it.
        pub(super) ended: Cell<bool>,
        /// Nothing typed, pasted or dropped reaches the program (Windows Terminal's read-only mode).
        pub(super) read_only: Cell<bool>,
        /// Told when input was turned away because the pane is read-only.
        pub(super) on_refused: RefCell<Option<FocusCallback>>,
        /// Told when the pane's opacity was changed from the pane itself (Ctrl+Shift+wheel).
        pub(super) on_opacity: RefCell<Option<FocusCallback>>,
        /// Fraction of a wheel step not yet acted on while Ctrl is held.
        pub(super) zoom_wheel: Cell<f64>,
        /// The search being shown, if the search box is open on this terminal.
        pub(super) search: RefCell<Option<Search>>,
        /// The program's input, shared with a control-mode client it starts.
        pub(super) program_input: RefCell<Option<ProgramInput>>,
        pub(super) switch: Arc<Switch>,
        /// The program runs a tmux control-mode client, whose session is shown elsewhere.
        pub(super) control: Cell<bool>,
        pub(super) on_control: RefCell<Option<ControlCallback>>,
        /// For a terminal whose output is handed over ([`super::TerminalView::feed_output`]):
        /// what finds control-mode clients in it, and where their protocol goes. A terminal of
        /// its own program does this on its reading thread instead.
        /// Keys whose press went to the program and that are still down: a press of one of
        /// them again is the keyboard repeating it, and only their releases are passed on.
        /// By hardware keycode, with the key the press was: the keyval of a release depends
        /// on the modifiers still held (Shift let go first turns `A` into `a`).
        pub(super) keys_down: RefCell<HashMap<u32, Key>>,
        pub(super) fed_gate: RefCell<Gate>,
        pub(super) fed_client: RefCell<Option<std::io::PipeWriter>>,
    }

    impl Default for TerminalView {
        fn default() -> Self {
            Self {
                session: RefCell::new(None),
                id: RefCell::new(String::new()),
                profile: RefCell::new(String::new()),
                exit_code: Cell::new(None),
                last_command: Cell::new(None),
                running: Cell::new(false),
                padding: Cell::new(Padding::default()),
                font: RefCell::new(pango::FontDescription::from_string(DEFAULT_FONT)),
                base_font_size: Cell::new(0),
                metrics: Cell::new(None),
                grid: Cell::new((INITIAL_ROWS, INITIAL_COLS)),
                fixed_grid: Cell::new(None),
                scrolled_back: Cell::new(0),
                wheel: Cell::new(0.0),
                focused: Cell::new(false),
                looks: RefCell::new(None),
                opacity: Cell::new(1.0),
                selection: Cell::new(None),
                selected: RefCell::new(String::new()),
                press: Cell::new(None),
                drag_at: Cell::new(None),
                autoscroll: RefCell::new(None),
                pointer: Cell::new((0.0, 0.0)),
                textures: RefCell::new(HashMap::new()),
                a11y_text: RefCell::default(),
                a11y_selection: Cell::new(None),
                a11y_queued: Cell::new(false),
                started: Instant::now(),
                frame_due: Cell::new(false),
                rows: RefCell::new(HashMap::new()),
                im: gtk::IMMulticontext::new(),
                preedit: RefCell::new(String::new()),
                cursor_blinks: Cell::new(false),
                blink_visible: Cell::new(true),
                title: RefCell::new(String::new()),
                directory: RefCell::new(None),
                on_exit: RefCell::new(None),
                on_title: RefCell::new(None),
                on_focus: RefCell::new(None),
                on_mark: RefCell::new(None),
                on_menu: RefCell::new(None),
                on_dismiss: RefCell::new(None),
                read_only: Cell::new(false),
                on_refused: RefCell::new(None),
                on_opacity: RefCell::new(None),
                zoom_wheel: Cell::new(0.0),
                on_typed: RefCell::new(None),
                on_attention: RefCell::new(None),
                on_status: RefCell::new(None),
                status: RefCell::new(None),
                keep_open: Cell::new(KeepOpen::default()),
                failed: RefCell::default(),
                mark_failed: Cell::new(true),
                copy_html: Cell::new(false),
                copy_rtf: Cell::new(false),
                retro: Cell::new(false),
                behaviour: RefCell::new(super::Behaviour::default()),
                flash_until: Cell::new(None),
                typing_command: Cell::new(false),
                on_paste_warning: RefCell::new(None),
                font_family: RefCell::new(String::new()),
                font_features: RefCell::new(String::new()),
                background: RefCell::new(None),
                scrollbar: gtk::Scrollbar::new(gtk::Orientation::Vertical, Some(&gtk::Adjustment::new(0.0, 0.0, 1.0, 1.0, 1.0, 1.0))),
                show_scrollbar: Cell::new(true),
                badge: RefCell::new(None),
                mark: Cell::new(None),
                block: Cell::new(false),
                scrollbar_marks: Cell::new(true),
                syncing: Cell::new(false),
                sync_queued: Cell::new(false),
                killed: Cell::new(false),
                ended: Cell::new(false),
                search: RefCell::new(None),
                program_input: RefCell::new(None),
                switch: Arc::new(Switch::default()),
                control: Cell::new(false),
                on_control: RefCell::new(None),
                keys_down: RefCell::default(),
                fed_gate: RefCell::new(Gate::new()),
                fed_client: RefCell::new(None),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TerminalView {
        const NAME: &'static str = "StTerminalView";
        type Type = super::TerminalView;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::AccessibleText,);

        fn class_init(klass: &mut Self::Class) {
            // A screen reader treats it as a terminal and reads its text (`AccessibleTextImpl`).
            klass.set_accessible_role(gtk::AccessibleRole::Terminal);
        }
    }

    /// What a screen reader is given: the visible screen as text, with the cursor as caret, the
    /// part of the selection that is on the screen, and how runs of the text look (bold, italic,
    /// underlined, struck through, in which colours). Offsets are in characters.
    ///
    /// Where text is on the widget (`get_extents`, `get_offset`) is not answered: GTK asks for it
    /// from 4.16 on, and the baseline is 4.14.
    impl AccessibleTextImpl for TerminalView {
        fn contents(&self, start: u32, end: u32) -> Option<glib::Bytes> {
            let text = self.a11y_text.borrow();
            Some(glib::Bytes::from(super::char_slice(&text.0, start as usize, end as usize).as_bytes()))
        }

        fn contents_at(&self, offset: u32, granularity: gtk::AccessibleTextGranularity) -> Option<(u32, u32, glib::Bytes)> {
            let text = self.a11y_text.borrow();
            let (start, end) = super::text_unit(&text.0, offset as usize, granularity);
            Some((start as u32, end as u32, glib::Bytes::from(super::char_slice(&text.0, start, end).as_bytes())))
        }

        fn caret_position(&self) -> u32 {
            self.a11y_text.borrow().1 as u32
        }

        fn selection(&self) -> Vec<gtk::AccessibleTextRange> {
            let selection = self.a11y_selection.get();
            selection.map(|(start, end)| gtk::AccessibleTextRange::new(start, end - start)).into_iter().collect()
        }

        /// How the text at `offset` looks and how far it looks so, worked out when asked from the
        /// one row the offset is in. Every attribute is named each time, with the one range for
        /// all: an empty answer would say nothing of where the run starts and ends.
        fn attributes(&self, offset: u32) -> Vec<(gtk::AccessibleTextRange, glib::GString, glib::GString)> {
            let text = self.a11y_text.borrow();
            let (y, row_start, len) = super::text_row(&text.0, offset as usize);
            let last_row = row_start + len >= text.0.chars().count();
            // A line break looks like the text it ends.
            let at = (offset as usize).saturating_sub(row_start).min(len.saturating_sub(1));
            let run = self.read_emulator(|e| match e.text_run_at(y, at, len) {
                Some(run) => (run.start, run.end, run.attributes),
                None => (0, len, e.default_text_attributes()),
            });
            let Some((start, end, attributes)) = run else { return Vec::new() };
            let end = if end == len && !last_row { end + 1 } else { end };
            super::attribute_strings(&attributes)
                .into_iter()
                .map(|(name, value)| (gtk::AccessibleTextRange::new(row_start + start, end - start), name, value))
                .collect()
        }

        fn default_attributes(&self) -> Vec<(glib::GString, glib::GString)> {
            let plain = self.read_emulator(|e| e.default_text_attributes());
            plain.map(|plain| super::attribute_strings(&plain)).unwrap_or_default()
        }
    }

    impl TerminalView {
        /// Ask the emulator something on behalf of assistive technology, whose questions come
        /// from outside at any time: there is no answer while there is no program, or while the
        /// emulator is being changed.
        fn read_emulator<R>(&self, ask: impl FnOnce(&Emulator) -> R) -> Option<R> {
            self.session.try_borrow().ok()?.as_ref().map(|session| ask(&session.emulator))
        }
    }

    impl ObjectImpl for TerminalView {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_focusable(true);
            obj.set_hexpand(true);
            obj.set_vexpand(true);
            obj.install_controllers();
            obj.start_blinking();
            obj.install_scrollbar();
            // The mark beside a failed command says how it ended.
            obj.set_has_tooltip(true);
            obj.connect_query_tooltip(|view, x, y, _keyboard, tooltip| {
                let m = view.cell_metrics();
                let left = view.imp().padding.get().left;
                let mark_end = left + crate::render::failed_mark_x(m, left) + crate::render::failed_mark_width(m);
                if x as f32 > mark_end + 2.0 {
                    return false;
                }
                let row = view.point_at(x as f64, y as f64).row;
                let failed = view.imp().failed.borrow();
                let Some(found) = failed.iter().find(|f| (f.first_row..=f.last_row).contains(&row)) else { return false };
                tooltip.set_text(Some(&format!("Failed with exit code {}", found.exit_code)));
                true
            });
        }

        fn dispose(&self) {
            // The reader thread keeps the PTY open, so the program would outlive its pane
            // unless it is stopped here.
            self.obj().kill();
            self.scrollbar.unparent();
        }
    }

    impl WidgetImpl for TerminalView {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let m = self.obj().cell_metrics();
            let pad = self.padding.get();
            let (cell, natural_cells, around) = match orientation {
                gtk::Orientation::Horizontal => (m.width, INITIAL_COLS, pad.left + pad.right + self.obj().scrollbar_room() as f32),
                _ => (m.height, INITIAL_ROWS, pad.top + pad.bottom),
            };
            // The window may shrink to a couple of cells; it opens at 80x24.
            ((cell * 2.0 + around).ceil() as i32, (cell * natural_cells as f32 + around).ceil() as i32, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let room = self.obj().scrollbar_room();
            if room > 0 {
                let at = gsk::Transform::new().translate(&gtk::graphene::Point::new((width - room) as f32, 0.0));
                self.scrollbar.allocate(room, height, -1, Some(at));
            }
            self.obj().fit_grid(width, height);
            // A popover attached to the terminal (a context menu) is laid out by its parent.
            let mut child = self.obj().first_child();
            while let Some(widget) = child {
                if let Some(popover) = widget.downcast_ref::<gtk::Popover>() {
                    popover.present();
                }
                child = widget.next_sibling();
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let session = self.session.borrow();
            let Some(session) = session.as_ref() else { return };
            let frame = session.emulator.frame(self.scrolled_back.get());
            snapshot.save();
            self.obj().paint(snapshot, &frame);
            snapshot.restore();
            if self.show_scrollbar.get() {
                let obj = self.obj();
                obj.snapshot_child(&self.scrollbar, snapshot);
                let range = obj.scroll_range(&session.emulator);
                obj.paint_scrollbar_marks(snapshot, &session.emulator, range);
                obj.queue_scrollbar_sync(range);
            }
            // Mark mode says so where a badge would be; it is the more pressing thing to know.
            if self.mark.get().is_some() {
                self.obj().paint_badge(snapshot, "Mark");
            } else if self.read_only.get() {
                self.obj().paint_badge(snapshot, "Read-only");
            } else if let Some(badge) = self.badge.borrow().as_deref() {
                self.obj().paint_badge(snapshot, badge);
            }
        }
    }
}

glib::wrapper! {
    /// A terminal: one program on a PTY, drawn as a grid of cells.
    pub struct TerminalView(ObjectSubclass<imp::TerminalView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::AccessibleText, gtk::Buildable, gtk::ConstraintTarget;
}

/// A Pango font from a profile's description; one without a size, such as just a family name,
/// gets the default size.
fn font_from(description: &str) -> pango::FontDescription {
    let mut font = pango::FontDescription::from_string(description);
    if font.size() == 0 {
        font.set_size(pango::FontDescription::from_string(DEFAULT_FONT).size());
    }
    font
}

fn grid_size(rows: usize, cols: usize, m: CellMetrics) -> GridSize {
    GridSize {
        rows,
        cols,
        cell_width_px: m.width as usize,
        cell_height_px: m.height as usize,
    }
}

fn pty_geometry(rows: usize, cols: usize, m: CellMetrics) -> PtyGeometry {
    let clamp = |v: f32| v.min(u16::MAX as f32) as u16;
    PtyGeometry {
        rows: rows.min(u16::MAX as usize) as u16,
        cols: cols.min(u16::MAX as usize) as u16,
        pixel_width: clamp(cols as f32 * m.width),
        pixel_height: clamp(rows as f32 * m.height),
    }
}

/// The characters `start..end` of `text` (`end` past the end means to the end).
fn char_slice(text: &str, start: usize, end: usize) -> &str {
    let at = |n: usize| text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
    let (from, to) = (at(start), at(end.max(start)));
    &text[from..to]
}

/// The row of `text` that character `offset` is in, a line break being the last character of
/// the row it ends: which row it is, the offset of its first character, and how many characters
/// it has without its line break. An offset past the end is in the last row.
fn text_row(text: &str, offset: usize) -> (usize, usize, usize) {
    let mut start = 0;
    let mut rows = text.split('\n').enumerate().peekable();
    while let Some((y, row)) = rows.next() {
        let len = row.chars().count();
        if offset <= start + len || rows.peek().is_none() {
            return (y, start, len);
        }
        start += len + 1;
    }
    (0, 0, 0)
}

/// How text looks, in the names and values GTK documents for the attributes of accessible text
/// (`GTK_ACCESSIBLE_ATTRIBUTE_*`), which are the ones a screen reader knows: a weight of 700 is
/// bold and 400 is not, a colour is its red, green and blue from 0 to 255.
fn attribute_strings(attributes: &TextAttributes) -> Vec<(glib::GString, glib::GString)> {
    let color = |Rgb(r, g, b): Rgb| format!("{r},{g},{b}");
    let style = if attributes.italic { gtk::ACCESSIBLE_ATTRIBUTE_STYLE_ITALIC } else { gtk::ACCESSIBLE_ATTRIBUTE_STYLE_NORMAL };
    let underline = match attributes.underline {
        UnderlineKind::None => gtk::ACCESSIBLE_ATTRIBUTE_UNDERLINE_NONE,
        UnderlineKind::Single => gtk::ACCESSIBLE_ATTRIBUTE_UNDERLINE_SINGLE,
        UnderlineKind::Double => gtk::ACCESSIBLE_ATTRIBUTE_UNDERLINE_DOUBLE,
        // GTK's name for a wavy line, after what it is drawn under.
        UnderlineKind::Curly => gtk::ACCESSIBLE_ATTRIBUTE_UNDERLINE_ERROR,
    };
    vec![
        (gtk::ACCESSIBLE_ATTRIBUTE_WEIGHT.into(), if attributes.bold { "700" } else { "400" }.into()),
        (gtk::ACCESSIBLE_ATTRIBUTE_STYLE.into(), style.into()),
        (gtk::ACCESSIBLE_ATTRIBUTE_UNDERLINE.into(), underline.into()),
        (gtk::ACCESSIBLE_ATTRIBUTE_STRIKETHROUGH.into(), if attributes.strikethrough { "true" } else { "false" }.into()),
        (gtk::ACCESSIBLE_ATTRIBUTE_FOREGROUND.into(), color(attributes.fg).into()),
        (gtk::ACCESSIBLE_ATTRIBUTE_BACKGROUND.into(), color(attributes.bg).into()),
    ]
}

/// The character, word or line of `text` around character `offset`, as a range of characters.
/// Sentences and paragraphs are taken to be lines: a terminal has no better idea of them.
fn text_unit(text: &str, offset: usize, granularity: gtk::AccessibleTextGranularity) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let offset = offset.min(chars.len());
    match granularity {
        gtk::AccessibleTextGranularity::Character => (offset, (offset + 1).min(chars.len())),
        gtk::AccessibleTextGranularity::Word => {
            let word = |c: &char| !c.is_whitespace();
            let mut start = offset;
            while start > 0 && chars.get(start - 1).is_some_and(word) {
                start -= 1;
            }
            let mut end = offset;
            while chars.get(end).is_some_and(word) {
                end += 1;
            }
            (start, end)
        }
        _ => {
            let start = chars[..offset].iter().rposition(|c| *c == '\n').map_or(0, |i| i + 1);
            let end = chars[offset..].iter().position(|c| *c == '\n').map_or(chars.len(), |i| offset + i + 1);
            (start, end)
        }
    }
}

/// The key a keyval stands for, if it is one a program is sent: not a modifier on its own, a
/// dead key or a media key.
fn key_for(keyval: gdk::Key) -> Option<Key> {
    Some(match keyval {
        gdk::Key::Return | gdk::Key::KP_Enter => Key::Enter,
        gdk::Key::Tab | gdk::Key::ISO_Left_Tab | gdk::Key::KP_Tab => Key::Tab,
        gdk::Key::BackSpace => Key::Backspace,
        gdk::Key::Escape => Key::Escape,
        gdk::Key::Delete | gdk::Key::KP_Delete => Key::Delete,
        gdk::Key::Insert | gdk::Key::KP_Insert => Key::Insert,
        gdk::Key::Up | gdk::Key::KP_Up => Key::Up,
        gdk::Key::Down | gdk::Key::KP_Down => Key::Down,
        gdk::Key::Left | gdk::Key::KP_Left => Key::Left,
        gdk::Key::Right | gdk::Key::KP_Right => Key::Right,
        gdk::Key::Home | gdk::Key::KP_Home => Key::Home,
        gdk::Key::End | gdk::Key::KP_End => Key::End,
        gdk::Key::Page_Up | gdk::Key::KP_Page_Up => Key::PageUp,
        gdk::Key::Page_Down | gdk::Key::KP_Page_Down => Key::PageDown,
        gdk::Key::F1 => Key::Function(1),
        gdk::Key::F2 => Key::Function(2),
        gdk::Key::F3 => Key::Function(3),
        gdk::Key::F4 => Key::Function(4),
        gdk::Key::F5 => Key::Function(5),
        gdk::Key::F6 => Key::Function(6),
        gdk::Key::F7 => Key::Function(7),
        gdk::Key::F8 => Key::Function(8),
        gdk::Key::F9 => Key::Function(9),
        gdk::Key::F10 => Key::Function(10),
        gdk::Key::F11 => Key::Function(11),
        gdk::Key::F12 => Key::Function(12),
        other => match other.to_unicode() {
            Some(c) if !c.is_control() => Key::Char(c),
            // Modifier keys on their own, dead keys, media keys.
            _ => return None,
        },
    })
}

fn modifiers(state: gdk::ModifierType) -> Modifiers {
    Modifiers {
        shift: state.contains(gdk::ModifierType::SHIFT_MASK),
        ctrl: state.contains(gdk::ModifierType::CONTROL_MASK),
        alt: state.contains(gdk::ModifierType::ALT_MASK),
    }
}

impl TerminalView {
    /// Start `command` on a new PTY and show it.
    pub fn spawn(command: &Command, options: &TerminalOptions) -> anyhow::Result<Self> {
        let view: Self = glib::Object::new();
        let imp = view.imp();
        let font = font_from(&options.font);
        imp.base_font_size.set(font.size());
        imp.font.replace(font);
        let m = view.cell_metrics();
        let (rows, cols) = imp.grid.get();

        // The program can find out which pane it runs in, as tools driven by an agent need to.
        let id = st_proto::new_session_id();
        let mut command = command.clone();
        command.env.push((st_proto::PANE_ENV.into(), id.clone()));
        command.env.extend(options.id_env.iter().map(|name| (name.clone(), id.clone())));
        imp.id.replace(id);
        imp.profile.replace(options.profile.clone());
        imp.keep_open.set(options.keep_open);
        imp.mark_failed.set(options.mark_failed_commands);
        imp.copy_html.set(options.copy_html);
        imp.copy_rtf.set(options.copy_rtf);
        imp.retro.set(options.retro);
        imp.behaviour.replace(options.behaviour.clone());
        // Rows drawn with other features are not this text's picture.
        if imp.font_features.replace(options.font_features.clone()) != options.font_features {
            imp.rows.borrow_mut().clear();
        }
        view.set_background(options.background.as_ref());
        imp.font_family.replace(font_from(&options.font).family().map(|family| family.to_string()).unwrap_or_default());
        imp.padding.set(options.padding);
        view.set_scrollbar(options.scrollbar, options.scrollbar_marks);

        let Spawned { pty, output, input } = st_pty::spawn(&command, pty_geometry(rows, cols, m))?;
        let input = ProgramInput::new(input);
        imp.program_input.replace(Some(input.clone()));
        let emulator =
            Emulator::with_options(grid_size(rows, cols, m), Box::new(input), options.emulator.clone());
        imp.session.replace(Some(Session { emulator, backend: Box::new(pty) }));
        view.take_looks(options);
        view.start_reading(output);
        Ok(view)
    }

    /// A terminal for something that is not a program of ours: `input` receives what is typed
    /// and the terminal's replies, `backend` is told of resizes and of closing, and the output
    /// is handed over with [`feed_output`](Self::feed_output) as it arrives.
    pub fn attach(input: Box<dyn std::io::Write + Send>, backend: Box<dyn Backend>, options: &TerminalOptions) -> Self {
        let view: Self = glib::Object::new();
        let imp = view.imp();
        let font = font_from(&options.font);
        imp.base_font_size.set(font.size());
        imp.font.replace(font);
        let m = view.cell_metrics();
        let (rows, cols) = imp.grid.get();
        imp.id.replace(st_proto::new_session_id());
        imp.profile.replace(options.profile.clone());
        imp.keep_open.set(options.keep_open);
        imp.mark_failed.set(options.mark_failed_commands);
        imp.copy_html.set(options.copy_html);
        imp.copy_rtf.set(options.copy_rtf);
        imp.retro.set(options.retro);
        imp.behaviour.replace(options.behaviour.clone());
        // Rows drawn with other features are not this text's picture.
        if imp.font_features.replace(options.font_features.clone()) != options.font_features {
            imp.rows.borrow_mut().clear();
        }
        view.set_background(options.background.as_ref());
        imp.font_family.replace(font_from(&options.font).family().map(|family| family.to_string()).unwrap_or_default());
        imp.padding.set(options.padding);
        view.set_scrollbar(options.scrollbar, options.scrollbar_marks);
        // Held back, as a program's own input is, while a control-mode client reads it.
        let input = ProgramInput::new(input);
        imp.program_input.replace(Some(input.clone()));
        let emulator = Emulator::with_options(grid_size(rows, cols, m), Box::new(input), options.emulator.clone());
        imp.session.replace(Some(Session { emulator, backend }));
        view.take_looks(options);
        view
    }

    /// Show `bytes` on the screen as they are: a notice of smarterterm's own, written between
    /// the program's output, which never counts as the program's (nor as tmux's protocol).
    pub fn show_text(&self, bytes: &[u8]) {
        let (_, nothing_waiting) = async_channel::bounded::<Chunk>(1);
        self.feed(bytes, &nothing_waiting);
    }

    /// Output of what an [attached](Self::attach) terminal shows, in the order it was produced.
    /// A tmux control-mode client in it is found as in a terminal's own program.
    pub fn feed_output(&self, bytes: &[u8]) {
        let (_, nothing_waiting) = async_channel::bounded::<Chunk>(1);
        let imp = self.imp();
        if imp.switch.abandon.swap(false, Ordering::SeqCst) && imp.fed_gate.borrow_mut().abandon() {
            imp.fed_client.take();
        }
        if !imp.fed_gate.borrow().in_control_mode() && !imp.switch.enabled.load(Ordering::SeqCst) {
            self.feed(bytes, &nothing_waiting);
            return;
        }
        enum Owned {
            Terminal(Vec<u8>),
            Started,
            Control(Vec<u8>),
            Ended,
        }
        // Copied out first: each piece is acted on in turn, the client given its end of the
        // pipe before any protocol is written to it.
        let pieces: Vec<Owned> = imp
            .fed_gate
            .borrow_mut()
            .split(bytes)
            .into_iter()
            .map(|piece| match piece {
                Piece::Terminal(bytes) => Owned::Terminal(bytes.to_vec()),
                Piece::Started => Owned::Started,
                Piece::Control(bytes) => Owned::Control(bytes.to_vec()),
                Piece::Ended => Owned::Ended,
            })
            .collect();
        for piece in pieces {
            match piece {
                Owned::Terminal(bytes) => {
                    self.feed(&bytes, &nothing_waiting);
                }
                Owned::Started => {
                    if let Ok((reader, writer)) = std::io::pipe() {
                        imp.fed_client.replace(Some(writer));
                        self.control_started(reader);
                    }
                }
                Owned::Control(bytes) => {
                    let mut client = imp.fed_client.borrow_mut();
                    if client.as_mut().is_some_and(|client| client.write_all(&bytes).is_err()) {
                        *client = None;
                    }
                }
                Owned::Ended => {
                    imp.fed_client.take();
                    self.control_ended();
                }
            }
        }
    }

    /// Replace everything the terminal shows with a picture taken elsewhere: the state of a
    /// session this terminal has just been attached to. `bytes` rebuild a grid of `rows` by
    /// `cols`; the terminal then returns to its own size, telling the backend if that differs.
    /// Marks and requests in the picture are old news and are dropped.
    pub fn feed_snapshot(&self, rows: usize, cols: usize, bytes: &[u8]) {
        let imp = self.imp();
        let m = self.cell_metrics();
        let (own_rows, own_cols) = imp.grid.get();
        if let Some(session) = imp.session.borrow_mut().as_mut() {
            session.emulator.resize(grid_size(rows, cols, m));
            session.emulator.feed_snapshot(bytes);
            session.emulator.take_shell_marks();
            session.emulator.take_requests();
            session.emulator.resize(grid_size(own_rows, own_cols, m));
            if (rows, cols) != (own_rows, own_cols) {
                session.backend.resize(pty_geometry(own_rows, own_cols, m));
            }
        }
        imp.selection.set(None);
        imp.search.take();
        imp.scrolled_back.set(0);
        imp.rows.borrow_mut().clear();
        self.refresh_failed();
        self.queue_draw();
        self.queue_accessible_text();
    }

    /// What the pane shows, with up to `max_history` rows of its history, as something another
    /// pane can be given with [`show_restored`](Self::show_restored). `None` while a
    /// full-screen program has the screen: its picture means nothing without the program.
    pub fn text_snapshot(&self, max_history: usize) -> Option<st_core::Snapshot> {
        self.with_emulator(|emulator| emulator.snapshot(max_history)).filter(|snapshot| !snapshot.alt_screen)
    }

    /// Put what an earlier pane showed (its [`text_snapshot`](Self::text_snapshot): `rows` by
    /// `cols`, `bytes`) above what this pane's program is about to print, followed by `note`
    /// on a dim line of its own. For a pane that has shown nothing yet.
    pub fn show_restored(&self, rows: usize, cols: usize, bytes: &[u8], note: &str) {
        self.feed_snapshot(rows, cols, bytes);
        // The modes of the program that was running then are not this program's: mouse
        // reporting, bracketed paste, the keypad and cursor keys, kitty's keyboard, a hidden
        // cursor. Then the note, and a fresh line for the program.
        let after = format!(
            "\x1b[0m\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?1l\x1b>\x1b[<99u\x1b[?25h\r\n\x1b[2m[{note}]\x1b[0m\r\n"
        );
        self.with_emulator(|emulator| {
            emulator.feed(after.as_bytes());
            emulator.take_shell_marks();
            emulator.take_requests();
        });
        self.imp().rows.borrow_mut().clear();
        self.queue_draw();
        self.queue_accessible_text();
    }

    /// The program of an [attached](Self::attach) terminal has ended, with this exit code.
    pub fn report_exit(&self, code: u32) {
        let imp = self.imp();
        imp.exit_code.set(Some(code));
        if let Some(f) = imp.on_exit.borrow().as_ref() {
            f(code);
        }
    }

    /// Use this id for the pane instead of the one made for it: an attached terminal carries
    /// the id of what it is attached to.
    pub fn set_id(&self, id: &str) {
        self.imp().id.replace(id.to_string());
    }

    /// The window is closing: end the program, unless it is one that outlives its window.
    pub fn release(&self) {
        self.imp().killed.set(true);
        if let Some(session) = self.imp().session.borrow_mut().as_mut() {
            session.backend.release();
        }
    }

    /// Fix the grid at a size decided elsewhere (a tmux pane's), or with `None` go back to as
    /// many cells as fit the widget.
    pub fn set_fixed_grid(&self, grid: Option<(usize, usize)>) {
        self.imp().fixed_grid.set(grid);
        self.fit_grid(self.width(), self.height());
        self.queue_draw();
    }

    /// The room round the text, which a terminal laid out by its cell count needs as well.
    pub fn padding(&self) -> Padding {
        self.imp().padding.get()
    }

    /// Width and height of one cell in pixels, for laying terminals out by their cell counts.
    pub fn cell_size(&self) -> (f32, f32) {
        let m = self.cell_metrics();
        (m.width, m.height)
    }

    /// Give a running terminal other options: what a changed profile needs. Colours change
    /// at once, for text already on screen too. A changed font replaces the current one, zoom
    /// included; if only something else changed, the zoom stays.
    pub fn apply_options(&self, options: &TerminalOptions) {
        let imp = self.imp();
        imp.profile.replace(options.profile.clone());
        imp.keep_open.set(options.keep_open);
        imp.mark_failed.set(options.mark_failed_commands);
        imp.copy_html.set(options.copy_html);
        imp.copy_rtf.set(options.copy_rtf);
        imp.retro.set(options.retro);
        imp.behaviour.replace(options.behaviour.clone());
        // Rows drawn with other features are not this text's picture.
        if imp.font_features.replace(options.font_features.clone()) != options.font_features {
            imp.rows.borrow_mut().clear();
        }
        imp.font_family.replace(font_from(&options.font).family().map(|family| family.to_string()).unwrap_or_default());
        let scrollbar_changed = imp.show_scrollbar.get() != options.scrollbar;
        self.set_scrollbar(options.scrollbar, options.scrollbar_marks);
        let padding_changed = imp.padding.replace(options.padding) != options.padding || scrollbar_changed;
        imp.looks.replace(Some((options.emulator.clone(), options.background.clone(), options.opacity, options.unfocused.clone())));
        self.show_look();
        self.refresh_failed();

        let font = font_from(&options.font);
        let same_font = {
            let had = imp.font.borrow();
            had.family() == font.family() && imp.base_font_size.get() == font.size() && had.weight() == font.weight() && had.variations() == font.variations()
        };
        if padding_changed {
            self.queue_resize();
            self.fit_grid(self.width(), self.height());
        }
        if !same_font {
            imp.base_font_size.set(font.size());
            imp.font.replace(font);
            imp.metrics.set(None);
            imp.rows.borrow_mut().clear();
            // Force a refit: the cell count changes although the widget size does not.
            imp.grid.set((0, 0));
            self.fit_grid(self.width(), self.height());
        }
        self.queue_draw();
    }

    /// Remember the looks the options give a new terminal. It starts without the keyboard: if
    /// it is to look different then, it does from the start.
    fn take_looks(&self, options: &TerminalOptions) {
        self.imp().looks.replace(Some((options.emulator.clone(), options.background.clone(), options.opacity, options.unfocused.clone())));
        self.imp().opacity.set(options.opacity.clamp(0.0, 1.0));
        if options.unfocused.is_some() {
            self.show_look();
        }
    }

    /// Show the colours, cursor and picture that go with having the keyboard or not.
    fn show_look(&self) {
        let imp = self.imp();
        let Some((emulator, background, opacity, unfocused)) = imp.looks.borrow().clone() else { return };
        let (emulator, background, opacity) = match unfocused {
            Some(unfocused) if !imp.focused.get() => (unfocused.emulator, unfocused.background, unfocused.opacity),
            _ => (emulator, background, opacity),
        };
        imp.opacity.set(opacity.clamp(0.0, 1.0));
        self.set_background(background.as_ref());
        self.with_emulator(|e| e.set_options(emulator));
        imp.rows.borrow_mut().clear();
        self.queue_draw();
    }

    /// Call `f` with the exit code once the program has ended.
    pub fn connect_exited(&self, f: impl Fn(u32) + 'static) {
        self.imp().on_exit.replace(Some(Box::new(f)));
    }

    /// Call `f` with the title whenever the program changes the window title, and also when its
    /// shell reports another folder ([`shown_directory`](Self::shown_directory)).
    pub fn connect_title_changed(&self, f: impl Fn(&str) + 'static) {
        self.imp().on_title.replace(Some(Box::new(f)));
    }

    /// Call `f` for each shell-integration mark (OSC 133) the program sends, as it arrives:
    /// `"A"` prompt, `"B"` input, `"C"` command running, `"D;<exit code>"` command ended.
    pub fn connect_shell_mark(&self, f: impl Fn(&str) + 'static) {
        self.imp().on_mark.replace(Some(Box::new(f)));
    }

    /// Call `f` with the pointer position (widget pixels) when the secondary button is clicked
    /// and the program is not handling the mouse itself: the place for a context menu.
    pub fn connect_context_menu(&self, f: impl Fn(f64, f64) + 'static) {
        self.imp().on_menu.replace(Some(Box::new(f)));
    }

    /// Whether any text is selected.
    pub fn has_selection(&self) -> bool {
        self.imp().selection.get().is_some()
    }

    /// Call `f` when the terminal receives keyboard focus.
    pub fn connect_focused(&self, f: impl Fn() + 'static) {
        self.imp().on_focus.replace(Some(Box::new(f)));
    }

    /// Current grid size as (rows, columns).
    pub fn grid(&self) -> (usize, usize) {
        self.imp().grid.get()
    }

    /// The title the program set (OSC 0/2); empty if it never set one.
    pub fn title(&self) -> String {
        self.imp().title.borrow().clone()
    }

    /// The folder on this machine that the pane is in, for opening a new pane or an agent's
    /// session in the same place: what the shell reports (OSC 7), which follows a shell inside
    /// another program, when it names a folder that exists here; else the directory of the
    /// process we started, read from the kernel (`None` once it has exited).
    pub fn working_directory(&self) -> Option<PathBuf> {
        let here = glib::host_name();
        let reported = self.with_emulator(|e| e.reported_directory()).flatten();
        if let Some((host, path)) = reported
            && (host.is_empty() || host == "localhost" || host.eq_ignore_ascii_case(&here))
            && path.is_dir()
        {
            return Some(path);
        }
        let pid = self.imp().session.borrow().as_ref()?.backend.process_id()?;
        std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }

    /// The machine and the folder the shell last said it is in (OSC 7), whatever machine that
    /// is: for a pane whose program is a connection to another one. The machine's name is
    /// empty when the shell gave none.
    pub fn reported_directory(&self) -> Option<(String, PathBuf)> {
        self.with_emulator(|e| e.reported_directory()).flatten()
    }

    /// The folder to name the pane by: where the shell says it is, on whatever machine, else
    /// as [`working_directory`](Self::working_directory).
    pub fn shown_directory(&self) -> Option<PathBuf> {
        self.with_emulator(|e| e.reported_directory()).flatten().map(|(_, path)| path).or_else(|| self.working_directory())
    }

    /// Select what a command printed: going back, the output above the selection (the newest
    /// output of all when nothing is selected); going forward, the next one below it. The view
    /// scrolls to show where it starts. Needs the shell's prompt marks; returns false when
    /// there is no such output.
    pub fn select_output(&self, forward: bool) -> bool {
        let from = match self.imp().selection.get() {
            Some((a, b)) => a.min(b).row,
            None if forward => return false,
            None => i64::MAX,
        };
        let block = self.with_emulator(|e| e.output_from(from, forward)).flatten();
        self.select_output_of(block)
    }

    /// Select what the command at a place in the widget printed (widget pixels, as the context
    /// menu gets them). Returns false when that row belongs to no command, or to one that
    /// printed nothing.
    pub fn select_output_at(&self, x: f64, y: f64) -> bool {
        let row = self.point_at(x, y).row;
        let block = self.with_emulator(|e| e.command_at(row)).flatten();
        self.select_output_of(block)
    }

    /// Whether [`select_output_at`](Self::select_output_at) would find something to select.
    pub fn has_output_at(&self, x: f64, y: f64) -> bool {
        let row = self.point_at(x, y).row;
        self.with_emulator(|e| e.command_at(row)).flatten().is_some_and(|block| block.output_span.is_some())
    }

    fn select_output_of(&self, block: Option<st_core::CommandBlock>) -> bool {
        let Some((first, last)) = block.and_then(|block| block.output_span) else { return false };
        self.set_selection(Some((first, last)));
        self.selection_to_primary();
        // Show the start of the output, with its command line above it, unless all of it shows.
        let top = self.view_top();
        let rows = self.imp().grid.get().0 as i64;
        if (first.row < top || last.row >= top + rows)
            && let Some(live_top) = self.with_emulator(|e| e.top_row(0))
        {
            self.scroll_to_back((live_top - (first.row - 1)).max(0) as usize);
        }
        true
    }

    /// The pane's id in the control protocol (`session_id`): a GUID, also given to the program
    /// as `$SMARTERTERM_PANE`.
    pub fn id(&self) -> String {
        self.imp().id.borrow().clone()
    }

    /// Name of the profile the terminal was opened with.
    pub fn profile(&self) -> String {
        self.imp().profile.borrow().clone()
    }

    /// Process id of the program that was started in the pane.
    pub fn process_id(&self) -> Option<u32> {
        self.imp().session.borrow().as_ref()?.backend.process_id()
    }

    /// The program's exit code, once it has ended.
    pub fn exit_code(&self) -> Option<u32> {
        self.imp().exit_code.get()
    }

    /// How the last command in the shell ended, if the shell reports that (shell integration):
    /// its exit code, or `None` while a command is running or before the first one has ended.
    pub fn last_command_exit_code(&self) -> Option<i32> {
        self.imp().last_command.get()
    }

    /// Whether the shell has said a command is running (shell integration). False for a
    /// shell that reports nothing.
    pub fn command_running(&self) -> bool {
        self.imp().running.get()
    }

    /// The last `max_lines` lines of output as plain text, history included.
    pub fn tail_text(&self, max_lines: usize) -> String {
        self.with_emulator(|e| e.tail_text(max_lines)).unwrap_or_default()
    }

    /// The most recent command that has ended, as the screen shows it: its prompt and command
    /// line, then what it printed. `None` when the shell sends no prompt marks or nothing has
    /// been run yet.
    pub fn last_command_text(&self) -> Option<String> {
        let last_col = self.imp().grid.get().1.saturating_sub(1);
        self.with_emulator(|e| {
            let block = e.last_command()?;
            Some(e.text_between(Point { row: block.prompt_row, col: 0 }, Point { row: block.last_row, col: last_col }))
        })
        .flatten()
    }

    /// The exit code of the command [`last_command_text`](Self::last_command_text) shows, when
    /// the shell reported one and the terminal still knows which command it belongs to.
    pub fn last_command_ended_with(&self) -> Option<i32> {
        self.with_emulator(|e| e.last_command()?.exit_code).flatten()
    }

    /// Send text to the program as if it had been typed (a carriage return is Enter).
    pub fn send_text(&self, text: &str) {
        self.text_typed(text);
    }

    /// Turn read-only mode on or off: while it is on, nothing typed, pasted, dropped or sent
    /// reaches the program, and a pill at the top says so.
    pub fn set_read_only(&self, on: bool) {
        self.imp().read_only.set(on);
        self.queue_draw();
    }

    pub fn is_read_only(&self) -> bool {
        self.imp().read_only.get()
    }

    /// Call `f` when input is turned away because the pane is read-only.
    pub fn connect_refused(&self, f: impl Fn() + 'static) {
        self.imp().on_refused.replace(Some(Box::new(f)));
    }

    /// Whether input may reach the program; says so to whoever listens when it may not.
    fn accepts_input(&self) -> bool {
        if !self.imp().read_only.get() {
            return true;
        }
        if let Some(f) = self.imp().on_refused.borrow().as_ref() {
            f();
        }
        false
    }

    /// How much of the background colour is drawn now, from 0 to 1.
    pub fn opacity(&self) -> f32 {
        self.imp().opacity.get()
    }

    /// Change how much of the background colour is drawn, in percent: by `amount` with
    /// `relative`, else to it. Returns the new opacity, from 0 to 100. The pane keeps it while
    /// it has the keyboard and after; a look of its own for without the keyboard keeps its own.
    pub fn adjust_opacity(&self, amount: i32, relative: bool) -> u8 {
        let imp = self.imp();
        let now = (imp.opacity.get() * 100.0).round() as i32;
        let wanted = if relative { now + amount } else { amount }.clamp(0, 100);
        let value = wanted as f32 / 100.0;
        if let Some(looks) = imp.looks.borrow_mut().as_mut() {
            looks.2 = value;
        }
        let unfocused_own = imp.looks.borrow().as_ref().is_some_and(|looks| looks.3.is_some());
        if imp.focused.get() || !unfocused_own {
            imp.opacity.set(value);
        }
        self.queue_draw();
        wanted as u8
    }

    /// Call `f` when the pane's opacity was changed from the pane itself (Ctrl+Shift+wheel).
    pub fn connect_opacity_changed(&self, f: impl Fn() + 'static) {
        self.imp().on_opacity.replace(Some(Box::new(f)));
    }

    /// Put the selected text on the clipboard: as plain text, and with `copy_html` and
    /// `copy_rtf` also as HTML and as Rich Text Format that keep its look, for whatever it is
    /// pasted into to choose. Does nothing without a selection.
    pub fn copy_selection(&self) {
        // A copy is what mark mode is for: it ends with it.
        let marking = self.imp().mark.take().is_some();
        let Some(text) = self.selected_text() else { return };
        let bytes = |kind: &str, text: String| gdk::ContentProvider::for_bytes(kind, &glib::Bytes::from_owned(text.into_bytes()));
        let mut offered = Vec::new();
        if let Some(html) = self.selected_html().filter(|_| self.imp().copy_html.get()) {
            offered.push(bytes("text/html", html));
        }
        if let Some(rtf) = self.selected_rtf().filter(|_| self.imp().copy_rtf.get()) {
            // Both names are in use for it; a program asks for the one it knows.
            offered.push(bytes("text/rtf", rtf.clone()));
            offered.push(bytes("application/rtf", rtf));
        }
        if offered.is_empty() {
            self.clipboard().set_text(&text);
        } else {
            offered.push(gdk::ContentProvider::for_value(&text.to_value()));
            if self.clipboard().set_content(Some(&gdk::ContentProvider::new_union(&offered))).is_err() {
                self.clipboard().set_text(&text);
            }
        }
        if marking {
            self.set_selection(None);
            self.queue_draw();
        }
    }

    /// Take the picture behind the text from the options: loaded when it is new, kept when
    /// it is the same file as before.
    fn set_background(&self, wanted: Option<&Background>) {
        let imp = self.imp();
        let same_file = imp.background.borrow().as_ref().map(|(had, _)| had.path.clone()) == wanted.map(|wanted| wanted.path.clone());
        let texture = match (wanted, same_file) {
            (Some(_), true) => imp.background.borrow().as_ref().and_then(|(_, texture)| texture.clone()),
            (Some(wanted), false) => match gdk::Texture::from_filename(&wanted.path) {
                Ok(texture) => Some(texture),
                Err(err) => {
                    eprintln!("smarterterm: the background image {} is not used: {err}", wanted.path.display());
                    None
                }
            },
            (None, _) => None,
        };
        imp.background.replace(wanted.map(|wanted| (wanted.clone(), texture)));
        self.queue_draw();
    }

    /// The selection as HTML that keeps its colours and styles. A block has none: its rows are
    /// pieces of lines, which only plain text says rightly.
    pub fn selected_html(&self) -> Option<String> {
        if self.imp().block.get() {
            return None;
        }
        let (a, b) = self.imp().selection.get()?;
        let family = self.imp().font_family.borrow().clone();
        self.with_emulator(|e| e.html_between(a, b, &family))
    }

    /// The selection as Rich Text Format, with the looks [`selected_html`](Self::selected_html)
    /// keeps, in the font's size as it was set (not as zoomed). None for a block, as there.
    pub fn selected_rtf(&self) -> Option<String> {
        if self.imp().block.get() {
            return None;
        }
        let (a, b) = self.imp().selection.get()?;
        let family = self.imp().font_family.borrow().clone();
        let half_points = (self.imp().base_font_size.get().max(0) as u32 * 2) / pango::SCALE as u32;
        self.with_emulator(|e| e.rtf_between(a, b, &family, half_points))
    }

    /// Paste the clipboard into the program.
    pub fn paste_clipboard(&self) {
        self.paste_from(&self.clipboard());
    }

    /// Change the font size by `points`. The window keeps its size; the grid gets more or
    /// fewer cells.
    pub fn adjust_font_size(&self, points: i32) {
        if points != 0 {
            self.zoom(points);
        }
    }

    /// Return to the profile's font size.
    pub fn reset_font_size(&self) {
        self.zoom(0);
    }

    /// Find `query` in the terminal's text, history included, highlight every match and show
    /// the one nearest the bottom of the view. `Err` is a message about the query itself (a
    /// regular expression that does not parse).
    pub fn search(&self, query: &SearchQuery) -> Result<SearchStatus, String> {
        let matches = self.find(query)?;
        // Start from the newest match that is not below what is on screen.
        let bottom = self.view_top() + self.imp().grid.get().0 as i64 - 1;
        let current = matches.iter().rposition(|m| m.start.row <= bottom).or(matches.len().checked_sub(1));
        Ok(self.show_search(Search { query: query.clone(), matches, current }))
    }

    /// Move to the next match (towards newer output) or the previous one, wrapping round at
    /// the ends. The text is searched again first, since the program may have printed more.
    /// `None` when no search is showing.
    pub fn search_step(&self, forward: bool) -> Option<SearchStatus> {
        let (query, at) = {
            let search = self.imp().search.borrow();
            let search = search.as_ref()?;
            (search.query.clone(), search.current.and_then(|i| search.matches.get(i)).map(|m| m.start))
        };
        let matches = self.find(&query).ok()?;
        let current = match (at, matches.len()) {
            (_, 0) => None,
            (None, n) => Some(if forward { 0 } else { n - 1 }),
            (Some(at), n) => Some(if forward {
                matches.iter().position(|m| m.start > at).unwrap_or(0)
            } else {
                matches.iter().rposition(|m| m.start < at).unwrap_or(n - 1)
            }),
        };
        Some(self.show_search(Search { query, matches, current }))
    }

    /// Remove the search highlights.
    pub fn clear_search(&self) {
        if self.imp().search.take().is_some() {
            self.queue_draw();
        }
    }

    /// Scroll so that the prompt above the view (or, going forward, the next one below its top)
    /// is the first row. Needs the shell's prompt marks; returns false when there is no such
    /// prompt. Going forward past the last prompt returns to the live screen.
    pub fn jump_to_prompt(&self, forward: bool) -> bool {
        let top = self.view_top();
        let Some((prompts, live_top)) = self.with_emulator(|e| (e.prompts(), e.top_row(0))) else { return false };
        let target = if forward {
            prompts.iter().copied().find(|row| *row > top)
        } else {
            prompts.iter().copied().rfind(|row| *row < top)
        };
        match target {
            Some(row) => self.scroll_to_back((live_top - row).max(0) as usize),
            None if forward && self.imp().scrolled_back.get() > 0 => self.scroll_to_back(0),
            None => return false,
        }
        true
    }

    /// Scroll so that the failed command above the view's top (or, going forward, the next one
    /// below it) starts the view. Returns false when there is none that way.
    pub fn jump_to_failed_command(&self, forward: bool) -> bool {
        self.refresh_failed();
        let top = self.view_top();
        let Some(live_top) = self.with_emulator(|e| e.top_row(0)) else { return false };
        let failed = self.imp().failed.borrow();
        let target = if forward {
            failed.iter().map(|f| f.first_row).find(|row| *row > top)
        } else {
            failed.iter().map(|f| f.first_row).rfind(|row| *row < top)
        };
        drop(failed);
        let Some(row) = target else { return false };
        self.scroll_to_back((live_top - row).max(0) as usize);
        true
    }

    /// The commands marked as failed, oldest first, with the rows they cover.
    pub fn failed_commands(&self) -> Vec<FailedCommand> {
        self.imp().failed.borrow().clone()
    }

    /// Read again which commands failed: after a prompt, a resize, new options.
    fn refresh_failed(&self) {
        let imp = self.imp();
        let failed = if imp.mark_failed.get() { self.with_emulator(|e| e.failed_commands()).unwrap_or_default() } else { Vec::new() };
        if *imp.failed.borrow() != failed {
            imp.failed.replace(failed);
            self.queue_draw();
        }
    }

    /// Scroll the history by lines; positive is towards older output.
    pub fn scroll_lines(&self, lines: isize) {
        self.scroll_by(lines);
    }

    /// Scroll the history by screenfuls; positive is towards older output.
    pub fn scroll_pages(&self, pages: isize) {
        let page = self.imp().grid.get().0.saturating_sub(1).max(1) as isize;
        self.scroll_by(pages.saturating_mul(page));
    }

    /// Select everything: the history and the screen.
    pub fn select_all(&self) {
        let imp = self.imp();
        let (rows, cols) = imp.grid.get();
        let Some((first, live_top)) = self.with_emulator(|e| (e.top_row(e.scrollback_len()), e.top_row(0))) else { return };
        let last = live_top + rows as i64 - 1;
        self.set_selection(Some((Point { row: first, col: 0 }, Point { row: last, col: cols.saturating_sub(1) })));
        self.selection_to_primary();
    }

    /// Empty the screen and the history, and ask the program to draw itself again (a shell
    /// redraws its prompt on Ctrl+L).
    pub fn clear_buffer(&self) {
        let imp = self.imp();
        if let Some(session) = imp.session.borrow_mut().as_mut() {
            session.emulator.feed(b"\x1b[H\x1b[2J\x1b[3J");
        }
        imp.selection.set(None);
        imp.search.take();
        imp.failed.take();
        self.queue_accessible_text();
        self.text_typed("\x0c");
    }

    pub fn scroll_to_top(&self) {
        self.scroll_by(isize::MAX);
    }

    pub fn scroll_to_bottom(&self) {
        self.scroll_by(isize::MIN);
    }

    /// Whether the terminal should stay on screen now that its program has ended with `code`:
    /// what the profile asked for, unless the program was stopped on purpose.
    pub fn stays_open_after(&self, code: u32) -> bool {
        let imp = self.imp();
        !imp.killed.get()
            && match imp.keep_open.get() {
                KeepOpen::OnFailure => code != 0,
                KeepOpen::Never => false,
                KeepOpen::Always => true,
            }
    }

    /// Say under the program's last output that it has ended, and from now on wait for Enter
    /// (or Ctrl+D), which calls what [`connect_dismissed`](Self::connect_dismissed) was given.
    pub fn show_ended(&self, code: u32) {
        self.show_gone(&format!("process exited with code {code}"));
    }

    /// The commands run in this pane that the terminal still knows of (the shell reports them:
    /// shell integration), the latest first, each once, at most `most` of them.
    pub fn recent_commands(&self, most: usize) -> Vec<String> {
        self.with_emulator(|emulator| {
            let mut commands: Vec<String> = Vec::new();
            for row in emulator.prompts().into_iter().rev() {
                let Some(command) = emulator.command_at(row).map(|block| block.command.trim().to_string()) else { continue };
                if !command.is_empty() && !commands.contains(&command) {
                    commands.push(command);
                    if commands.len() >= most {
                        break;
                    }
                }
            }
            commands
        })
        .unwrap_or_default()
    }

    /// Whether the keyboard is selecting text ([`toggle_mark_mode`](Self::toggle_mark_mode)).
    pub fn mark_mode(&self) -> bool {
        self.imp().mark.get().is_some()
    }

    /// Enter mark mode, in which the keyboard selects text, or leave it. The mark starts at
    /// the program's cursor. Arrows, Home, End, Page Up and Page Down move it (with Ctrl, Home
    /// and End go to the start and end of everything); with Shift they stretch the selection
    /// from where it began. Ctrl+A selects everything. Enter or Ctrl+C copies the selection and
    /// leaves; Escape leaves without copying. Anything typed leaves and is typed.
    pub fn toggle_mark_mode(&self) {
        let imp = self.imp();
        if imp.mark.take().is_some() {
            self.set_selection(None);
        } else if !imp.ended.get() && !imp.control.get() {
            let Some((cursor, live_top)) = self.with_emulator(|e| (e.cursor(), e.top_row(0))) else { return };
            let start = Point { row: live_top + cursor.y as i64, col: cursor.x.min(imp.grid.get().1.saturating_sub(1)) };
            imp.mark.set(Some((start, start)));
            self.set_selection(Some((start, start)));
        }
        self.queue_draw();
    }

    /// A key in mark mode. Every key is taken: none reaches the program.
    fn mark_key(&self, keyval: gdk::Key, mods: Modifiers) {
        let imp = self.imp();
        let Some((mut anchor, mut head)) = imp.mark.get() else { return };
        let (rows, cols) = imp.grid.get();
        let Some((first_row, live_top)) = self.with_emulator(|e| (e.top_row(e.scrollback_len()), e.top_row(0))) else { return };
        let (last_row, last_col) = (live_top + rows as i64 - 1, cols.saturating_sub(1));
        let page = rows.max(2) as i64 - 1;
        match keyval {
            gdk::Key::Escape => return self.toggle_mark_mode(),
            gdk::Key::Return | gdk::Key::KP_Enter => {
                self.copy_selection();
                return;
            }
            gdk::Key::c | gdk::Key::C if mods.ctrl => {
                self.copy_selection();
                return;
            }
            gdk::Key::a | gdk::Key::A if mods.ctrl => {
                anchor = Point { row: first_row, col: 0 };
                head = Point { row: last_row, col: last_col };
                imp.mark.set(Some((anchor, head)));
                self.set_selection(Some((anchor, head)));
                self.selection_to_primary();
                return;
            }
            gdk::Key::Left | gdk::Key::KP_Left => {
                if head.col > 0 {
                    head.col -= 1;
                } else if head.row > first_row {
                    head = Point { row: head.row - 1, col: last_col };
                }
            }
            gdk::Key::Right | gdk::Key::KP_Right => {
                if head.col < last_col {
                    head.col += 1;
                } else if head.row < last_row {
                    head = Point { row: head.row + 1, col: 0 };
                }
            }
            gdk::Key::Up | gdk::Key::KP_Up => head.row = (head.row - 1).max(first_row),
            gdk::Key::Down | gdk::Key::KP_Down => head.row = (head.row + 1).min(last_row),
            gdk::Key::Page_Up | gdk::Key::KP_Page_Up => head.row = (head.row - page).max(first_row),
            gdk::Key::Page_Down | gdk::Key::KP_Page_Down => head.row = (head.row + page).min(last_row),
            gdk::Key::Home | gdk::Key::KP_Home if mods.ctrl => head = Point { row: first_row, col: 0 },
            gdk::Key::End | gdk::Key::KP_End if mods.ctrl => head = Point { row: last_row, col: last_col },
            gdk::Key::Home | gdk::Key::KP_Home => head.col = 0,
            gdk::Key::End | gdk::Key::KP_End => head.col = last_col,
            _ => return,
        }
        // Without Shift the mark only moves: the selection is the cell it is on.
        if !mods.shift {
            anchor = head;
        }
        imp.mark.set(Some((anchor, head)));
        self.set_selection(Some((anchor, head)));
        self.selection_to_primary();
        self.reveal_row(head.row);
    }

    /// Show `text` in a small pill at the top right corner of the pane, over its contents, or
    /// take the pill away with `None`. The window uses it to mark the pane an agent is looking at.
    pub fn set_badge(&self, text: Option<&str>) {
        if self.imp().badge.borrow().as_deref() != text {
            self.imp().badge.replace(text.map(str::to_string));
            self.queue_draw();
        }
    }

    /// The pill's word, while there is one.
    pub fn badge(&self) -> Option<String> {
        self.imp().badge.borrow().clone()
    }

    fn paint_badge(&self, snapshot: &gtk::Snapshot, text: &str) {
        let layout = self.create_pango_layout(Some(text));
        let mut font = pango::FontDescription::from_string("Sans Bold");
        font.set_absolute_size(11.0 * f64::from(pango::SCALE));
        layout.set_font_description(Some(&font));
        let (text_width, text_height) = layout.pixel_size();
        let (pad_x, pad_y, margin) = (8.0, 3.0, 6.0);
        let (width, height) = (text_width as f32 + 2.0 * pad_x, text_height as f32 + 2.0 * pad_y);
        // Left of the scrollbar, where there is one.
        let right = self.width() as f32 - if self.imp().show_scrollbar.get() { 16.0 } else { 0.0 };
        let area = gtk::graphene::Rect::new(right - margin - width, margin, width, height);
        let pill = gtk::gsk::RoundedRect::from_rect(area, height / 2.0);
        snapshot.push_rounded_clip(&pill);
        snapshot.append_color(&gdk::RGBA::new(0.21, 0.52, 0.89, 0.92), &area);
        snapshot.pop();
        snapshot.save();
        snapshot.translate(&gtk::graphene::Point::new(area.x() + pad_x, area.y() + pad_y));
        snapshot.append_layout(&layout, &gdk::RGBA::WHITE);
        snapshot.restore();
    }

    /// Like [`show_ended`](Self::show_ended), for a program that runs on but is no longer
    /// shown here: another window took its session.
    pub fn show_taken(&self) {
        self.show_gone("this session is now shown in another window; its program runs on there");
    }

    fn show_gone(&self, why: &str) {
        let imp = self.imp();
        imp.ended.set(true);
        let notice = format!("\r\n\x1b[0;2m[{why}]\r\nPress Enter to close this pane.\x1b[0m");
        if let Some(session) = imp.session.borrow_mut().as_mut() {
            session.emulator.feed(notice.as_bytes());
        }
        imp.scrolled_back.set(0);
        self.queue_draw();
    }

    /// Call `f` when the program wants the user's attention: with a notification's title and
    /// text (OSC 9, OSC 777; the title is empty if it gave none), or with `None` for the bell.
    pub fn connect_attention(&self, f: impl Fn(Option<(&str, &str)>) + 'static) {
        self.imp().on_attention.replace(Some(Box::new(f)));
    }

    /// What the program last said it is doing (OSC 7501), if it reports that.
    pub fn program_status(&self) -> Option<ProgramStatus> {
        self.imp().status.borrow().clone()
    }

    /// The user has seen how the program's work ended: a "done" or "error" report is dropped,
    /// one of work still going on stays. Returns whether anything changed.
    pub fn acknowledge_status(&self) -> bool {
        let ended = matches!(
            self.imp().status.borrow().as_ref().map(|status| status.state),
            Some(ProgramState::Done | ProgramState::Error)
        );
        if ended {
            self.imp().status.replace(None);
        }
        ended
    }

    /// Call `f` when the program reports a new state; [`program_status`](Self::program_status) has it.
    pub fn connect_status_changed(&self, f: impl Fn() + 'static) {
        self.imp().on_status.replace(Some(Box::new(f)));
    }

    /// Call `f` when a terminal whose program has ended is dismissed with Enter or Ctrl+D.
    pub fn connect_dismissed(&self, f: impl Fn() + 'static) {
        self.imp().on_dismiss.replace(Some(Box::new(f)));
    }

    /// Stop the program. Its exit is then reported through [`connect_exited`](Self::connect_exited).
    pub fn kill(&self) {
        self.imp().killed.set(true);
        if let Some(session) = self.imp().session.borrow_mut().as_mut() {
            session.backend.kill();
        }
    }

    /// Run `f` on the emulator, if a program is attached.
    fn with_emulator<R>(&self, f: impl FnOnce(&mut Emulator) -> R) -> Option<R> {
        self.imp().session.borrow_mut().as_mut().map(|s| f(&mut s.emulator))
    }

    fn cell_metrics(&self) -> CellMetrics {
        let imp = self.imp();
        if let Some(m) = imp.metrics.get() {
            return m;
        }
        let font = imp.font.borrow();
        let metrics = self.pango_context().metrics(Some(&font), None);
        let scale = pango::SCALE as f32;
        let advance = metrics.approximate_digit_width();
        let width = (advance as f32 / scale).ceil().max(1.0);
        let height = (metrics.height() as f32 / scale).ceil().max(1.0);
        // Centre the font's own line box in the cell, then measure down to its baseline.
        let line_box = (metrics.ascent() + metrics.descent()) as f32 / scale;
        let baseline = ((height - line_box) / 2.0 + metrics.ascent() as f32 / scale).round();
        let m = CellMetrics {
            width,
            height,
            baseline,
            letter_spacing: (width * scale) as i32 - advance,
        };
        imp.metrics.set(Some(m));
        m
    }

    /// Work out how many cells fit in the widget and tell the emulator and the program.
    fn fit_grid(&self, width: i32, height: i32) {
        let imp = self.imp();
        let m = self.cell_metrics();
        let pad = imp.padding.get();
        let width = width - self.scrollbar_room();
        let (width, height) = (width as f32 - pad.left - pad.right, height as f32 - pad.top - pad.bottom);
        // A terminal whose size is decided elsewhere keeps it whatever room the widget has.
        let (rows, cols) = imp.fixed_grid.get().unwrap_or((
            ((height / m.height).floor() as usize).max(1),
            ((width / m.width).floor() as usize).max(2),
        ));
        if imp.grid.replace((rows, cols)) == (rows, cols) {
            return;
        }
        // Resizing rewraps lines, so the selected cells no longer hold the same text.
        imp.selection.set(None);
        if let Some(session) = imp.session.borrow_mut().as_mut() {
            session.emulator.resize(grid_size(rows, cols, m));
            session.backend.resize(pty_geometry(rows, cols, m));
        }
        // Rewrapped lines move the blocks.
        self.refresh_failed();
        // And they are another text to a screen reader, without a selection.
        self.queue_accessible_text();
    }

    /// Change the font size by `points`; 0 restores the profile's size.
    fn zoom(&self, points: i32) {
        let imp = self.imp();
        {
            let mut font = imp.font.borrow_mut();
            let size = match points {
                0 => imp.base_font_size.get(),
                _ => (font.size() + points * pango::SCALE)
                    .clamp(MIN_FONT_PT * pango::SCALE, MAX_FONT_PT * pango::SCALE),
            };
            if size == font.size() {
                return;
            }
            font.set_size(size);
        }
        imp.metrics.set(None);
        imp.rows.borrow_mut().clear();
        // Force a refit: the cell count changes although the widget size does not.
        imp.grid.set((0, 0));
        self.fit_grid(self.width(), self.height());
        self.queue_draw();
    }

    /// Read the program's output on a thread and feed it to the emulator on the main loop.
    fn start_reading(&self, mut output: Box<dyn Read + Send>) {
        // Bounded, so a program that prints faster than we can parse is slowed down by the
        // kernel's PTY buffer instead of filling memory.
        let (tx, rx) = async_channel::bounded::<Chunk>(32);
        let switch = Arc::clone(&self.imp().switch);
        std::thread::Builder::new()
            .name("pty-reader".into())
            .spawn(move || {
                let mut buf = vec![0u8; 64 * 1024];
                let mut gate = Gate::new();
                // Where a control-mode client's output goes while it runs.
                let mut client: Option<std::io::PipeWriter> = None;
                // Reading fails with EIO once the program has exited.
                while let Ok(n) = output.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    if switch.abandon.swap(false, Ordering::SeqCst) && gate.abandon() {
                        client = None;
                    }
                    if !gate.in_control_mode() && !switch.enabled.load(Ordering::SeqCst) {
                        if tx.send_blocking(Chunk::Output(buf[..n].to_vec())).is_err() {
                            break;
                        }
                        continue;
                    }
                    let mut screen = Vec::new();
                    let mut chunks = Vec::new();
                    for piece in gate.split(&buf[..n]) {
                        match piece {
                            Piece::Terminal(bytes) => screen.extend_from_slice(bytes),
                            Piece::Started => {
                                if !screen.is_empty() {
                                    chunks.push(Chunk::Output(std::mem::take(&mut screen)));
                                }
                                if let Ok((reader, writer)) = std::io::pipe() {
                                    client = Some(writer);
                                    chunks.push(Chunk::ControlStarted(reader));
                                }
                            }
                            // Protocol nobody reads any more (the client was let go) is dropped
                            // until its end, rather than shown.
                            Piece::Control(bytes) => {
                                if client.as_mut().is_some_and(|client| client.write_all(bytes).is_err()) {
                                    client = None;
                                }
                            }
                            Piece::Ended => {
                                client = None;
                                if !screen.is_empty() {
                                    chunks.push(Chunk::Output(std::mem::take(&mut screen)));
                                }
                                chunks.push(Chunk::ControlEnded);
                            }
                        }
                    }
                    if !screen.is_empty() {
                        chunks.push(Chunk::Output(screen));
                    }
                    if chunks.into_iter().any(|chunk| tx.send_blocking(chunk).is_err()) {
                        break;
                    }
                }
            })
            .expect("spawning the PTY reader thread");

        let view = self.downgrade();
        glib::spawn_future_local(async move {
            while let Ok(chunk) = rx.recv().await {
                let Some(view) = view.upgrade() else { return };
                let mut next = Some(chunk);
                while let Some(chunk) = next.take() {
                    next = match chunk {
                        Chunk::Output(bytes) => view.feed(&bytes, &rx),
                        Chunk::ControlStarted(reader) => {
                            view.control_started(reader);
                            None
                        }
                        Chunk::ControlEnded => {
                            view.control_ended();
                            None
                        }
                    };
                }
            }
            if let Some(view) = view.upgrade() {
                view.program_exited();
            }
        });
    }

    fn control_started(&self, reader: std::io::PipeReader) {
        let imp = self.imp();
        let Some(input) = imp.program_input.borrow().clone() else { return };
        input.hold(true);
        imp.control.set(true);
        let client = ControlClient { output: Box::new(reader), input: Box::new(input.for_client()) };
        if let Some(f) = imp.on_control.borrow().as_ref() {
            f(ControlEvent::Started(client));
        }
    }

    fn control_ended(&self) {
        let imp = self.imp();
        if !imp.control.replace(false) {
            return;
        }
        if let Some(input) = imp.program_input.borrow().as_ref() {
            input.hold(false);
        }
        if let Some(f) = imp.on_control.borrow().as_ref() {
            f(ControlEvent::Ended);
        }
    }

    /// Show what tmux control-mode clients started by the program print to `f` instead of
    /// the screen (see [`ControlEvent`]). Without this, their protocol is shown as text.
    pub fn connect_control_mode(&self, f: impl Fn(ControlEvent) + 'static) {
        self.imp().on_control.replace(Some(Box::new(f)));
        self.imp().switch.enabled.store(true, Ordering::SeqCst);
    }

    /// Whether a control-mode client started from now on is noticed (with
    /// [`connect_control_mode`](Self::connect_control_mode) set); off, its protocol is shown as
    /// text. One that already runs carries on.
    pub fn set_control_mode_detection(&self, on: bool) {
        let imp = self.imp();
        imp.switch.enabled.store(on && imp.on_control.borrow().is_some(), Ordering::SeqCst);
    }

    /// Whether the program runs a tmux control-mode client.
    pub fn in_control_mode(&self) -> bool {
        self.imp().control.get()
    }

    /// Take the terminal back from a control-mode client that has not said it ended, as
    /// when the connection to it broke: what the program prints next is shown again, and the
    /// keyboard reaches it. No [`ControlEvent::Ended`] follows.
    pub fn leave_control_mode(&self) {
        let imp = self.imp();
        if !imp.control.replace(false) {
            return;
        }
        imp.switch.abandon.store(true, Ordering::SeqCst);
        if let Some(input) = imp.program_input.borrow().as_ref() {
            input.hold(false);
        }
    }

    /// Feed output to the emulator, with whatever more is already waiting. Something other
    /// than output that was found waiting is returned, to be handled next.
    fn feed(&self, first: &[u8], rx: &async_channel::Receiver<Chunk>) -> Option<Chunk> {
        let imp = self.imp();
        let mut held = None;
        let (new_title, moved, marks, requests) = {
            let mut session = imp.session.borrow_mut();
            let session = session.as_mut()?;
            session.emulator.feed(first);
            // Take whatever else is already waiting, up to a time budget, so that a flood of
            // output costs one repaint per budget instead of one per chunk.
            let started = Instant::now();
            while started.elapsed() < FEED_BUDGET {
                match rx.try_recv() {
                    Ok(Chunk::Output(chunk)) => session.emulator.feed(&chunk),
                    Ok(other) => {
                        held = Some(other);
                        break;
                    }
                    Err(_) => break,
                }
            }
            let title = session.emulator.title();
            let new_title = (title != imp.title.borrow().as_str()).then(|| title.to_string());
            let directory = session.emulator.working_directory();
            let moved = directory != *imp.directory.borrow();
            if moved {
                imp.directory.replace(directory);
            }
            (new_title, moved, session.emulator.take_shell_marks(), session.emulator.take_requests())
        };
        for request in requests {
            match request {
                // Programs may write the clipboard (OSC 52), which is how copying works from
                // vim or tmux over SSH; they are never given its contents.
                Request::SetClipboard { text, primary: false } => self.clipboard().set_text(&text),
                Request::SetClipboard { text, primary: true } => self.primary_clipboard().set_text(&text),
                Request::Notify { title, body } => {
                    if let Some(f) = imp.on_attention.borrow().as_ref() {
                        f(Some((title.as_deref().unwrap_or_default(), &body)));
                    }
                }
                Request::Status(status) => {
                    imp.status.replace(Some(status));
                    if let Some(f) = imp.on_status.borrow().as_ref() {
                        f();
                    }
                }
                Request::Bell => {
                    let behaviour = imp.behaviour.borrow().clone();
                    if behaviour.bell_sound {
                        self.error_bell();
                    }
                    if behaviour.bell_flash {
                        imp.flash_until.set(Some(Instant::now() + BELL_FLASH));
                        self.queue_draw();
                        self.redraw_in(BELL_FLASH);
                    }
                    if behaviour.bell_tells && let Some(f) = imp.on_attention.borrow().as_ref() {
                        f(None);
                    }
                }
            }
        }
        for mark in &marks {
            // Remember how the last command ended before telling anyone, so that a callback
            // asking for it gets the new answer.
            if mark == "C" {
                imp.last_command.set(None);
                imp.running.set(true);
            } else if let Some(code) = mark.strip_prefix("D;") {
                imp.last_command.set(code.parse().ok());
                imp.running.set(false);
            } else if mark == "A" {
                imp.running.set(false);
            }
            // From the end of the prompt until a command starts, what is typed is a command line.
            imp.typing_command.set(mark == "B");
            if let Some(f) = imp.on_mark.borrow().as_ref() {
                f(mark);
            }
        }
        // A new prompt ends the command before it, which is when it is known to have failed.
        if marks.iter().any(|mark| mark == "A") {
            self.refresh_failed();
        }
        if let Some(title) = &new_title {
            // Store it first: the callback may ask for `title()`.
            imp.title.replace(title.clone());
        }
        // A pane whose program sets no title is named by its folder, so a new folder counts.
        if (new_title.is_some() || moved)
            && let Some(f) = imp.on_title.borrow().as_ref()
        {
            f(&imp.title.borrow().clone());
        }
        // A selection marks text, not cells: once the program has changed that text, drop it.
        if let Some((a, b)) = imp.selection.get() {
            let now = self.with_emulator(|e| e.text_between(a, b)).unwrap_or_default();
            if now != *imp.selected.borrow() {
                imp.selection.set(None);
            }
        }
        self.queue_draw();
        self.queue_accessible_text();
        held
    }

    fn program_exited(&self) {
        let imp = self.imp();
        let code = imp
            .session
            .borrow_mut()
            .as_mut()
            .map(|s| s.backend.wait())
            .unwrap_or(1);
        imp.exit_code.set(Some(code));
        if let Some(f) = imp.on_exit.borrow().as_ref() {
            f(code);
        }
    }

    /// Toggle the cursor on a timer; it only repaints while a blinking cursor is on screen.
    fn start_blinking(&self) {
        let view = self.downgrade();
        glib::timeout_add_local(BLINK_INTERVAL, move || {
            let Some(view) = view.upgrade() else { return glib::ControlFlow::Break };
            let imp = view.imp();
            if imp.cursor_blinks.get() && imp.focused.get() {
                imp.blink_visible.set(!imp.blink_visible.get());
                view.queue_draw();
            } else if !imp.blink_visible.replace(true) {
                view.queue_draw();
            }
            glib::ControlFlow::Continue
        });
    }

    fn install_controllers(&self) {
        let imp = self.imp();

        // Keyboard, through an input method so that dead keys, compose sequences and
        // CJK input work. The input method reports finished text with "commit".
        imp.im.set_client_widget(Some(self));
        imp.im.connect_commit(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_, text| view.text_typed(text)
        ));
        imp.im.connect_preedit_changed(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |im| {
                let (text, _, _) = im.preedit_string();
                view.imp().preedit.replace(text.to_string());
                view.queue_draw();
            }
        ));
        let keys = gtk::EventControllerKey::new();
        keys.set_im_context(Some(&imp.im));
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, keyval, keycode, state| view.key_pressed(keyval, keycode, state)
        ));
        keys.connect_key_released(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_, _, keycode, state| view.key_released(keycode, state)
        ));
        self.add_controller(keys);

        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_| view.focus_changed(true)
        ));
        focus.connect_leave(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_| view.focus_changed(false)
        ));
        self.add_controller(focus);

        // Counts presses of the primary button: double click selects a word, triple a line.
        // GTK cancels this gesture as soon as the pointer moves, so it is not used for drags.
        let click = gtk::GestureClick::new();
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |gesture, n_press, x, y| {
                let mods = modifiers(gesture.current_event_state());
                view.primary_pressed(n_press, x, y, mods);
            }
        ));
        self.add_controller(click);

        // Press, drag and release of any button.
        let drag = gtk::GestureDrag::builder().button(0).build();
        drag.connect_drag_begin(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |gesture, x, y| {
                let button = match gesture.current_button() {
                    gdk::BUTTON_PRIMARY => MouseButton::Left,
                    gdk::BUTTON_MIDDLE => MouseButton::Middle,
                    gdk::BUTTON_SECONDARY => MouseButton::Right,
                    _ => return,
                };
                view.button_pressed(button, modifiers(gesture.current_event_state()), x, y);
            }
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_, dx, dy| view.button_dragged(dx, dy)
        ));
        drag.connect_drag_end(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_, _, _| view.button_released()
        ));
        self.add_controller(drag);

        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_, _, _| {
                // focusFollowMouse: only within a window that is in use, never taking the
                // keyboard from another program.
                let active = view.root().and_downcast::<gtk::Window>().is_some_and(|window| window.is_active());
                if active && view.imp().behaviour.borrow().focus_follows_mouse && !view.has_focus() {
                    view.grab_focus();
                }
            }
        ));
        motion.connect_motion(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_, x, y| view.pointer_moved(x, y)
        ));
        self.add_controller(motion);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll.connect_scroll(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |controller, _, dy| {
                view.wheel_turned(dy, modifiers(controller.current_event_state()));
                glib::Propagation::Stop
            }
        ));
        self.add_controller(scroll);

        // Files and text dragged onto the terminal are pasted: files as their paths.
        let drop = gtk::DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
        drop.set_types(&[gdk::FileList::static_type(), String::static_type()]);
        drop.connect_drop(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[upgrade_or]
            false,
            move |_, value, _, _| view.dropped(value)
        ));
        self.add_controller(drop);
    }

    /// Paste what was dropped on the terminal: the paths of files, quoted for a shell and
    /// each followed by a space so that several read as arguments, or text as it is.
    fn dropped(&self, value: &glib::Value) -> bool {
        let text = if let Ok(files) = value.get::<gdk::FileList>() {
            let paths: Vec<String> = files
                .files()
                .iter()
                .map(|file| match file.path() {
                    Some(path) => quote_for_shell(&path.to_string_lossy()),
                    None => quote_for_shell(&file.uri()),
                })
                .collect();
            if paths.is_empty() {
                return false;
            }
            let delimiter = self.imp().behaviour.borrow().drop_delimiter.clone();
            paths.join(&delimiter) + &delimiter
        } else if let Ok(text) = value.get::<String>() {
            text
        } else {
            return false;
        };
        self.grab_focus();
        if !self.accepts_input() {
            return false;
        }
        self.with_emulator(|e| e.paste(&text));
        self.input_started();
        true
    }

    fn focus_changed(&self, focused: bool) {
        let imp = self.imp();
        imp.focused.set(focused);
        imp.blink_visible.set(true);
        // Keys held while the focus goes elsewhere are let go there, out of our sight.
        imp.keys_down.borrow_mut().clear();
        if focused {
            imp.im.focus_in();
            if let Some(f) = imp.on_focus.borrow().as_ref() {
                f();
            }
        } else {
            imp.im.focus_out();
        }
        self.with_emulator(|e| e.set_focused(focused));
        if imp.looks.borrow().as_ref().is_some_and(|(_, _, _, unfocused)| unfocused.is_some()) {
            self.show_look();
        }
        self.queue_draw();
    }

    /// The cell under a position in widget pixels, as (column, row) of the visible grid.
    fn cell_at(&self, x: f64, y: f64) -> (usize, usize) {
        let m = self.cell_metrics();
        let pad = self.imp().padding.get();
        let (x, y) = (x - pad.left as f64, y - pad.top as f64);
        let (rows, cols) = self.imp().grid.get();
        let col = ((x / m.width as f64).floor().max(0.0) as usize).min(cols.saturating_sub(1));
        let row = ((y / m.height as f64).floor().max(0.0) as usize).min(rows.saturating_sub(1));
        (col, row)
    }

    /// The same cell as a position in the session, which stays valid while output scrolls.
    fn point_at(&self, x: f64, y: f64) -> Point {
        let (col, row) = self.cell_at(x, y);
        let scrolled_back = self.imp().scrolled_back.get();
        let top = self.with_emulator(|e| e.top_row(scrolled_back)).unwrap_or(0);
        Point { row: top + row as i64, col }
    }

    /// Whether mouse input belongs to the program right now. Holding Shift always gives it back
    /// to the terminal, so text can be selected inside vim or tmux.
    fn program_has_mouse(&self, mods: Modifiers) -> bool {
        !mods.shift && self.with_emulator(|e| e.wants_mouse()).unwrap_or(false)
    }

    fn set_selection(&self, selection: Option<(Point, Point)>) {
        let imp = self.imp();
        if selection.is_none() {
            imp.block.set(false);
        }
        let text = selection.and_then(|(a, b)| self.selection_text(a, b)).unwrap_or_default();
        imp.selected.replace(text);
        if imp.selection.replace(selection) != selection {
            self.queue_draw();
            // A screen reader is told of the new selection.
            self.queue_accessible_text();
        }
    }

    /// A click clears the selection, a double click selects a word, a triple click a line.
    fn primary_pressed(&self, n_press: i32, x: f64, y: f64, mods: Modifiers) {
        if self.program_has_mouse(mods) {
            return;
        }
        let at = self.point_at(x, y);
        // Ctrl+click follows a link: a hyperlink the program made, or an address in the text.
        if n_press == 1 && mods.ctrl {
            if let Some(uri) = self.with_emulator(|e| e.link_at(at)).flatten() {
                self.open_link(&uri);
            }
            return;
        }
        // A click starts afresh: what is dragged next is a block only if Alt is held then.
        self.imp().block.set(false);
        let selection = match n_press {
            1 => None,
            2 => {
                let delimiters = self.imp().behaviour.borrow().word_delimiters.clone();
                self.with_emulator(|e| e.word_at_with(at, delimiters.as_deref())).flatten()
            }
            _ => {
                let last_col = self.imp().grid.get().1.saturating_sub(1);
                Some((Point { col: 0, ..at }, Point { col: last_col, ..at }))
            }
        };
        self.set_selection(selection);
        self.selection_to_primary();
        self.copy_if_asked();
    }

    fn button_pressed(&self, button: MouseButton, mods: Modifiers, x: f64, y: f64) {
        self.grab_focus();
        let cell = self.cell_at(x, y);
        let reported = self.program_has_mouse(mods);
        if reported {
            self.with_emulator(|e| e.mouse(MouseAction::Press, Some(button), cell.0, cell.1, mods));
        } else if button == MouseButton::Middle {
            self.paste_from(&self.primary_clipboard());
        }
        let anchor = self.point_at(x, y);
        self.imp().press.set(Some(Press { button, mods, anchor, x, y, reported, cell }));
    }

    fn button_dragged(&self, dx: f64, dy: f64) {
        let imp = self.imp();
        let Some(mut press) = imp.press.get() else { return };
        let (x, y) = (press.x + dx, press.y + dy);
        if press.reported {
            let cell = self.cell_at(x, y);
            if cell != press.cell {
                press.cell = cell;
                imp.press.set(Some(press));
                self.with_emulator(|e| {
                    e.mouse(MouseAction::Move, Some(press.button), cell.0, cell.1, press.mods)
                });
            }
        } else if press.button == MouseButton::Left {
            let head = self.point_at(x, y);
            // Leaving the starting cell starts a selection; coming back keeps it (one cell wide).
            // With Alt held when the button went down, it is a block.
            if head != press.anchor || imp.selection.get().is_some() {
                imp.block.set(press.mods.alt);
                self.set_selection(Some((press.anchor, head)));
            }
            // Held beyond the top or bottom edge, the view scrolls and the selection follows.
            imp.drag_at.set(Some((x, y)));
            if (y < 0.0 || y >= f64::from(self.height())) && imp.autoscroll.borrow().is_none() {
                let view = self.downgrade();
                let timer = glib::timeout_add_local(AUTOSCROLL_EVERY, move || match view.upgrade() {
                    Some(view) if view.autoscroll() => glib::ControlFlow::Continue,
                    Some(view) => {
                        // Returning Break ends the timer; only forget it.
                        view.imp().autoscroll.take();
                        glib::ControlFlow::Break
                    }
                    None => glib::ControlFlow::Break,
                });
                imp.autoscroll.replace(Some(timer));
            }
        }
    }

    /// One step of scrolling during a drag. Returns false when there is nothing more to do:
    /// the button was released, or the pointer is back inside.
    fn autoscroll(&self) -> bool {
        let imp = self.imp();
        let (Some(press), Some((x, y))) = (imp.press.get(), imp.drag_at.get()) else { return false };
        let height = f64::from(self.height());
        let beyond = if y < 0.0 {
            y
        } else if y >= height {
            y - height + 1.0
        } else {
            return false;
        };
        // Faster the further out the pointer is: a line per step at the edge, up to ten.
        let lines = (1.0 + beyond.abs() / 20.0).min(10.0) as isize;
        self.scroll_by(if beyond < 0.0 { lines } else { -lines });
        self.set_selection(Some((press.anchor, self.point_at(x, y))));
        true
    }

    fn button_released(&self) {
        self.imp().drag_at.set(None);
        if let Some(timer) = self.imp().autoscroll.take() {
            timer.remove();
        }
        let Some(press) = self.imp().press.take() else { return };
        if press.reported {
            let (col, row) = press.cell;
            self.with_emulator(|e| {
                e.mouse(MouseAction::Release, Some(press.button), col, row, press.mods)
            });
        } else if press.button == MouseButton::Left {
            self.selection_to_primary();
            self.copy_if_asked();
            self.reposition_cursor(press);
        } else if press.button == MouseButton::Right
            && let Some(show_menu) = self.imp().on_menu.borrow().as_ref()
        {
            // On release: a menu opened on the press would take the pointer away in the middle
            // of the click.
            show_menu(press.x, press.y);
        }
    }

    /// Pointer movement with no button held; programs that track the pointer get it.
    fn pointer_moved(&self, x: f64, y: f64) {
        let imp = self.imp();
        let before = imp.pointer.replace((x, y));
        if imp.press.get().is_some() || !self.program_has_mouse(Modifiers::default()) {
            return;
        }
        let cell = self.cell_at(x, y);
        if cell != self.cell_at(before.0, before.1) {
            self.with_emulator(|e| {
                e.mouse(MouseAction::Move, None, cell.0, cell.1, Modifiers::default())
            });
        }
    }

    fn wheel_turned(&self, dy: f64, mods: Modifiers) {
        let imp = self.imp();
        // As in Windows Terminal: Ctrl and the wheel change the font size, Ctrl, Shift and the
        // wheel the opacity; towards the screen's top is larger, more solid.
        if mods.ctrl && !mods.alt {
            let total = imp.zoom_wheel.get() - dy;
            let steps = total.trunc();
            imp.zoom_wheel.set(total - steps);
            if steps != 0.0 {
                if mods.shift {
                    self.adjust_opacity(steps as i32 * 5, true);
                    if let Some(f) = imp.on_opacity.borrow().as_ref() {
                        f();
                    }
                } else {
                    self.adjust_font_size(steps as i32);
                }
            }
            return;
        }
        let to_program = self.program_has_mouse(mods)
            || self.with_emulator(|e| e.alt_screen()).unwrap_or(false);
        if to_program {
            // Whole steps only; a touchpad's small movements add up to them.
            let total = imp.wheel.get() + dy;
            let steps = total.trunc();
            imp.wheel.set(total - steps);
            let button = if steps > 0.0 { MouseButton::WheelDown } else { MouseButton::WheelUp };
            let (x, y) = imp.pointer.get();
            let (col, row) = self.cell_at(x, y);
            for _ in 0..steps.abs() as usize {
                self.with_emulator(|e| e.mouse(MouseAction::Press, Some(button), col, row, mods));
            }
        } else {
            let rows_per_step = imp.behaviour.borrow().rows_to_scroll.map_or(WHEEL_ROWS, f64::from);
            let total = imp.wheel.get() - dy * rows_per_step;
            let rows = total.trunc();
            imp.wheel.set(total - rows);
            self.scroll_by(rows as isize);
        }
    }

    /// The selected text, if anything is selected.
    pub fn selected_text(&self) -> Option<String> {
        let (a, b) = self.imp().selection.get()?;
        let text = self.selection_text(a, b)?;
        (!text.is_empty()).then_some(text)
    }

    /// The text of a selection from `a` to `b`: everything between them, or, for a block, the
    /// columns between them of each row, one row to a line.
    fn selection_text(&self, a: Point, b: Point) -> Option<String> {
        if !self.imp().block.get() {
            return self.with_emulator(|e| e.text_between(a, b));
        }
        let (rows, cols) = block_of(a, b);
        self.with_emulator(|e| {
            let lines: Vec<String> = rows.map(|row| e.text_between(Point { row, col: *cols.start() }, Point { row, col: *cols.end() })).collect();
            lines.join("\n")
        })
    }

    /// Selecting text makes it available to middle-click paste, as on any X11 or Wayland desktop.
    fn selection_to_primary(&self) {
        if let Some(text) = self.selected_text() {
            self.primary_clipboard().set_text(&text);
        }
    }

    /// `repositionCursorWithMouse`: a plain click on the row of the command being typed moves
    /// the cursor to it, by as many Left or Right keys as it takes. Only at the shell's prompt,
    /// on the live screen, with nothing selected.
    fn reposition_cursor(&self, press: Press) {
        let imp = self.imp();
        if !imp.behaviour.borrow().reposition_cursor
            || press.mods.ctrl
            || press.mods.shift
            || press.mods.alt
            || imp.selection.get().is_some()
            || imp.scrolled_back.get() != 0
            || !imp.typing_command.get()
            || !self.accepts_input()
        {
            return;
        }
        let (col, row) = press.cell;
        self.with_emulator(|e| {
            let cursor = e.cursor();
            if e.alt_screen() || cursor.y != row || col == cursor.x {
                return;
            }
            let key = if col > cursor.x { Key::Right } else { Key::Left };
            for _ in 0..col.abs_diff(cursor.x) {
                e.key_down(key, Modifiers::default());
            }
        });
    }

    /// With `copyOnSelect`, what was just selected goes to the clipboard as well.
    fn copy_if_asked(&self) {
        if self.imp().behaviour.borrow().copy_on_select && self.selected_text().is_some() {
            self.copy_selection();
        }
    }

    fn find(&self, query: &SearchQuery) -> Result<Vec<Match>, String> {
        self.with_emulator(|e| e.search(query))
            .unwrap_or_else(|| Ok(Vec::new()))
            .map_err(|err| err.message().to_string())
    }

    /// Store a search, bring its current match into view and report where it stands.
    fn show_search(&self, search: Search) -> SearchStatus {
        let status = SearchStatus {
            current: search.current,
            total: search.matches.len(),
            capped: search.matches.len() >= SEARCH_MATCH_LIMIT,
        };
        let row = search.current.and_then(|i| search.matches.get(i)).map(|m| m.start.row);
        self.imp().search.replace(Some(search));
        if let Some(row) = row {
            self.reveal_row(row);
        }
        self.queue_draw();
        status
    }

    /// Bring what assistive technology knows of the screen up to date, a moment after output:
    /// at most ten times a second, however fast the program prints.
    fn queue_accessible_text(&self) {
        let imp = self.imp();
        if imp.a11y_queued.replace(true) {
            return;
        }
        glib::timeout_add_local_once(
            Duration::from_millis(100),
            glib::clone!(
                #[weak(rename_to = view)]
                self,
                move || {
                    view.imp().a11y_queued.set(false);
                    view.refresh_accessible_text();
                }
            ),
        );
    }

    fn refresh_accessible_text(&self) {
        let imp = self.imp();
        let selected = imp.selection.get();
        // Both from the emulator as it is at one moment, so that the selection's place is one in this text.
        let read = self.with_emulator(|e| (e.screen_text(), selected.and_then(|(a, b)| e.screen_selection(a, b))));
        let Some(((text, caret), selection)) = read else { return };
        let (old_text, old_caret) = imp.a11y_text.borrow().clone();
        if text != old_text {
            let old_len = old_text.chars().count() as u32;
            let new_len = text.chars().count() as u32;
            let appended = text.starts_with(&old_text);
            imp.a11y_text.replace((text, caret));
            if appended {
                self.update_contents(gtk::AccessibleTextContentChange::Insert, old_len, new_len);
            } else {
                self.update_contents(gtk::AccessibleTextContentChange::Remove, 0, old_len);
                self.update_contents(gtk::AccessibleTextContentChange::Insert, 0, new_len);
            }
        } else {
            imp.a11y_text.borrow_mut().1 = caret;
        }
        if caret != old_caret {
            self.update_caret_position();
        }
        if imp.a11y_selection.replace(selection) != selection {
            self.update_selection_bound();
        }
    }

    /// Draw again after `wait`, for an animation's next frame; one wait at a time.
    pub(crate) fn redraw_in(&self, wait: Duration) {
        let imp = self.imp();
        if imp.frame_due.replace(true) {
            return;
        }
        // At least a few milliseconds apart, however short a frame says it is.
        glib::timeout_add_local_once(
            wait.max(Duration::from_millis(15)),
            glib::clone!(
                #[weak(rename_to = view)]
                self,
                move || {
                    view.imp().frame_due.set(false);
                    view.queue_draw();
                }
            ),
        );
    }

    /// Set up the scrollbar: scrolling it scrolls the view.
    fn install_scrollbar(&self) {
        let bar = &self.imp().scrollbar;
        bar.set_parent(self);
        // The terminal's text cursor is not for the scrollbar.
        bar.set_cursor_from_name(Some("default"));
        bar.adjustment().connect_value_changed(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |adjustment| {
                if view.imp().syncing.get() {
                    return;
                }
                let limit = view.with_emulator(|e| e.scrollback_len()).unwrap_or(0);
                view.scroll_to_back((limit as f64 - adjustment.value()).round().max(0.0) as usize);
            }
        ));
    }

    fn set_scrollbar(&self, shown: bool, marks: bool) {
        let imp = self.imp();
        imp.show_scrollbar.set(shown);
        imp.scrollbar_marks.set(marks);
        imp.scrollbar.set_visible(shown);
    }

    /// The width the scrollbar takes from the text: none when it is hidden.
    fn scrollbar_room(&self) -> i32 {
        let imp = self.imp();
        if !imp.show_scrollbar.get() {
            return 0;
        }
        imp.scrollbar.measure(gtk::Orientation::Horizontal, -1).1.max(1)
    }

    /// The scrollbar's measure of the session, in rows: (rows of history, rows on screen, rows
    /// scrolled back).
    fn scroll_range(&self, emulator: &Emulator) -> (usize, usize, usize) {
        let history = emulator.scrollback_len();
        (history, self.imp().grid.get().0, self.imp().scrolled_back.get().min(history))
    }

    /// Bring the scrollbar to `range` after the frame being drawn, if it shows something else
    /// (a frame is no time to change another widget).
    fn queue_scrollbar_sync(&self, (history, rows, back): (usize, usize, usize)) {
        let imp = self.imp();
        let adjustment = imp.scrollbar.adjustment();
        let (upper, value, page) = ((history + rows) as f64, (history - back) as f64, rows as f64);
        if (adjustment.upper(), adjustment.value(), adjustment.page_size()) == (upper, value, page) || imp.sync_queued.replace(true) {
            return;
        }
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move || {
                let imp = view.imp();
                imp.sync_queued.set(false);
                let Some((history, rows, back)) = view.with_emulator(|e| view.scroll_range(e)) else { return };
                imp.syncing.set(true);
                imp.scrollbar.adjustment().configure((history - back) as f64, 0.0, (history + rows) as f64, 1.0, rows as f64, rows as f64);
                imp.syncing.set(false);
            }
        ));
    }

    /// A tick on the scrollbar's track where each failed command is, as Windows Terminal's
    /// `showMarksOnScrollbar` puts its marks.
    fn paint_scrollbar_marks(&self, snapshot: &gtk::Snapshot, emulator: &Emulator, (history, rows, _): (usize, usize, usize)) {
        let imp = self.imp();
        let failed = imp.failed.borrow();
        if !imp.scrollbar_marks.get() || failed.is_empty() {
            return;
        }
        let bar = &imp.scrollbar;
        let (x, width, height) = ((self.width() - bar.width()) as f32, bar.width() as f32, bar.height() as f32);
        let oldest = emulator.top_row(history);
        let total = (history + rows).max(1) as f32;
        for command in failed.iter() {
            let y = ((command.first_row - oldest) as f32 / total * height).clamp(0.0, height - 2.0);
            snapshot.append_color(&crate::render::FAILED_MARK, &gtk::graphene::Rect::new(x + 1.0, y, width - 2.0, 2.0));
        }
    }

    /// [`Point::row`] of the first row on screen.
    fn view_top(&self) -> i64 {
        let back = self.imp().scrolled_back.get();
        self.with_emulator(|e| e.top_row(back)).unwrap_or(0)
    }

    /// Show the view that is `back` rows above the live screen.
    fn scroll_to_back(&self, back: usize) {
        let limit = self.with_emulator(|e| e.scrollback_len()).unwrap_or(0);
        self.imp().scrolled_back.set(back.min(limit));
        self.queue_draw();
    }

    /// Scroll, if needed, so that a row of the session is on screen, a third of the way down.
    fn reveal_row(&self, row: i64) {
        let rows = self.imp().grid.get().0 as i64;
        let top = self.view_top();
        if (top..top + rows).contains(&row) {
            return;
        }
        let live_top = self.with_emulator(|e| e.top_row(0)).unwrap_or(0);
        self.scroll_to_back((live_top - (row - rows / 3)).max(0) as usize);
    }

    /// Move the view `rows` towards older output (negative: towards the live screen).
    fn scroll_by(&self, rows: isize) {
        let imp = self.imp();
        let limit = self.with_emulator(|e| e.scrollback_len()).unwrap_or(0);
        let target = imp.scrolled_back.get().saturating_add_signed(rows).min(limit);
        if imp.scrolled_back.replace(target) != target {
            self.queue_draw();
        }
    }

    /// Anything typed returns to the live screen and shows the cursor at once.
    fn input_started(&self) {
        let imp = self.imp();
        imp.blink_visible.set(true);
        if imp.behaviour.borrow().snap_on_input {
            imp.scrolled_back.set(0);
        }
        self.queue_draw();
    }

    /// Text finished by the input method: ordinary typing, compose sequences, CJK input.
    fn text_typed(&self, text: &str) {
        if self.imp().ended.get() || !self.accepts_input() {
            return;
        }
        // Typing is for the program: mark mode is over.
        if self.imp().mark.take().is_some() {
            self.set_selection(None);
        }
        self.with_emulator(|e| e.type_text(text));
        self.input_started();
        self.typed(Typed::Text(text.to_string()));
    }

    /// Call `f` with everything the user types or pastes into this terminal, after the
    /// terminal has had it: for whoever wants the same typed elsewhere.
    pub fn connect_typed(&self, f: impl Fn(&TypedInput) + 'static) {
        self.imp().on_typed.replace(Some(Box::new(f)));
    }

    fn typed(&self, input: Typed) {
        if let Some(f) = self.imp().on_typed.borrow().as_ref() {
            f(&TypedInput(input));
        }
    }

    /// Type here what was typed in another terminal: this terminal's program gets it as it
    /// would from the keyboard, encoded for its own modes. Nobody is told of it in turn.
    pub fn type_input(&self, input: &TypedInput) {
        if self.imp().ended.get() || self.imp().control.get() || self.imp().read_only.get() {
            return;
        }
        self.with_emulator(|e| match &input.0 {
            Typed::Text(text) => e.type_text(text),
            Typed::Key(key, mods, action) => e.key_event(*key, *mods, *action),
            Typed::Paste(text) => e.paste(text),
        });
        self.input_started();
    }

    /// Keys the input method did not turn into text: editing and function keys, and anything
    /// with Ctrl or Alt. Everything goes to the program: shortcuts such as copy and paste are
    /// the application's business, which sees keys first and calls the methods above.
    fn key_pressed(&self, keyval: gdk::Key, keycode: u32, state: gdk::ModifierType) -> glib::Propagation {
        let mods = modifiers(state);
        // Nothing is listening any more: the only keys that mean something dismiss the pane.
        if self.imp().ended.get() {
            let dismiss = matches!(keyval, gdk::Key::Return | gdk::Key::KP_Enter)
                || (mods.ctrl && matches!(keyval, gdk::Key::d | gdk::Key::D));
            if dismiss && let Some(f) = self.imp().on_dismiss.borrow().as_ref() {
                f();
            }
            return glib::Propagation::Stop;
        }
        // tmux reads the program's input as commands: the only key that means something
        // asks to leave its session.
        if self.imp().control.get() {
            if keyval == gdk::Key::Escape && let Some(f) = self.imp().on_control.borrow().as_ref() {
                f(ControlEvent::Escape);
            }
            return glib::Propagation::Stop;
        }

        // In mark mode the keys move the selection; a key that types something comes as text
        // (above) and ends the mode.
        if self.imp().mark.get().is_some() {
            let moves = key_for(keyval).is_some() || (mods.ctrl && !mods.alt);
            if moves {
                self.mark_key(keyval, mods);
                return glib::Propagation::Stop;
            }
            return glib::Propagation::Proceed;
        }
        let Some(key) = key_for(keyval) else { return glib::Propagation::Proceed };
        if !self.accepts_input() {
            return glib::Propagation::Stop;
        }
        // Shift goes along: the character is the shifted one already, but the kitty keyboard
        // protocol reports Shift too. Held down, a key arrives again and again: a repeat.
        let repeat = self.imp().keys_down.borrow_mut().insert(keycode, key).is_some();
        let action = if repeat { KeyAction::Repeat } else { KeyAction::Press };
        self.with_emulator(|e| e.key_event(key, mods, action));
        self.input_started();
        self.typed(Typed::Key(key, mods, action));
        glib::Propagation::Stop
    }

    /// A key let go: the program hears of it only if it heard of the press and asked for
    /// releases (the kitty keyboard protocol).
    fn key_released(&self, keycode: u32, state: gdk::ModifierType) {
        let Some(key) = self.imp().keys_down.borrow_mut().remove(&keycode) else { return };
        if self.imp().ended.get() || self.imp().control.get() || self.imp().read_only.get() {
            return;
        }
        self.with_emulator(|e| e.key_event(key, modifiers(state), KeyAction::Release));
        self.typed(Typed::Key(key, modifiers(state), KeyAction::Release));
    }

    /// Open a link with the desktop's program for it. Only web, mail and file links: a
    /// program in the terminal chooses the target, and other schemes can start anything.
    fn open_link(&self, uri: &str) {
        let allowed = ["https://", "http://", "mailto:", "file://"].iter().any(|scheme| uri.starts_with(scheme));
        if !allowed {
            return;
        }
        let window = self.root().and_downcast::<gtk::Window>();
        gtk::UriLauncher::new(uri).launch(window.as_ref(), gtk::gio::Cancellable::NONE, |result| {
            if let Err(err) = result {
                eprintln!("smarterterm: opening a link: {err}");
            }
        });
    }

    fn paste_from(&self, clipboard: &gdk::Clipboard) {
        let view = self.downgrade();
        clipboard.read_text_async(gtk::gio::Cancellable::NONE, move |text| {
            let (Some(view), Ok(Some(text))) = (view.upgrade(), text) else { return };
            view.paste_checked(text.to_string());
        });
    }

    /// Paste `text` as the settings say: trimmed if it is one line, and asked about first if it
    /// has several lines for a program that would run them one by one, or is very long.
    fn paste_checked(&self, mut text: String) {
        if !self.accepts_input() {
            return;
        }
        let behaviour = self.imp().behaviour.borrow().clone();
        if behaviour.trim_paste && !text.trim_end().contains(['\n', '\r']) {
            text.truncate(text.trim_end().len());
        }
        let bracketed = self.with_emulator(|e| e.bracketed_paste()).unwrap_or(false);
        let warning = PasteWarning {
            lines: behaviour.warn_multi_line_paste && !bracketed && text.trim_end_matches(['\n', '\r']).contains(['\n', '\r']),
            large: behaviour.warn_large_paste && text.chars().count() > LARGE_PASTE,
        };
        if (warning.lines || warning.large)
            && let Some(ask) = self.imp().on_paste_warning.borrow().as_ref()
        {
            ask(text, warning);
            return;
        }
        self.paste_text(&text);
    }

    /// Send `text` to the program as a paste, without asking: what a paste that was asked about
    /// sends once the user says yes.
    pub fn paste_text(&self, text: &str) {
        if text.is_empty() || !self.accepts_input() {
            return;
        }
        self.with_emulator(|e| e.paste(text));
        self.input_started();
        self.typed(Typed::Paste(text.to_string()));
    }

    /// Call `f` with a paste that is to be asked about (see [`Behaviour`]) instead of sending
    /// it; [`paste_text`](Self::paste_text) sends it after all. Without a callback such a paste
    /// is sent at once.
    pub fn connect_paste_warning(&self, f: impl Fn(String, PasteWarning) + 'static) {
        self.imp().on_paste_warning.replace(Some(Box::new(f)));
    }
}

/// The rows and columns of a block selection with these two corners.
pub(crate) fn block_of(a: Point, b: Point) -> (std::ops::RangeInclusive<i64>, std::ops::RangeInclusive<usize>) {
    (a.row.min(b.row)..=a.row.max(b.row), a.col.min(b.col)..=a.col.max(b.col))
}

type TypedCallback = Box<dyn Fn(&TypedInput)>;

/// Something the user typed or pasted into a terminal, as [`TerminalView::connect_typed`]
/// reports it and [`TerminalView::type_input`] repeats it in another one.
pub struct TypedInput(Typed);

enum Typed {
    Text(String),
    Key(Key, Modifiers, KeyAction),
    Paste(String),
}

/// `text` as one word of a shell command line: unchanged if it is made of characters no shell
/// treats specially, otherwise in single quotes. Understood by bash, zsh, fish and other
/// POSIX-like shells.
pub fn quote_for_shell(text: &str) -> String {
    let plain = !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if plain { text.to_string() } else { format!("'{}'", text.replace('\'', r"'\''")) }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_background_picture_is_fitted_as_asked() {
        use super::Fit;
        let (picture, area) = ((200.0, 100.0), (400.0, 400.0));
        assert_eq!(Fit::Centre.place(picture, area), (100.0, 150.0, 200.0, 100.0));
        assert_eq!(Fit::Stretch.place(picture, area), (0.0, 0.0, 400.0, 400.0));
        // Whole and as large as fits: bars above and below.
        assert_eq!(Fit::Contain.place(picture, area), (0.0, 100.0, 400.0, 200.0));
        // Covering: its sides are cut off.
        assert_eq!(Fit::Cover.place(picture, area), (-200.0, 0.0, 800.0, 400.0));
        // Aligned to a corner, or an edge, the room left goes to the other side.
        assert_eq!(Fit::Centre.place_aligned(picture, area, (1.0, 1.0)), (200.0, 300.0, 200.0, 100.0));
        assert_eq!(Fit::Contain.place_aligned(picture, area, (0.5, 0.0)), (0.0, 0.0, 400.0, 200.0));
    }

    #[test]
    fn a_screen_reader_gets_characters_words_and_lines() {
        use gtk::AccessibleTextGranularity as G;
        let text = "one two\nprompt$ é漢";
        assert_eq!(super::char_slice(text, 4, 7), "two");
        assert_eq!(super::char_slice(text, 16, u32::MAX as usize), "é漢");
        assert_eq!(super::text_unit(text, 5, G::Word), (4, 7));
        assert_eq!(super::text_unit(text, 2, G::Line), (0, 8));
        assert_eq!(super::text_unit(text, 10, G::Line), (8, 18));
        assert_eq!(super::text_unit(text, 17, G::Character), (17, 18));
    }

    #[test]
    fn a_slice_of_text_counts_characters_and_stops_at_the_end() {
        let text = "aé漢b";
        assert_eq!(super::char_slice(text, 1, 3), "é漢");
        assert_eq!(super::char_slice(text, 0, 99), "aé漢b", "an end past the end means to the end");
        assert_eq!(super::char_slice(text, 3, 1), "", "an end before the start is empty");
        assert_eq!(super::char_slice(text, 9, 12), "");
    }

    #[test]
    fn the_programs_window_size_is_in_cells_and_pixels_without_overflow() {
        let m = super::CellMetrics { width: 9.0, height: 18.0, baseline: 14.0, letter_spacing: 0 };
        let geometry = super::pty_geometry(24, 80, m);
        assert_eq!((geometry.rows, geometry.cols, geometry.pixel_width, geometry.pixel_height), (24, 80, 720, 432));
        let huge = super::pty_geometry(100_000, 70_000, m);
        assert_eq!((huge.rows, huge.cols, huge.pixel_width, huge.pixel_height), (u16::MAX, u16::MAX, u16::MAX, u16::MAX));
        let grid = super::grid_size(24, 80, m);
        assert_eq!((grid.rows, grid.cols, grid.cell_width_px, grid.cell_height_px), (24, 80, 9, 18));
    }

    #[test]
    fn a_block_selection_spans_its_corners_in_either_order() {
        use st_core::Point;
        let (rows, cols) = super::block_of(Point { row: 5, col: 2 }, Point { row: -3, col: 7 });
        assert_eq!((rows, cols), (-3..=5, 2..=7));
        let (rows, cols) = super::block_of(Point { row: 1, col: 4 }, Point { row: 1, col: 4 });
        assert_eq!((rows, cols), (1..=1, 4..=4));
    }

    #[test]
    fn an_offset_is_found_in_its_row() {
        let text = "one two\n\né漢x";
        assert_eq!(super::text_row(text, 0), (0, 0, 7));
        assert_eq!(super::text_row(text, 6), (0, 0, 7));
        assert_eq!(super::text_row(text, 7), (0, 0, 7), "a line break is in the row it ends");
        assert_eq!(super::text_row(text, 8), (1, 8, 0), "an empty row is its line break");
        assert_eq!(super::text_row(text, 9), (2, 9, 3));
        assert_eq!(super::text_row(text, 11), (2, 9, 3), "characters, not bytes");
        assert_eq!(super::text_row(text, 12), (2, 9, 3), "the end of the text");
        assert_eq!(super::text_row(text, 500), (2, 9, 3));
        assert_eq!(super::text_row("", 0), (0, 0, 0));
    }

    #[test]
    fn a_screen_reader_gets_the_look_of_text_in_the_words_gtk_uses() {
        use st_core::{Rgb, TextAttributes, UnderlineKind};
        let strings = |attributes: &TextAttributes| -> Vec<(String, String)> {
            super::attribute_strings(attributes).into_iter().map(|(name, value)| (name.into(), value.into())).collect()
        };
        let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
        };
        let plain = TextAttributes {
            bold: false,
            italic: false,
            underline: UnderlineKind::None,
            strikethrough: false,
            fg: Rgb(248, 248, 242),
            bg: Rgb(39, 40, 34),
        };
        assert_eq!(
            strings(&plain),
            pairs(&[
                ("weight", "400"),
                ("style", "normal"),
                ("underline", "none"),
                ("strikethrough", "false"),
                ("fg-color", "248,248,242"),
                ("bg-color", "39,40,34"),
            ])
        );
        let loud = TextAttributes {
            bold: true,
            italic: true,
            underline: UnderlineKind::Curly,
            strikethrough: true,
            fg: Rgb(255, 0, 0),
            bg: Rgb(0, 0, 255),
        };
        assert_eq!(
            strings(&loud),
            pairs(&[
                ("weight", "700"),
                ("style", "italic"),
                ("underline", "error"),
                ("strikethrough", "true"),
                ("fg-color", "255,0,0"),
                ("bg-color", "0,0,255"),
            ])
        );
        let underlined = |underline| strings(&TextAttributes { underline, ..plain })[2].1.clone();
        assert_eq!(underlined(UnderlineKind::Single), "single");
        assert_eq!(underlined(UnderlineKind::Double), "double");
    }

    use super::quote_for_shell;

    #[test]
    fn paths_are_quoted_only_when_a_shell_would_misread_them() {
        assert_eq!(quote_for_shell("/home/u/notes.txt"), "/home/u/notes.txt");
        assert_eq!(quote_for_shell("/home/u/My Documents/a (1).pdf"), "'/home/u/My Documents/a (1).pdf'");
        assert_eq!(quote_for_shell("it's $HOME"), r"'it'\''s $HOME'");
        assert_eq!(quote_for_shell("~/x"), "'~/x'");
        assert_eq!(quote_for_shell(""), "''");
    }
}
