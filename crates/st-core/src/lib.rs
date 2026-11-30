//! Terminal emulation core for smarterterm.
//!
//! A thin layer over `wezterm-term` (MIT). The rest of the workspace talks to [`Emulator`] and the
//! plain data types here, never to `wezterm-term` directly, so the engine can be replaced without
//! touching the renderer or the daemon.

use std::io::Write;
use std::sync::{Arc, Mutex};

use wezterm_term::color::{ColorAttribute, ColorPalette, SrgbaTuple};
use wezterm_term::image::{ImageData, ImageDataType};
use wezterm_surface::{CursorShape as EngineCursorShape, CursorVisibility};
use wezterm_term::{
    Alert, AlertHandler, CellAttributes, Clipboard, ClipboardSelection, Intensity, KeyCode, KeyModifiers, Line,
    MouseButton as EngineMouseButton, MouseEvent as EngineMouseEvent, MouseEventKind, SemanticType, Terminal,
    TerminalConfiguration, TerminalSize, Underline,
};

pub mod control_mode;
mod commands;
mod search;
mod snapshot;
mod snapshot_images;

pub use commands::{CommandBlock, FailedCommand};
pub use search::{Match, SEARCH_MATCH_LIMIT, SearchError, SearchQuery};
pub use snapshot::Snapshot;

/// Name reported to programs that ask which terminal they run in (XTVERSION).
pub const TERM_PROGRAM: &str = "smarterterm";

/// A cell colour as the renderer needs it: either "use the theme" or an explicit value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    /// The profile's default foreground or background.
    Default,
    /// An index into the 256-colour palette.
    Palette(u8),
    /// 24-bit colour.
    Rgb(u8, u8, u8),
}

impl From<ColorAttribute> for Color {
    fn from(attr: ColorAttribute) -> Self {
        match attr {
            ColorAttribute::Default => Color::Default,
            ColorAttribute::PaletteIndex(i) => Color::Palette(i),
            ColorAttribute::TrueColorWithPaletteFallback(c, _)
            | ColorAttribute::TrueColorWithDefaultFallback(c) => {
                let (r, g, b, _) = c.to_srgb_u8();
                Color::Rgb(r, g, b)
            }
        }
    }
}

/// What one grid cell holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellInfo {
    /// The grapheme cluster shown in the cell (may be several code points).
    pub text: String,
    /// Columns the cluster occupies: 1, or 2 for wide characters.
    pub width: usize,
    pub fg: Color,
    pub bg: Color,
    /// Target of an OSC 8 hyperlink covering this cell.
    pub hyperlink: Option<String>,
    /// Number of image slices attached to the cell (iTerm2, sixel or kitty protocols).
    pub images: usize,
}

/// The kind of text a shell-integration (OSC 133) zone contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoneKind {
    Prompt,
    Input,
    Output,
}

/// Cursor position in the visible grid, zero-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub x: usize,
    pub y: usize,
}

/// A resolved 24-bit colour, ready to draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl From<SrgbaTuple> for Rgb {
    fn from(c: SrgbaTuple) -> Self {
        let (r, g, b, _) = c.to_srgb_u8();
        Rgb(r, g, b)
    }
}

/// Text decoration of a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Style {
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
}

/// How text is underlined, as someone who cannot see it is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnderlineKind {
    #[default]
    None,
    /// One line; dotted and dashed lines count as this, and so does a hyperlink (OSC 8), which is
    /// drawn underlined.
    Single,
    Double,
    /// A wavy line, which programs draw under a mistake.
    Curly,
}

/// What the look of some text says, for assistive technology (a screen reader). Colours are
/// resolved against the palette with reverse video applied, as they are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextAttributes {
    pub bold: bool,
    pub italic: bool,
    pub underline: UnderlineKind,
    pub strikethrough: bool,
    pub fg: Rgb,
    pub bg: Rgb,
}

/// A stretch of one row that looks the same throughout: characters `start..end` of the row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextRun {
    pub start: usize,
    pub end: usize,
    pub attributes: TextAttributes,
}

/// One cell as the renderer draws it: colours resolved against the palette, reverse video applied.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RenderCell {
    /// Column where the cell starts.
    pub col: usize,
    /// Columns it occupies (2 for wide characters).
    pub width: usize,
    pub text: String,
    pub fg: Rgb,
    /// `None` means the default background, which the renderer has already painted.
    pub bg: Option<Rgb>,
    pub style: Style,
}

/// An image sent by a program with the iTerm2, kitty or sixel protocol.
///
/// Cheap to clone. Two values with the same [`id`](Image::id) hold the same pixels, so a renderer
/// can keep one texture per id.
#[derive(Clone)]
pub struct Image(Arc<ImageData>);

/// Decoded pixels: 8-bit RGBA, straight (not premultiplied) alpha, row by row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Image {
    /// Content hash of the image as it was sent.
    pub fn id(&self) -> [u8; 32] {
        self.0.hash()
    }

    /// Decode to pixels; for an animation, its first frame. `None` if the data is not an image we
    /// can read. Decoding costs time: call it once per [`id`](Image::id), not once per repaint.
    pub fn decode(&self) -> Option<Pixels> {
        let data = self.0.data().clone();
        match data.decode() {
            ImageDataType::Rgba8 { data, width, height, .. } => {
                Some(Pixels { width, height, rgba: data })
            }
            ImageDataType::AnimRgba8 { width, height, mut frames, .. } if !frames.is_empty() => {
                Some(Pixels { width, height, rgba: frames.swap_remove(0) })
            }
            _ => None,
        }
    }
}

impl Image {
    /// Every frame of the image with how long it shows, for an animated one (a GIF or APNG
    /// sent through the iTerm2 protocol, or kitty's animation frames); one frame, shown for
    /// ever (a zero duration), for a still one.
    pub fn decode_frames(&self) -> Option<Vec<(Pixels, std::time::Duration)>> {
        let data = self.0.data().clone();
        match data.decode() {
            ImageDataType::Rgba8 { data, width, height, .. } => Some(vec![(Pixels { width, height, rgba: data }, std::time::Duration::ZERO)]),
            ImageDataType::AnimRgba8 { width, height, frames, durations, .. } if !frames.is_empty() => Some(
                frames
                    .into_iter()
                    .zip(durations.into_iter().chain(std::iter::repeat(std::time::Duration::from_millis(100))))
                    .map(|(rgba, duration)| (Pixels { width, height, rgba }, duration))
                    .collect(),
            ),
            _ => None,
        }
    }
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let id = self.id();
        write!(f, "Image({:02x}{:02x}{:02x}{:02x}…)", id[0], id[1], id[2], id[3])
    }
}

/// The part of an image shown in a horizontal run of cells of one row.
///
/// `left`, `top`, `right`, `bottom` select the region of the image as fractions of its size:
/// (0, 0) is its top-left corner, (1, 1) its bottom-right.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageSlice {
    pub col: usize,
    pub cols: usize,
    pub image: Image,
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    /// How much of the cells the slice leaves uncovered at the left, top, right and bottom, as
    /// fractions of one cell. An image whose size is not a whole number of cells covers only
    /// part of its last row and column; left and top are offsets a program asked for.
    pub uncovered: [f32; 4],
}

/// One visible row. Cells that would draw nothing (blank, default background) are left out.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RenderRow {
    pub cells: Vec<RenderCell>,
    pub images: Vec<ImageSlice>,
}

impl RenderRow {
    /// A fingerprint of everything that affects how the row looks. Rows with equal fingerprints
    /// draw the same pixels, so a renderer can reuse what it built for one of them.
    pub fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        self.cells.hash(&mut h);
        for slice in &self.images {
            (slice.col, slice.cols, slice.image.id()).hash(&mut h);
            for edge in [slice.left, slice.top, slice.right, slice.bottom].into_iter().chain(slice.uncovered) {
                edge.to_bits().hash(&mut h);
            }
        }
        h.finish()
    }
}

/// How the program wants the cursor drawn (DECSCUSR).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Underline,
    Bar,
    /// The outline of a block (Windows Terminal's `emptyBox`); only from a profile.
    EmptyBox,
    /// Two thin lines under the cell (`doubleUnderscore`); only from a profile.
    DoubleUnderline,
    /// A block of this many percent of the cell's height, at its bottom (`vintage` with
    /// `cursorHeight`); only from a profile.
    Vintage(u8),
}

/// A cell position that stays valid while output scrolls: `row` counts lines from the start of
/// the session, not from the top of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pub row: i64,
    pub col: usize,
}

/// Everything needed to paint the terminal once.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub rows: Vec<RenderRow>,
    /// [`Point::row`] of `rows[0]`.
    pub top_row: i64,
    /// Cursor cell, if it is visible in this view.
    pub cursor: Option<Cursor>,
    pub cursor_shape: CursorShape,
    /// Whether the program asked for a blinking cursor.
    pub cursor_blinks: bool,
    pub default_fg: Rgb,
    pub default_bg: Rgb,
    pub cursor_color: Rgb,
}

/// The characters in the cells of `line` that start left of column `col`.
fn chars_before(line: &Line, col: usize) -> usize {
    line.visible_cells().filter(|cell| cell.cell_index() < col).map(|cell| cell.str().chars().count()).sum()
}

/// The colours a cell is drawn in: resolved against the palette, swapped for reverse video.
/// A font's name with nothing in it that could end the place it is written into (a style
/// attribute, a font table).
fn plain_font_name(font: &str) -> String {
    font.chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.')).collect()
}

/// Text as RTF writes it: its own three signs escaped, and everything outside ASCII as the
/// numbers of its UTF-16 units (signed, RTF's way), each followed by the `?` a reader that
/// knows no Unicode shows instead.
fn rtf_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            '\t' => out.push_str("\\tab "),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            c if c.is_ascii() => {}
            c => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{}?", *unit as i16));
                }
            }
        }
    }
    out
}

/// No background means the default one.
/// How a cell looks, for whoever describes text rather than draws it (a screen reader, a copy
/// that keeps the look): its colours as drawn, a hyperlink counted as underlined.
fn look_of(palette: &ColorPalette, attrs: &CellAttributes, default_bg: Rgb) -> TextAttributes {
    let (fg, bg) = drawn_colors(palette, attrs, default_bg);
    let underline = match attrs.underline() {
        Underline::None if attrs.hyperlink().is_some() => UnderlineKind::Single,
        Underline::None => UnderlineKind::None,
        Underline::Double => UnderlineKind::Double,
        Underline::Curly => UnderlineKind::Curly,
        _ => UnderlineKind::Single,
    };
    TextAttributes {
        bold: attrs.intensity() == Intensity::Bold,
        italic: attrs.italic(),
        underline,
        strikethrough: attrs.strikethrough(),
        fg,
        bg: bg.unwrap_or(default_bg),
    }
}

fn drawn_colors(palette: &ColorPalette, attrs: &CellAttributes, default_bg: Rgb) -> (Rgb, Option<Rgb>) {
    drawn_colors_bright(palette, attrs, default_bg, false)
}

/// [`drawn_colors`], with bold text in one of the first eight colours in its bright variant
/// when `bold_is_bright`.
fn drawn_colors_bright(palette: &ColorPalette, attrs: &CellAttributes, default_bg: Rgb, bold_is_bright: bool) -> (Rgb, Option<Rgb>) {
    let foreground = match attrs.foreground() {
        ColorAttribute::PaletteIndex(index) if bold_is_bright && index < 8 && attrs.intensity() == Intensity::Bold => ColorAttribute::PaletteIndex(index + 8),
        other => other,
    };
    let fg: Rgb = palette.resolve_fg(foreground).into();
    let bg = match attrs.background() {
        ColorAttribute::Default => None,
        other => Some(Rgb::from(palette.resolve_bg(other))),
    };
    if attrs.reverse() { (bg.unwrap_or(default_bg), Some(fg)) } else { (fg, bg) }
}

/// `CSI key[:shifted] ; modifiers[:event] [; text] u` for a printable key, as the kitty
/// keyboard protocol's specification describes it. The key is its unshifted form; without the
/// keyboard layout at hand, that is the lower case of a letter and the character itself
/// otherwise.
fn kitty_char_sequence(c: char, mods: Modifiers, action: KeyAction, flags: wezterm_input_types::KittyKeyboardFlags) -> String {
    use wezterm_input_types::KittyKeyboardFlags as Flags;
    let mut lower = c.to_lowercase();
    let base = match (lower.next(), lower.next()) {
        (Some(single), None) if mods.shift => single,
        _ => c,
    };
    let mut out = format!("\x1b[{}", base as u32);
    if flags.contains(Flags::REPORT_ALTERNATE_KEYS) && mods.shift && base != c {
        out.push_str(&format!(":{}", c as u32));
    }
    let modifiers = 1 + u32::from(mods.shift) + 2 * u32::from(mods.alt) + 4 * u32::from(mods.ctrl);
    let event = match action {
        KeyAction::Press => None,
        KeyAction::Repeat => Some(2),
        KeyAction::Release => Some(3),
    };
    let text = (flags.contains(Flags::REPORT_ASSOCIATED_TEXT) && action != KeyAction::Release && !mods.ctrl && !mods.alt)
        .then_some(c as u32);
    if modifiers > 1 || event.is_some() || text.is_some() {
        out.push_str(&format!(";{modifiers}"));
        if let Some(event) = event {
            out.push_str(&format!(":{event}"));
        }
    }
    if let Some(text) = text {
        out.push_str(&format!(";{text}"));
    }
    out.push('u');
    out
}

/// A key, independent of any GUI toolkit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Delete,
    Insert,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// F1 is `Function(1)`.
    Function(u8),
}

/// What happened to a key: only presses reach a program unless it asked for more (the kitty
/// keyboard protocol's "report event types").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Press,
    /// Held down, so the keyboard repeats it.
    Repeat,
    Release,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

impl From<Modifiers> for KeyModifiers {
    fn from(mods: Modifiers) -> Self {
        let mut flags = KeyModifiers::NONE;
        flags.set(KeyModifiers::SHIFT, mods.shift);
        flags.set(KeyModifiers::CTRL, mods.ctrl);
        flags.set(KeyModifiers::ALT, mods.alt);
        flags
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    /// Pointer moved; `button` is the one held down, if any.
    Move,
}

/// The colours of a terminal: what a colour scheme sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    /// The 16 ANSI colours: black, red, green, yellow, blue, magenta, cyan, white, then the
    /// bright variants in the same order.
    pub ansi: [Rgb; 16],
}

/// How a terminal is set up; the defaults suit tests and a terminal with no profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// `None` keeps the engine's built-in colours.
    pub palette: Option<Palette>,
    /// Rows of history kept above the screen.
    pub scrollback: usize,
    /// Cursor shape, and whether it blinks, until a program asks for something else.
    pub cursor: (CursorShape, bool),
    /// Bold ("intense") text is drawn in the bold weight of the font.
    pub intense_bold: bool,
    /// Bold text in one of the first eight colours is drawn in its bright variant.
    pub intense_bright: bool,
    /// What the terminal answers a program that sends ENQ (Windows Terminal's
    /// `answerbackMessage`); empty for nothing.
    pub answerback: String,
    /// Web and file addresses in the text count as links, not only the hyperlinks a program
    /// makes (Windows Terminal's `experimental.detectURLs`).
    pub detect_urls: bool,
    /// Text whose colour is too close to its background's is drawn lighter or darker
    /// (Windows Terminal's `adjustIndistinguishableColors`).
    pub adjust_colors: AdjustColors,
}

/// Which text colours are changed when they can hardly be told from their background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AdjustColors {
    /// None: colours are drawn as asked for.
    #[default]
    Never,
    /// Those of the colour scheme (the 16 colours and the default foreground), not colours a
    /// program gives exactly.
    Indexed,
    /// All of them.
    Always,
}

/// The contrast below which [`AdjustColors`] changes a colour: WCAG's ratio of the lighter
/// colour's luminance to the darker's, from 1 (the same) to 21 (black on white).
const MIN_CONTRAST: f32 = 1.6;

fn luminance(c: Rgb) -> f32 {
    let channel = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.039_28 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(c.0) + 0.7152 * channel(c.1) + 0.0722 * channel(c.2)
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `fg` moved towards white on a dark background, or black on a light one, until it can be
/// told from `bg`.
fn distinguishable(fg: Rgb, bg: Rgb) -> Rgb {
    if contrast(fg, bg) >= MIN_CONTRAST {
        return fg;
    }
    let towards = if luminance(bg) > 0.18 { 0.0 } else { 255.0 };
    let mix = |v: u8, t: f32| (f32::from(v) + (towards - f32::from(v)) * t).round() as u8;
    let mut amount = 0.2;
    loop {
        let moved = Rgb(mix(fg.0, amount), mix(fg.1, amount), mix(fg.2, amount));
        if contrast(moved, bg) >= MIN_CONTRAST || amount >= 1.0 {
            return moved;
        }
        amount += 0.1;
    }
}

impl Default for Options {
    fn default() -> Self {
        Self { palette: None, scrollback: 10_000, cursor: (CursorShape::Block, false), intense_bold: true, intense_bright: false, answerback: String::new(), detect_urls: true, adjust_colors: AdjustColors::Never }
    }
}

#[derive(Debug)]
struct Config {
    scrollback: usize,
    palette: Option<Palette>,
    answerback: String,
}

impl TerminalConfiguration for Config {
    fn scrollback_size(&self) -> usize {
        self.scrollback
    }

    fn enq_answerback(&self) -> String {
        self.answerback.clone()
    }

    fn color_palette(&self) -> ColorPalette {
        let mut colors = ColorPalette::default();
        if let Some(palette) = &self.palette {
            let srgb = |c: Rgb| SrgbaTuple(c.0 as f32 / 255.0, c.1 as f32 / 255.0, c.2 as f32 / 255.0, 1.0);
            colors.foreground = srgb(palette.foreground);
            colors.background = srgb(palette.background);
            colors.cursor_bg = srgb(palette.cursor);
            colors.cursor_border = srgb(palette.cursor);
            colors.cursor_fg = srgb(palette.background);
            for (slot, color) in colors.colors.0.iter_mut().zip(palette.ansi) {
                *slot = srgb(color);
            }
        }
        colors
    }

    fn enable_kitty_graphics(&self) -> bool {
        true
    }

    fn enable_kitty_keyboard(&self) -> bool {
        true
    }
}

/// Grid size in cells and the pixel size of one cell (image protocols need the latter).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridSize {
    pub rows: usize,
    pub cols: usize,
    pub cell_width_px: usize,
    pub cell_height_px: usize,
}

impl GridSize {
    pub fn new(rows: usize, cols: usize) -> Self {
        Self { rows, cols, cell_width_px: 8, cell_height_px: 16 }
    }

    fn to_terminal_size(self) -> TerminalSize {
        TerminalSize {
            rows: self.rows,
            cols: self.cols,
            pixel_width: self.cols * self.cell_width_px,
            pixel_height: self.rows * self.cell_height_px,
            dpi: 96,
        }
    }
}

/// Watches the program's output for shell-integration marks (OSC 133) as they go by.
///
/// The engine records the marks as zones of the screen, but not the moment they arrive nor the
/// exit code a command reports, and tools that react to "a command just failed" need both. So
/// this reads the same bytes, looking only for `ESC ] 133 ; ... BEL` (or `ESC \`).
#[derive(Debug, Default)]
struct MarkScanner {
    state: ScanState,
    /// What follows `ESC ]` so far; only kept while it can still be a 133 sequence.
    payload: Vec<u8>,
}

#[derive(Debug, Default, PartialEq)]
enum ScanState {
    #[default]
    Text,
    /// Just saw ESC.
    Escape,
    /// Inside `ESC ] ...`.
    Osc,
    /// Inside an OSC, just saw ESC (expecting `\`).
    OscEscape,
}

impl MarkScanner {
    /// Longest payload worth keeping: a mark with an exit code, or a status report with a
    /// short message.
    const MAX: usize = 256;

    /// Collect the marks in `bytes`, each with the offset just past its sequence.
    fn scan(&mut self, bytes: &[u8], found: &mut Vec<(usize, String)>) {
        let mut i = 0;
        while i < bytes.len() {
            if self.state == ScanState::Text {
                // Skip ahead to the next ESC: most output has none.
                match bytes[i..].iter().position(|&b| b == 0x1b) {
                    Some(offset) => {
                        i += offset + 1;
                        self.state = ScanState::Escape;
                    }
                    None => return,
                }
                continue;
            }
            let byte = bytes[i];
            i += 1;
            match self.state {
                ScanState::Escape => {
                    self.state = if byte == b']' { ScanState::Osc } else { ScanState::Text };
                    self.payload.clear();
                }
                ScanState::Osc => match byte {
                    0x07 => self.finish(i, found),
                    0x1b => self.state = ScanState::OscEscape,
                    _ if self.payload.len() < Self::MAX => self.payload.push(byte),
                    // Too long to be a mark: some other OSC (a title, an image). Let it pass.
                    _ => {}
                },
                ScanState::OscEscape => self.finish(i, found),
                ScanState::Text => unreachable!("handled above"),
            }
        }
    }

    fn finish(&mut self, end: usize, found: &mut Vec<(usize, String)>) {
        if self.payload.len() < Self::MAX
            && let Ok(payload) = std::str::from_utf8(&self.payload)
        {
            // Marks are kept without their prefix; a status report (OSC 7501) with it.
            match payload.strip_prefix("133;") {
                Some(mark) => found.push((end, mark.to_string())),
                None if payload.starts_with("7501;") => found.push((end, payload.to_string())),
                None => {}
            }
        }
        self.payload.clear();
        self.state = ScanState::Text;
    }
}

/// One terminal screen with scrollback: feed it the program's output, read back cells.
/// Something a program asked of the terminal beyond drawing its screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Put text on the clipboard (OSC 52), or on the primary selection.
    SetClipboard { text: String, primary: bool },
    /// Show a notification (OSC 9, OSC 777).
    Notify { title: Option<String>, body: String },
    /// Ring the bell.
    Bell,
    /// The program says what it is doing (OSC 7501, the Program Status Protocol).
    Status(ProgramStatus),
}

/// What a program reports itself to be doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramState {
    Working,
    /// Waiting for the user.
    Blocked,
    Done,
    Error,
}

/// A program's report of its state: `ESC ] 7501 ; state=blocked:kind=question BEL`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramStatus {
    pub state: ProgramState,
    /// What it is blocked on, if it said (`kind=question`).
    pub kind: Option<String>,
    /// A few words from the program, if it sent any (`message=…`).
    pub message: Option<String>,
}

impl ProgramStatus {
    /// Read the fields of a report (what follows `7501;`): `key=value` pairs separated by
    /// colons. `None` without a state this terminal knows.
    fn parse(fields: &str) -> Option<Self> {
        let field = |name: &str| {
            fields
                .split(':')
                .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
                .filter(|value| !value.is_empty())
                // What is shown to the user is the program's text: no control characters.
                .map(|value| value.chars().filter(|c| !c.is_control()).take(80).collect::<String>())
        };
        let state = match field("state")?.as_str() {
            "working" => ProgramState::Working,
            "blocked" => ProgramState::Blocked,
            "done" => ProgramState::Done,
            "error" => ProgramState::Error,
            _ => return None,
        };
        Some(Self { state, kind: field("kind"), message: field("message") })
    }
}

/// The most text a program may put on the clipboard in one request.
const CLIPBOARD_LIMIT: usize = 1 << 20;

/// Where the engine leaves requests while it parses, until [`Emulator::take_requests`].
#[derive(Clone, Default)]
struct Outbox(Arc<Mutex<Vec<Request>>>);

impl Outbox {
    fn push(&self, request: Request) {
        self.0.lock().unwrap().push(request);
    }
}

impl Clipboard for Outbox {
    fn set_contents(&self, selection: ClipboardSelection, data: Option<String>) -> anyhow::Result<()> {
        // `None` asks to clear the clipboard; a program has no business emptying the user's.
        if let Some(text) = data.filter(|text| text.len() <= CLIPBOARD_LIMIT) {
            self.push(Request::SetClipboard { text, primary: selection == ClipboardSelection::PrimarySelection });
        }
        Ok(())
    }
}

impl AlertHandler for Outbox {
    fn alert(&mut self, alert: Alert) {
        match alert {
            Alert::Bell => self.push(Request::Bell),
            Alert::ToastNotification { title, body, .. } => self.push(Request::Notify { title, body }),
            _ => {}
        }
    }
}

/// The way to the program, shared between the engine (which writes replies and keys encoded
/// the classic way) and the emulator itself (keys in the kitty keyboard protocol).
#[derive(Clone)]
struct ToProgram(Arc<Mutex<Box<dyn Write + Send>>>);

impl Write for ToProgram {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.lock().unwrap().flush()
    }
}

pub struct Emulator {
    term: Terminal,
    to_program: ToProgram,
    outbox: Outbox,
    marks: MarkScanner,
    /// Shell-integration marks seen since [`Emulator::take_shell_marks`] was last called.
    pending_marks: Vec<String>,
    /// How commands ended: the row the cursor was in when the shell reported the end, and the
    /// exit code. Oldest first, rows ascending. See [`CommandBlock::exit_code`].
    command_ends: Vec<(i64, i32)>,
    /// Whether a command's end has been reported since the last prompt started.
    end_is_fresh: bool,
    /// The row the last prompt started in.
    prompt_row: Option<i64>,
    /// The title the engine starts with, before any program has set one.
    initial_title: String,
    default_cursor: (CursorShape, bool),
    /// How bold text is drawn: in bold, in bright colours (see [`Options`]).
    intense: (bool, bool),
    /// Addresses in the text are links (see [`Options`]).
    detect_urls: bool,
    /// Which colours too close to their background are changed (see [`Options`]).
    adjust_colors: AdjustColors,
}

impl Emulator {
    /// `to_program` receives everything the terminal sends back to the program: replies to
    /// queries and, later, encoded keyboard and mouse input. In the app this is the PTY.
    ///
    /// The engine writes to it from its own thread, so replies arrive shortly after [`feed`]
    /// returns, not during it.
    ///
    /// [`feed`]: Emulator::feed
    pub fn new(size: GridSize, to_program: Box<dyn Write + Send>) -> Self {
        Self::with_options(size, to_program, Options::default())
    }

    /// Like [`new`](Emulator::new), with a colour scheme, history size and default cursor.
    pub fn with_options(size: GridSize, to_program: Box<dyn Write + Send>, options: Options) -> Self {
        let to_program = ToProgram(Arc::new(Mutex::new(to_program)));
        let mut term = Terminal::new(
            size.to_terminal_size(),
            Arc::new(Config { scrollback: options.scrollback, palette: options.palette, answerback: options.answerback }),
            TERM_PROGRAM,
            env!("CARGO_PKG_VERSION"),
            Box::new(to_program.clone()),
        );
        let outbox = Outbox::default();
        let clipboard: Arc<dyn Clipboard> = Arc::new(outbox.clone());
        term.set_clipboard(&clipboard);
        term.set_notification_handler(Box::new(outbox.clone()));
        let initial_title = term.get_title().to_string();
        Self {
            term,
            to_program,
            outbox,
            marks: MarkScanner::default(),
            pending_marks: Vec::new(),
            command_ends: Vec::new(),
            end_is_fresh: false,
            prompt_row: None,
            initial_title,
            default_cursor: options.cursor,
            intense: (options.intense_bold, options.intense_bright),
            detect_urls: options.detect_urls,
            adjust_colors: options.adjust_colors,
        }
    }

    /// Change the colours, history size and default cursor of a running terminal: what a
    /// changed profile needs. Text already on screen in default or palette colours follows.
    pub fn set_options(&mut self, options: Options) {
        self.term.set_config(Arc::new(Config { scrollback: options.scrollback, palette: options.palette, answerback: options.answerback }));
        self.default_cursor = options.cursor;
        self.intense = (options.intense_bold, options.intense_bright);
        self.detect_urls = options.detect_urls;
        self.adjust_colors = options.adjust_colors;
    }

    /// Whether the program asked for pastes to be bracketed (it then takes several lines as
    /// text rather than running them one by one).
    pub fn bracketed_paste(&self) -> bool {
        self.term.bracketed_paste_enabled()
    }

    /// Feed bytes written by the program. Chunks may split escape sequences anywhere.
    pub fn feed(&mut self, bytes: &[u8]) {
        let mut found = Vec::new();
        self.marks.scan(bytes, &mut found);
        let mut fed = 0;
        for (end, mark) in found {
            // A program's report of its own state travels with the other requests.
            if let Some(status) = mark.strip_prefix("7501;") {
                if let Some(status) = ProgramStatus::parse(status) {
                    self.outbox.push(Request::Status(status));
                }
                continue;
            }
            // The end of a command is remembered with the row it was reported in, which is
            // only known once everything before the mark has reached the screen.
            let code = mark.strip_prefix("D;").and_then(|code| code.split(';').next()?.parse().ok());
            let prompt = mark == "A" || mark.starts_with("A;");
            if code.is_some() || prompt {
                self.term.advance_bytes(&bytes[fed..end]);
                fed = end;
                match code {
                    Some(code) => self.command_ended(code),
                    None => self.prompt_started(),
                }
            }
            self.pending_marks.push(mark);
        }
        self.term.advance_bytes(&bytes[fed..]);
    }

    /// Most ends of commands remembered: more than any history holds prompts for.
    const MAX_COMMAND_ENDS: usize = 8192;

    /// [`Point::row`] of the row the cursor is in.
    fn cursor_row(&self) -> i64 {
        let screen = self.term.screen();
        screen.phys_to_stable_row_index(screen.phys_row(self.term.cursor_pos().y)) as i64
    }

    fn command_ended(&mut self, code: i32) {
        // A full-screen program's screen has no command blocks to give the code to.
        if self.term.is_alt_screen_active() {
            return;
        }
        let row = self.cursor_row();
        // Rows only grow while the shell prints downwards. A report at or above an earlier one
        // means the screen was cleared and those rows now hold something else.
        self.command_ends.retain(|(earlier, _)| *earlier < row);
        if self.command_ends.len() >= Self::MAX_COMMAND_ENDS {
            self.command_ends.drain(..Self::MAX_COMMAND_ENDS / 4);
        }
        self.command_ends.push((row, code));
        self.end_is_fresh = true;
    }

    fn prompt_started(&mut self) {
        if self.term.is_alt_screen_active() {
            return;
        }
        // Nothing has been run below a prompt that is just starting, nor in its own row unless
        // it was reported a moment ago. Ends remembered there are from a screen since cleared
        // (Ctrl+L redraws the prompt at the top without a word to the terminal).
        let row = self.cursor_row();
        let fresh = std::mem::take(&mut self.end_is_fresh);
        // A prompt starting where the last one did is that prompt drawn again: nushell marks
        // its prompt afresh at every key.
        if self.prompt_row.replace(row) == Some(row) && !fresh {
            return;
        }
        self.command_ends.retain(|(end, _)| *end < row || (*end == row && fresh));
    }

    /// The shell-integration marks (OSC 133) that arrived since the last call, in order, without
    /// the `133;` prefix: `"A"` (prompt starts), `"B"` (input starts), `"C"` (command runs),
    /// `"D;1"` (command ended with exit code 1).
    pub fn take_shell_marks(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_marks)
    }

    /// What programs asked for since the last call, in order: clipboard text, notifications,
    /// the bell. Programs can write the clipboard but never read it.
    pub fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.outbox.0.lock().unwrap())
    }

    /// The link at a cell: the target of a hyperlink the program made (OSC 8), or else the
    /// word under the cell if it is a web or file address. What Ctrl+click opens.
    pub fn link_at(&self, at: Point) -> Option<String> {
        let line = self.line_at(at.row)?;
        let explicit = line
            .visible_cells()
            .find(|cell| (cell.cell_index()..cell.cell_index() + cell.width().max(1)).contains(&at.col))
            .and_then(|cell| cell.attrs().hyperlink().map(|link| link.uri().to_string()));
        explicit.or_else(|| {
            if !self.detect_urls {
                return None;
            }
            let (start, end) = self.word_at(at)?;
            let word = self.text_between(start, end);
            // Punctuation that ends a sentence is not part of an address.
            let word = word.trim_end_matches(['.', ',', ':', '?']);
            ["https://", "http://", "file://"].iter().any(|scheme| word.starts_with(scheme)).then(|| word.to_string())
        })
    }

    pub fn resize(&mut self, size: GridSize) {
        // A new width wraps the lines again and moves text to other rows. The remembered rows
        // of command ends would then point at the wrong commands, so they are forgotten:
        // an exit code may be missing after that, but it is never another command's.
        if size.cols != self.term.get_size().cols {
            self.command_ends.clear();
        }
        self.term.resize(size.to_terminal_size());
    }

    /// Copies of the rows currently on screen (no scrollback), top to bottom.
    fn visible_lines(&self) -> Vec<Line> {
        let screen = self.term.screen();
        let range = screen.phys_range(&(0..screen.physical_rows as i64));
        screen.lines_in_phys_range(range)
    }

    /// Text of a visible row with trailing blanks removed.
    pub fn row_text(&self, y: usize) -> String {
        let lines = self.visible_lines();
        lines.get(y).map(|l| l.as_str().trim_end().to_string()).unwrap_or_default()
    }

    /// The screen as text, for assistive technology (a screen reader): the visible rows joined
    /// by newlines, blanks at their ends left out except up to the cursor, and where the cursor
    /// is in that text, counted in characters.
    pub fn screen_text(&self) -> (String, usize) {
        let cursor = self.cursor();
        let mut text = String::new();
        let mut caret = 0;
        for (y, (line, row)) in self.reader_rows().iter().enumerate() {
            if y > 0 {
                text.push('\n');
            }
            if y == cursor.y {
                caret = text.chars().count() + chars_before(line, cursor.x);
            }
            text.push_str(row);
        }
        (text, caret)
    }

    /// The visible rows as a screen reader is given them: each with its text, blanks at its end
    /// left out except up to the cursor.
    fn reader_rows(&self) -> Vec<(Line, String)> {
        let cursor = self.cursor();
        self.visible_lines()
            .into_iter()
            .enumerate()
            .map(|(y, line)| {
                let mut text = line.as_str().trim_end().to_string();
                if y == cursor.y {
                    // The cursor may sit past the last character (after a prompt's space).
                    let before = chars_before(&line, cursor.x);
                    text.extend(std::iter::repeat_n(' ', before.saturating_sub(text.chars().count())));
                }
                (line, text)
            })
            .collect()
    }

    /// Where a selection from cell `a` to cell `b` (both included, in either order) lies in
    /// [`screen_text`](Self::screen_text), as a range of characters: the part of it that is on
    /// the screen, with the line breaks between its rows. `None` when none of it is, which is so
    /// for one in the history only and for one of nothing but the blanks after a line's end.
    ///
    /// A cell is selected when its first column is, as in [`text_between`](Self::text_between).
    pub fn screen_selection(&self, a: Point, b: Point) -> Option<(usize, usize)> {
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        let top = self.top_row(0);
        let rows = self.reader_rows();
        let mut offset = 0;
        let mut range: Option<(usize, usize)> = None;
        for (y, (line, text)) in rows.iter().enumerate() {
            let row = top + y as i64;
            let len = text.chars().count();
            if (start.row..=end.row).contains(&row) {
                let from = if row == start.row { chars_before(line, start.col).min(len) } else { 0 };
                let to = if row == end.row { chars_before(line, end.col.saturating_add(1)).min(len) } else { len };
                // A selection that goes on in the next row takes the line break with it.
                let line_break = usize::from(row < end.row && y + 1 < rows.len());
                range = Some((range.map_or(offset + from, |r| r.0), offset + to + line_break));
            }
            offset += len + 1;
        }
        range.filter(|(from, to)| from < to)
    }

    /// How plain text looks: the default colours and no decoration.
    pub fn default_text_attributes(&self) -> TextAttributes {
        let palette = self.term.palette();
        TextAttributes {
            bold: false,
            italic: false,
            underline: UnderlineKind::None,
            strikethrough: false,
            fg: palette.foreground.into(),
            bg: palette.background.into(),
        }
    }

    /// The stretch of visible row `y` around its character `at` that looks the same throughout,
    /// for a screen reader asking how the text there looks. Characters are counted as in
    /// [`screen_text`](Self::screen_text) and `len` is the row's length there: text after the
    /// row's last cell is plain, and nothing is reported past `len`. Only this one row is looked
    /// at, so the answer costs the same however long the history is.
    pub fn text_run_at(&self, y: usize, at: usize, len: usize) -> Option<TextRun> {
        let screen = self.term.screen();
        if y >= screen.physical_rows || at >= len {
            return None;
        }
        let phys = screen.phys_range(&(0..screen.physical_rows as i64)).start + y;
        let line = screen.lines_in_phys_range(phys..phys + 1).pop()?;
        let palette = self.term.palette();
        let plain = self.default_text_attributes();
        let mut runs: Vec<TextRun> = Vec::new();
        let mut add = |chars: usize, attributes: TextAttributes| {
            let start = runs.last().map_or(0, |run| run.end);
            match runs.last_mut() {
                Some(run) if run.attributes == attributes => run.end += chars,
                _ if chars > 0 => runs.push(TextRun { start, end: start + chars, attributes }),
                _ => {}
            }
        };
        let mut chars = 0;
        for cell in line.visible_cells() {
            let attributes = look_of(&palette, cell.attrs(), plain.bg);
            let n = cell.str().chars().count();
            add(n, attributes);
            chars += n;
        }
        add(len.saturating_sub(chars), plain);
        runs.into_iter()
            .find(|run| (run.start..run.end).contains(&at))
            .map(|run| TextRun { end: run.end.min(len), ..run })
    }

    /// The cell that starts at column `x` of visible row `y`.
    pub fn cell(&self, x: usize, y: usize) -> Option<CellInfo> {
        let lines = self.visible_lines();
        let line = lines.get(y)?;
        let cell = line.visible_cells().find(|c| c.cell_index() == x)?;
        let attrs = cell.attrs();
        Some(CellInfo {
            text: cell.str().to_string(),
            width: cell.width(),
            fg: attrs.foreground().into(),
            bg: attrs.background().into(),
            hyperlink: attrs.hyperlink().map(|h| h.uri().to_string()),
            images: attrs.images().map_or(0, |v| v.len()),
        })
    }

    pub fn cursor(&self) -> Cursor {
        let pos = self.term.cursor_pos();
        Cursor { x: pos.x, y: pos.y.max(0) as usize }
    }

    /// Window title set by the program (OSC 0/2); empty until it sets one.
    pub fn title(&self) -> &str {
        let title = self.term.get_title();
        if title == self.initial_title { "" } else { title }
    }

    /// Working directory reported by the shell (OSC 7), as a URL string.
    pub fn working_directory(&self) -> Option<String> {
        self.term.get_current_dir().map(|u| u.to_string())
    }

    /// The same as the machine the shell named and the folder on it. The machine may be another
    /// one (a shell reached over SSH); the name is empty when the shell gave none.
    pub fn reported_directory(&self) -> Option<(String, std::path::PathBuf)> {
        use std::os::unix::ffi::OsStringExt;
        let url = self.term.get_current_dir().filter(|url| url.scheme() == "file")?;
        // The path is percent-encoded bytes, not necessarily UTF-8.
        let encoded = url.path().as_bytes();
        let hex = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
        let (mut path, mut i) = (Vec::with_capacity(encoded.len()), 0);
        while i < encoded.len() {
            match (encoded[i], encoded.get(i + 1).copied().and_then(hex), encoded.get(i + 2).copied().and_then(hex)) {
                (b'%', Some(high), Some(low)) => {
                    path.push(high * 16 + low);
                    i += 3;
                }
                (byte, ..) => {
                    path.push(byte);
                    i += 1;
                }
            }
        }
        Some((url.host_str().unwrap_or_default().to_string(), std::ffi::OsString::from_vec(path).into()))
    }

    /// Rows of history above the screen that can be scrolled back to.
    pub fn scrollback_len(&self) -> usize {
        let screen = self.term.screen();
        screen.scrollback_rows().saturating_sub(screen.physical_rows)
    }

    /// [`Point::row`] of the top row of the view that is `scrolled_back` rows above the live screen.
    pub fn top_row(&self, scrolled_back: usize) -> i64 {
        let screen = self.term.screen();
        let live_top = screen.phys_range(&(0..screen.physical_rows as i64)).start;
        screen.phys_to_stable_row_index(live_top - scrolled_back.min(self.scrollback_len())) as i64
    }

    /// Build what the renderer needs to paint the view that is `scrolled_back` rows above the
    /// live screen (0 shows the live screen).
    pub fn frame(&self, scrolled_back: usize) -> Frame {
        let palette = self.term.palette();
        let default_fg: Rgb = palette.foreground.into();
        let default_bg: Rgb = palette.background.into();

        let screen = self.term.screen();
        let scrolled_back = scrolled_back.min(self.scrollback_len());
        let live = screen.phys_range(&(0..screen.physical_rows as i64));
        let range = (live.start - scrolled_back)..(live.end - scrolled_back);
        let top_row = self.top_row(scrolled_back);

        // The pixel size of a cell as programs were told it: image parts are measured in it.
        let size = self.term.get_size();
        let cell_px = (
            (size.pixel_width / size.cols.max(1)).max(1) as f32,
            (size.pixel_height / size.rows.max(1)).max(1) as f32,
        );
        let rows = screen
            .lines_in_phys_range(range)
            .iter()
            .map(|line| {
                let mut cells = Vec::new();
                let mut images: Vec<ImageSlice> = Vec::new();
                for cell in line.visible_cells() {
                    let attrs = cell.attrs();
                    for part in attrs.images().unwrap_or_default() {
                        let col = cell.cell_index();
                        let (left, top) = (part.top_left().x.into_inner(), part.top_left().y.into_inner());
                        let (right, bottom) =
                            (part.bottom_right().x.into_inner(), part.bottom_right().y.into_inner());
                        let image = Image(part.image_data().clone());
                        let (pad_left, pad_top, pad_right, pad_bottom) = part.padding();
                        let uncovered = [
                            pad_left as f32 / cell_px.0,
                            pad_top as f32 / cell_px.1,
                            pad_right as f32 / cell_px.0,
                            pad_bottom as f32 / cell_px.1,
                        ];
                        // Neighbouring cells showing consecutive parts of one image become one slice.
                        match images.last_mut() {
                            Some(prev)
                                if prev.col + prev.cols == col
                                    && prev.image == image
                                    && prev.top == top
                                    && prev.bottom == bottom
                                    && prev.uncovered[2] == 0.0
                                    && uncovered[0] == 0.0
                                    && (prev.right - left).abs() < 1e-4 =>
                            {
                                prev.cols += 1;
                                prev.right = right;
                                prev.uncovered[2] = uncovered[2];
                            }
                            _ => images.push(ImageSlice { col, cols: 1, image, left, top, right, bottom, uncovered }),
                        }
                    }
                    let (mut fg, bg) = drawn_colors_bright(&palette, attrs, default_bg, self.intense.1);
                    let adjust = match self.adjust_colors {
                        AdjustColors::Never => false,
                        AdjustColors::Always => true,
                        AdjustColors::Indexed => matches!(
                            if attrs.reverse() { attrs.background() } else { attrs.foreground() },
                            ColorAttribute::PaletteIndex(_) | ColorAttribute::Default
                        ),
                    };
                    if adjust {
                        fg = distinguishable(fg, bg.unwrap_or(default_bg));
                    }
                    let style = Style {
                        bold: attrs.intensity() == Intensity::Bold && self.intense.0,
                        dim: attrs.intensity() == Intensity::Half,
                        italic: attrs.italic(),
                        // A hyperlink (OSC 8) is underlined so that it can be told from plain text.
                        underline: attrs.underline() != Underline::None || attrs.hyperlink().is_some(),
                        strikethrough: attrs.strikethrough(),
                    };
                    let text = if attrs.invisible() { " " } else { cell.str() };
                    let draws_nothing = text.trim().is_empty()
                        && bg.is_none()
                        && !style.underline
                        && !style.strikethrough;
                    if draws_nothing {
                        continue;
                    }
                    cells.push(RenderCell {
                        col: cell.cell_index(),
                        width: cell.width(),
                        text: text.to_string(),
                        fg,
                        bg,
                        style,
                    });
                }
                RenderRow { cells, images }
            })
            .collect();

        let pos = self.term.cursor_pos();
        let visible = pos.visibility == CursorVisibility::Visible;
        let (cursor_shape, cursor_blinks) = match pos.shape {
            EngineCursorShape::Default => self.default_cursor,
            EngineCursorShape::SteadyBlock => (CursorShape::Block, false),
            EngineCursorShape::BlinkingBlock => (CursorShape::Block, true),
            EngineCursorShape::SteadyUnderline => (CursorShape::Underline, false),
            EngineCursorShape::BlinkingUnderline => (CursorShape::Underline, true),
            EngineCursorShape::SteadyBar => (CursorShape::Bar, false),
            EngineCursorShape::BlinkingBar => (CursorShape::Bar, true),
        };
        let cursor = (scrolled_back == 0 && visible && pos.y >= 0)
            .then_some(Cursor { x: pos.x, y: pos.y.max(0) as usize });

        Frame {
            rows,
            top_row,
            cursor,
            cursor_shape,
            cursor_blinks,
            default_fg,
            default_bg,
            cursor_color: palette.cursor_bg.into(),
        }
    }

    /// The row with the given session-wide index, if it is still in the buffer.
    fn line_at(&self, row: i64) -> Option<Line> {
        let screen = self.term.screen();
        let phys = screen.stable_row_to_phys(row as isize)?;
        screen.lines_in_phys_range(phys..phys + 1).pop()
    }

    /// The text between two cells, both included, in either order: what "copy" puts on the
    /// clipboard. Rows that were wrapped by the terminal are joined without a line break, and
    /// blanks after the last character of a line are dropped.
    pub fn text_between(&self, a: Point, b: Point) -> String {
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        let mut out = String::new();
        for row in start.row..=end.row {
            let Some(line) = self.line_at(row) else { continue };
            let first = if row == start.row { start.col } else { 0 };
            let last = if row == end.row { end.col } else { usize::MAX };
            let mut text: String = line
                .visible_cells()
                .filter(|c| (first..=last).contains(&c.cell_index()))
                .map(|c| c.str().to_string())
                .collect();
            let wrapped = line.last_cell_was_wrapped();
            if !wrapped {
                text.truncate(text.trim_end().len());
            }
            out.push_str(&text);
            if row != end.row && !wrapped {
                out.push('\n');
            }
        }
        out
    }

    /// The text between two cells as [`text_between`](Self::text_between) gives it, row by row
    /// and cut where its look changes; with each row, whether a line break follows it. Blanks at
    /// the end of a line are dropped unless they are drawn (a coloured bar).
    fn styled_between(&self, a: Point, b: Point) -> Vec<(Vec<(TextAttributes, String)>, bool)> {
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        let palette = self.term.palette();
        let plain = self.default_text_attributes();
        let mut rows = Vec::new();
        for row in start.row..=end.row {
            let Some(line) = self.line_at(row) else { continue };
            let first = if row == start.row { start.col } else { 0 };
            let last = if row == end.row { end.col } else { usize::MAX };
            let mut runs: Vec<(TextAttributes, String)> = Vec::new();
            for cell in line.visible_cells().filter(|c| (first..=last).contains(&c.cell_index())) {
                let look = look_of(&palette, cell.attrs(), plain.bg);
                match runs.last_mut() {
                    Some((same, text)) if *same == look => text.push_str(cell.str()),
                    _ => runs.push((look, cell.str().to_string())),
                }
            }
            let wrapped = line.last_cell_was_wrapped();
            if !wrapped {
                // Blanks nothing is drawn on are the row's unused end, not text.
                while let Some((look, text)) = runs.last_mut() {
                    if look.bg != plain.bg || look.underline != UnderlineKind::None || look.strikethrough {
                        break;
                    }
                    text.truncate(text.trim_end().len());
                    if !text.is_empty() {
                        break;
                    }
                    runs.pop();
                }
            }
            rows.push((runs, row != end.row && !wrapped));
        }
        rows
    }

    /// The text between two cells as [`text_between`](Self::text_between) gives it, as HTML
    /// that keeps its look: colours, bold, italic, underline and strike-through, in a block
    /// set in `font` with the terminal's own foreground and background. For a copy that is
    /// pasted into a document or a message. Blanks at the end of a line are dropped unless
    /// they are drawn (a coloured bar).
    pub fn html_between(&self, a: Point, b: Point, font: &str) -> String {
        let plain = self.default_text_attributes();
        let css = |color: Rgb| format!("#{:02x}{:02x}{:02x}", color.0, color.1, color.2);
        let font = plain_font_name(font);
        let mut out = format!(
            "<div style=\"font-family:'{font}',monospace;white-space:pre;color:{};background-color:{}\">",
            css(plain.fg),
            css(plain.bg)
        );
        for (runs, line_break) in self.styled_between(a, b) {
            for (look, text) in runs {
                let escaped = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
                let mut style = String::new();
                if look.fg != plain.fg {
                    style.push_str(&format!("color:{};", css(look.fg)));
                }
                if look.bg != plain.bg {
                    style.push_str(&format!("background-color:{};", css(look.bg)));
                }
                if look.bold {
                    style.push_str("font-weight:bold;");
                }
                if look.italic {
                    style.push_str("font-style:italic;");
                }
                let lines = [(look.underline != UnderlineKind::None).then_some("underline"), look.strikethrough.then_some("line-through")];
                let lines: Vec<&str> = lines.into_iter().flatten().collect();
                if !lines.is_empty() {
                    style.push_str(&format!("text-decoration:{};", lines.join(" ")));
                }
                if style.is_empty() {
                    out.push_str(&escaped);
                } else {
                    out.push_str(&format!("<span style=\"{style}\">{escaped}</span>"));
                }
            }
            if line_break {
                out.push_str("<br>");
            }
        }
        out.push_str("</div>");
        out
    }

    /// The same text as a Rich Text Format document, for the programs that take that and not
    /// HTML (word processors mostly): the same looks, in `font` at `half_points` (RTF counts a
    /// font's size in halves of a point), every character on the terminal's own background.
    pub fn rtf_between(&self, a: Point, b: Point, font: &str, half_points: u32) -> String {
        let plain = self.default_text_attributes();
        let rows = self.styled_between(a, b);
        // RTF names colours by their place in a table at the top; place 0 is "automatic".
        let mut colors: Vec<Rgb> = vec![plain.fg, plain.bg];
        for (look, _) in rows.iter().flat_map(|(runs, _)| runs) {
            for color in [look.fg, look.bg] {
                if !colors.contains(&color) {
                    colors.push(color);
                }
            }
        }
        let place = |color: Rgb| colors.iter().position(|c| *c == color).map_or(0, |at| at + 1);
        let table: String = colors.iter().map(|c| format!("\\red{}\\green{}\\blue{};", c.0, c.1, c.2)).collect();
        let mut out = format!(
            "{{\\rtf1\\ansi\\ansicpg1252\\deff0{{\\fonttbl{{\\f0\\fmodern\\fcharset0 {};}}}}{{\\colortbl ;{table}}}\\pard\\f0\\fs{}",
            rtf_text(&plain_font_name(font)),
            half_points.max(2)
        );
        for (runs, line_break) in rows {
            for (look, text) in runs {
                out.push_str(&format!("{{\\cf{}\\chshdng0\\chcbpat{}", place(look.fg), place(look.bg)));
                if look.bold {
                    out.push_str("\\b");
                }
                if look.italic {
                    out.push_str("\\i");
                }
                if look.underline != UnderlineKind::None {
                    out.push_str("\\ul");
                }
                if look.strikethrough {
                    out.push_str("\\strike");
                }
                out.push(' ');
                out.push_str(&rtf_text(&text));
                out.push('}');
            }
            if line_break {
                out.push_str("\\line ");
            }
        }
        out.push('}');
        out
    }

    /// The last `max_lines` lines of output, history included, as plain text: what a tool or an
    /// agent reads to see what happened in the terminal. A line the terminal had to wrap counts
    /// as one line and comes back unbroken. Blank lines at the end are left out.
    pub fn tail_text(&self, max_lines: usize) -> String {
        let screen = self.term.screen();
        let mut lines: Vec<String> = Vec::new();
        let mut continues = false;
        for row in screen.lines_in_phys_range(0..screen.scrollback_rows()) {
            let text = row.as_str();
            match lines.last_mut() {
                Some(last) if continues => last.push_str(&text),
                _ => lines.push(text.into_owned()),
            }
            continues = row.last_cell_was_wrapped();
        }
        for line in &mut lines {
            line.truncate(line.trim_end().len());
        }
        while lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
        lines[lines.len().saturating_sub(max_lines)..].join("\n")
    }

    /// First and last cell of the word under `at`, for double-click selection. A word is a run
    /// of letters, digits and the punctuation found in paths, URLs and e-mail addresses; any
    /// other character is a word of its own.
    pub fn word_at(&self, at: Point) -> Option<(Point, Point)> {
        self.word_at_with(at, None)
    }

    /// [`word_at`](Self::word_at), with a word ended by white space and by any of `delimiters`
    /// instead (Windows Terminal's `wordDelimiters`) when they are given.
    pub fn word_at_with(&self, at: Point, delimiters: Option<&str>) -> Option<(Point, Point)> {
        let line = self.line_at(at.row)?;
        let cells: Vec<(usize, usize, bool)> = line
            .visible_cells()
            .map(|c| {
                let wordy = match delimiters {
                    Some(delimiters) => c.str().chars().all(|ch| !ch.is_whitespace() && !delimiters.contains(ch)),
                    None => c.str().chars().all(|ch| ch.is_alphanumeric() || "_-./~:@%+#?=&".contains(ch)),
                };
                (c.cell_index(), c.width().max(1), wordy)
            })
            .collect();
        let hit = cells.iter().position(|&(col, width, _)| (col..col + width).contains(&at.col))?;
        let (mut first, mut last) = (hit, hit);
        if cells[hit].2 {
            while first > 0 && cells[first - 1].2 {
                first -= 1;
            }
            while last + 1 < cells.len() && cells[last + 1].2 {
                last += 1;
            }
        }
        let end_col = cells[last].0 + cells[last].1 - 1;
        Some((Point { row: at.row, col: cells[first].0 }, Point { row: at.row, col: end_col }))
    }

    /// Send a key press to the program, encoded for the modes it has enabled. For a printable
    /// key, `key` is the character it typed (shifted already) and `mods.shift` says whether Shift
    /// was held, which only the kitty keyboard protocol reports.
    pub fn key_down(&mut self, key: Key, mods: Modifiers) {
        self.key_event(key, mods, KeyAction::Press);
    }

    /// A key pressed, repeated or released. Repeats and releases reach only a program that asked
    /// for them (kitty keyboard protocol, flag 2); elsewhere a repeat is a press and a release
    /// is nothing.
    pub fn key_event(&mut self, key: Key, mods: Modifiers, action: KeyAction) {
        use wezterm_input_types::KittyKeyboardFlags as Flags;
        let kitty = match self.term.get_keyboard_encoding() {
            termwiz::input::KeyboardEncoding::Kitty(flags) => Some(flags),
            _ => None,
        };
        let events = kitty.is_some_and(|flags| flags.contains(Flags::REPORT_EVENT_TYPES));
        let action = match action {
            KeyAction::Repeat if !events => KeyAction::Press,
            KeyAction::Release if !events => return,
            action => action,
        };
        if let (Some(flags), Key::Char(c)) = (kitty, key) {
            return self.kitty_char(c, mods, action, flags);
        }
        if action == KeyAction::Release {
            // Enter, Tab and Backspace stay as they always were unless every key is to be
            // reported as an escape code; then their releases are reported too.
            let all = kitty.is_some_and(|flags| flags.contains(Flags::REPORT_ALL_KEYS_AS_ESCAPE_CODES));
            if !all && matches!(key, Key::Enter | Key::Tab | Key::Backspace) {
                return;
            }
        }
        // Shift is part of a printable key's character already.
        let mods = match key {
            Key::Char(_) => Modifiers { shift: false, ..mods },
            _ => mods,
        };
        self.key_code(key, mods, action);
    }

    /// A printable key in the kitty keyboard protocol, written from its specification: text as
    /// it is while it can be told apart (no Ctrl or Alt) and the program did not ask for every
    /// key as an escape code; otherwise `CSI key[:shifted] ; modifiers[:event] [; text] u`,
    /// with the key's unshifted form.
    fn kitty_char(&mut self, c: char, mods: Modifiers, action: KeyAction, flags: wezterm_input_types::KittyKeyboardFlags) {
        use wezterm_input_types::KittyKeyboardFlags as Flags;
        let plain = !mods.ctrl && !mods.alt;
        if plain && !flags.contains(Flags::REPORT_ALL_KEYS_AS_ESCAPE_CODES) {
            // Text has no release to report.
            if action != KeyAction::Release {
                let mut buf = [0; 4];
                self.to_program.write_all(c.encode_utf8(&mut buf).as_bytes()).ok();
                self.to_program.flush().ok();
            }
            return;
        }
        let sequence = kitty_char_sequence(c, mods, action, flags);
        self.to_program.write_all(sequence.as_bytes()).ok();
        self.to_program.flush().ok();
    }

    /// Any key but a printable one, in the encoding the program asked for.
    fn key_code(&mut self, key: Key, mods: Modifiers, action: KeyAction) {
        let code = match key {
            Key::Char(c) => KeyCode::Char(c),
            Key::Enter => KeyCode::Char('\r'),
            Key::Tab => KeyCode::Char('\t'),
            Key::Backspace => KeyCode::Char('\u{8}'),
            Key::Escape => KeyCode::Char('\u{1b}'),
            Key::Delete => KeyCode::Char('\u{7f}'),
            Key::Insert => KeyCode::Insert,
            Key::Up => KeyCode::UpArrow,
            Key::Down => KeyCode::DownArrow,
            Key::Left => KeyCode::LeftArrow,
            Key::Right => KeyCode::RightArrow,
            Key::Home => KeyCode::Home,
            Key::End => KeyCode::End,
            Key::PageUp => KeyCode::PageUp,
            Key::PageDown => KeyCode::PageDown,
            Key::Function(n) => KeyCode::Function(n),
        };
        // A program that has switched on the kitty keyboard protocol (fish, nushell, neovim and
        // others do) is sent keys in that protocol's form. The engine keeps the flags but
        // leaves the encoding to its embedder.
        if let termwiz::input::KeyboardEncoding::Kitty(flags) = self.term.get_keyboard_encoding() {
            use wezterm_input_types as input;
            let key = match key {
                Key::Char(c) => input::KeyCode::Char(c),
                Key::Enter => input::KeyCode::Char('\r'),
                Key::Tab => input::KeyCode::Char('\t'),
                Key::Backspace => input::KeyCode::Char('\u{8}'),
                Key::Escape => input::KeyCode::Char('\u{1b}'),
                Key::Delete => input::KeyCode::Char('\u{7f}'),
                Key::Insert => input::KeyCode::Insert,
                Key::Up => input::KeyCode::UpArrow,
                Key::Down => input::KeyCode::DownArrow,
                Key::Left => input::KeyCode::LeftArrow,
                Key::Right => input::KeyCode::RightArrow,
                Key::Home => input::KeyCode::Home,
                Key::End => input::KeyCode::End,
                Key::PageUp => input::KeyCode::PageUp,
                Key::PageDown => input::KeyCode::PageDown,
                Key::Function(n) => input::KeyCode::Function(n),
            };
            let mut modifiers = input::Modifiers::NONE;
            modifiers.set(input::Modifiers::SHIFT, mods.shift);
            modifiers.set(input::Modifiers::CTRL, mods.ctrl);
            modifiers.set(input::Modifiers::ALT, mods.alt);
            let event = input::KeyEvent {
                key,
                modifiers,
                leds: input::KeyboardLedStatus::empty(),
                repeat_count: if action == KeyAction::Repeat { 2 } else { 1 },
                key_is_down: action != KeyAction::Release,
                raw: None,
            };
            let encoded = event.encode_kitty(flags);
            if !encoded.is_empty() {
                self.to_program.write_all(encoded.as_bytes()).ok();
                self.to_program.flush().ok();
            }
            return;
        }
        // The only failure is a closed PTY, which the reader side reports as the program exiting.
        self.term.key_down(code, mods.into()).ok();
    }

    /// Send text that was typed through an input method or compose sequence.
    pub fn type_text(&mut self, text: &str) {
        use wezterm_input_types::KittyKeyboardFlags as Flags;
        if let termwiz::input::KeyboardEncoding::Kitty(flags) = self.term.get_keyboard_encoding()
            && flags.contains(Flags::REPORT_ALL_KEYS_AS_ESCAPE_CODES)
        {
            // A program that wants every key as an escape code gets typed text as keys: each
            // character pressed (with Shift if it is a capital) and, if it asked, released.
            for c in text.chars() {
                let mods = Modifiers { shift: c.is_uppercase(), ..Modifiers::default() };
                self.key_event(Key::Char(c), mods, KeyAction::Press);
                self.key_event(Key::Char(c), mods, KeyAction::Release);
            }
            return;
        }
        for c in text.chars() {
            self.term.key_down(KeyCode::Char(c), KeyModifiers::NONE).ok();
        }
    }

    /// Whether the program asked to receive mouse events (as vim, htop and tmux do). While it
    /// does, clicks belong to the program instead of selecting text.
    pub fn wants_mouse(&self) -> bool {
        self.term.is_mouse_grabbed()
    }

    /// Whether a full-screen program is showing its own screen (the alternate screen), where
    /// there is no scrollback to scroll.
    pub fn alt_screen(&self) -> bool {
        self.term.is_alt_screen_active()
    }

    /// Report a mouse event at a cell of the visible screen. The engine encodes it for the
    /// program if it asked for mouse events; on the alternate screen a wheel step without such
    /// a request becomes arrow keys, so pagers scroll.
    pub fn mouse(
        &mut self,
        action: MouseAction,
        button: Option<MouseButton>,
        col: usize,
        row: usize,
        mods: Modifiers,
    ) {
        let event = EngineMouseEvent {
            kind: match action {
                MouseAction::Press => MouseEventKind::Press,
                MouseAction::Release => MouseEventKind::Release,
                MouseAction::Move => MouseEventKind::Move,
            },
            x: col,
            y: row as i64,
            x_pixel_offset: 0,
            y_pixel_offset: 0,
            button: match button {
                Some(MouseButton::Left) => EngineMouseButton::Left,
                Some(MouseButton::Middle) => EngineMouseButton::Middle,
                Some(MouseButton::Right) => EngineMouseButton::Right,
                Some(MouseButton::WheelUp) => EngineMouseButton::WheelUp(1),
                Some(MouseButton::WheelDown) => EngineMouseButton::WheelDown(1),
                None => EngineMouseButton::None,
            },
            modifiers: mods.into(),
        };
        self.term.mouse_event(event).ok();
    }

    /// Send pasted text, bracketed when the program asked for that.
    pub fn paste(&mut self, text: &str) {
        self.term.send_paste(text).ok();
    }

    /// Tell the program whether the terminal has keyboard focus (if it asked to know).
    pub fn set_focused(&mut self, focused: bool) {
        self.term.focus_changed(focused);
    }

    /// Kinds of the shell-integration zones currently in the buffer, in order.
    pub fn zone_kinds(&mut self) -> Vec<ZoneKind> {
        self.term
            .get_semantic_zones()
            .unwrap_or_default()
            .into_iter()
            .map(|z| match z.semantic_type {
                SemanticType::Prompt => ZoneKind::Prompt,
                SemanticType::Input => ZoneKind::Input,
                SemanticType::Output => ZoneKind::Output,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A valid 1x1 PNG.
    const PNG_1X1: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

    fn emu() -> Emulator {
        Emulator::new(GridSize::new(24, 80), Box::new(std::io::sink()))
    }

    /// Forwards what the terminal sends to the program into a channel the test can wait on.
    struct ChannelWriter(std::sync::mpsc::Sender<Vec<u8>>);

    impl Write for ChannelWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.send(buf.to_vec()).ok();
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn image_cells(e: &Emulator, cols: usize, rows: usize) -> usize {
        (0..rows)
            .flat_map(|y| (0..cols).map(move |x| (x, y)))
            .filter(|&(x, y)| e.cell(x, y).is_some_and(|c| c.images > 0))
            .count()
    }

    #[test]
    fn truecolor_foreground_and_background() {
        let mut e = emu();
        e.feed(b"\x1b[38;2;255;128;0m\x1b[48;2;1;2;3mX\x1b[0mY");
        let x = e.cell(0, 0).unwrap();
        assert_eq!(x.text, "X");
        assert_eq!(x.fg, Color::Rgb(255, 128, 0));
        assert_eq!(x.bg, Color::Rgb(1, 2, 3));
        let y = e.cell(1, 0).unwrap();
        assert_eq!((y.fg, y.bg), (Color::Default, Color::Default));
    }

    #[test]
    fn palette_colours() {
        let mut e = emu();
        e.feed(b"\x1b[31mR\x1b[38;5;208mO");
        assert_eq!(e.cell(0, 0).unwrap().fg, Color::Palette(1));
        assert_eq!(e.cell(1, 0).unwrap().fg, Color::Palette(208));
    }

    #[test]
    fn wide_and_combining_characters() {
        let mut e = emu();
        e.feed("日本e\u{301}!".as_bytes());
        let ri = e.cell(0, 0).unwrap();
        assert_eq!((ri.text.as_str(), ri.width), ("日", 2));
        assert_eq!(e.cell(2, 0).unwrap().text, "本");
        // "e" + combining acute accent is one cell, one column.
        let e_acute = e.cell(4, 0).unwrap();
        assert_eq!((e_acute.text.as_str(), e_acute.width), ("e\u{301}", 1));
        assert_eq!(e.cell(5, 0).unwrap().text, "!");
        assert_eq!(e.cursor(), Cursor { x: 6, y: 0 });
    }

    #[test]
    fn emoji_zwj_sequence_is_one_cluster() {
        let mut e = emu();
        let family = "👨\u{200d}👩\u{200d}👧";
        e.feed(format!("{family}|").as_bytes());
        let cell = e.cell(0, 0).unwrap();
        assert_eq!(cell.text, family);
        assert_eq!(cell.width, 2);
        assert_eq!(e.cell(2, 0).unwrap().text, "|");
    }

    #[test]
    fn escape_sequences_may_be_split_across_feeds() {
        let mut e = emu();
        for chunk in [&b"\x1b[38;2;10"[..], b";20;3", b"0mZ"] {
            e.feed(chunk);
        }
        assert_eq!(e.cell(0, 0).unwrap().fg, Color::Rgb(10, 20, 30));
    }

    #[test]
    fn iterm2_inline_image() {
        let mut e = emu();
        e.feed(format!("\x1b]1337;File=inline=1;width=4;height=2:{PNG_1X1}\x07").as_bytes());
        assert_eq!(image_cells(&e, 80, 24), 8, "a 4x2-cell image covers 8 cells");
    }

    #[test]
    fn kitty_graphics_image() {
        let mut e = emu();
        e.feed(format!("\x1b_Ga=T,f=100,c=3,r=2;{PNG_1X1}\x1b\\").as_bytes());
        assert_eq!(image_cells(&e, 80, 24), 6, "c=3,r=2 covers 6 cells");
    }

    #[test]
    fn sixel_image() {
        let mut e = emu();
        // 12x12 pixels of colour 0: two sixel rows of twelve full columns each.
        e.feed(b"\x1bPq#0;2;100;0;0#0!12~-!12~\x1b\\");
        assert!(image_cells(&e, 80, 24) > 0);
    }

    #[test]
    fn osc8_hyperlink() {
        let mut e = emu();
        e.feed(b"\x1b]8;;https://example.com/\x1b\\link\x1b]8;;\x1b\\ plain");
        assert_eq!(e.cell(0, 0).unwrap().hyperlink.as_deref(), Some("https://example.com/"));
        assert_eq!(e.cell(5, 0).unwrap().hyperlink, None);
    }

    #[test]
    fn title_and_working_directory() {
        let mut e = emu();
        assert_eq!(e.title(), "", "no title until the program sets one");
        e.feed(b"\x1b]2;build log\x07\x1b]7;file://host/home/user/src\x07");
        assert_eq!(e.title(), "build log");
        assert_eq!(e.working_directory().as_deref(), Some("file://host/home/user/src"));
        assert_eq!(e.reported_directory(), Some(("host".to_string(), "/home/user/src".into())));
        // Bytes a URL cannot hold as they are arrive percent-encoded.
        e.feed("\x1b]7;file://host/home/user/Zdj%C4%99cia%20%C5%BC/100%25\x07".as_bytes());
        assert_eq!(e.reported_directory(), Some(("host".to_string(), "/home/user/Zdjęcia ż/100%".into())));
    }

    #[test]
    fn shell_integration_zones() {
        let mut e = emu();
        e.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07ls /nope\r\n\x1b]133;C\x07ls: cannot access\r\n\x1b]133;D;2\x07");
        assert_eq!(e.zone_kinds(), [ZoneKind::Prompt, ZoneKind::Input, ZoneKind::Output]);
    }

    #[test]
    fn answers_device_queries() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut e = Emulator::new(GridSize::new(24, 80), Box::new(ChannelWriter(tx)));
        e.feed(b"\x1b[c");
        let reply = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the terminal answers a primary device attributes query");
        assert!(reply.starts_with(b"\x1b[?"), "DA1 reply, got {reply:?}");
    }

    #[test]
    fn resize_keeps_content() {
        let mut e = emu();
        e.feed(b"hello");
        e.resize(GridSize::new(10, 40));
        assert_eq!(e.row_text(0), "hello");
    }

    fn emu_with_replies() -> (Emulator, std::sync::mpsc::Receiver<Vec<u8>>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (Emulator::new(GridSize::new(24, 80), Box::new(ChannelWriter(tx))), rx)
    }

    /// Everything the terminal sent to the program, once it has gone quiet.
    fn sent(rx: &std::sync::mpsc::Receiver<Vec<u8>>) -> Vec<u8> {
        let mut out = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("something is sent");
        while let Ok(more) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
            out.extend(more);
        }
        out
    }

    #[test]
    fn keys_follow_the_kitty_keyboard_protocol_once_a_program_asks_for_it() {
        let (mut e, rx) = emu_with_replies();
        let ctrl = Modifiers { ctrl: true, ..Default::default() };
        let shift = Modifiers { shift: true, ..Default::default() };
        // The classic encodings cannot tell Ctrl+I from Tab, or Shift+Enter from Enter.
        e.key_down(Key::Char('i'), ctrl);
        assert_eq!(sent(&rx), b"\t");
        e.key_down(Key::Enter, shift);
        assert_eq!(sent(&rx), b"\r");

        // "Disambiguate escape codes", as fish, nushell and neovim push at start.
        e.feed(b"\x1b[>1u");
        e.key_down(Key::Char('i'), ctrl);
        assert_eq!(sent(&rx), b"\x1b[105;5u");
        e.key_down(Key::Enter, shift);
        assert_eq!(sent(&rx), b"\x1b[13;2u");
        e.key_down(Key::Escape, Modifiers::default());
        assert_eq!(sent(&rx), b"\x1b[27;1u");
        // Keys that were never ambiguous stay as they are.
        e.key_down(Key::Enter, Modifiers::default());
        assert_eq!(sent(&rx), b"\r");
        // An arrow is the same sequence with the modifier field written out.
        e.key_down(Key::Up, Modifiers::default());
        assert_eq!(sent(&rx), b"\x1b[1;1A");

        // The program pops its flags when it leaves: back to the classic encodings.
        e.feed(b"\x1b[<u");
        e.key_down(Key::Char('i'), ctrl);
        assert_eq!(sent(&rx), b"\t");
    }

    #[test]
    fn kitty_releases_repeats_and_every_key_as_an_escape_code() {
        let (mut e, rx) = emu_with_replies();
        let nothing_sent = |rx: &std::sync::mpsc::Receiver<Vec<u8>>| rx.recv_timeout(std::time::Duration::from_millis(100)).is_err();
        let shift = Modifiers { shift: true, ..Default::default() };
        let ctrl_shift = Modifiers { shift: true, ctrl: true, ..Default::default() };
        // Without the protocol a release is nothing and a repeat is a press.
        e.key_event(Key::Char('a'), Modifiers::default(), KeyAction::Release);
        e.key_event(Key::Char('a'), Modifiers::default(), KeyAction::Repeat);
        assert_eq!(sent(&rx), b"a");
        // Shift is in a printable key's character already; the classic encoding adds nothing.
        e.key_down(Key::Char('A'), shift);
        assert_eq!(sent(&rx), b"A");

        // Disambiguate: text stays text; Ctrl+Shift+I is the key i with both modifiers.
        e.feed(b"\x1b[>1u");
        e.key_down(Key::Char('A'), shift);
        assert_eq!(sent(&rx), b"A");
        e.key_down(Key::Char('I'), ctrl_shift);
        assert_eq!(sent(&rx), b"\x1b[105;6u");
        e.key_event(Key::Up, Modifiers::default(), KeyAction::Release);
        assert!(nothing_sent(&rx), "no releases without flag 2");

        // Disambiguate and event types: a release of a text key is still nothing (it is text),
        // but other keys' repeats and releases are reported.
        e.feed(b"\x1b[=3u");
        e.key_event(Key::Char('a'), Modifiers::default(), KeyAction::Release);
        assert!(nothing_sent(&rx));
        e.key_event(Key::Up, Modifiers::default(), KeyAction::Release);
        assert_eq!(sent(&rx), b"\x1b[1;1:3A");
        e.key_event(Key::Enter, Modifiers::default(), KeyAction::Release);
        assert!(nothing_sent(&rx), "Enter keeps its legacy form without flag 8");
        e.key_event(Key::Char('i'), Modifiers { ctrl: true, ..Default::default() }, KeyAction::Repeat);
        assert_eq!(sent(&rx), b"\x1b[105;5:2u");

        // Every key as an escape code (8), with event types (2), alternate keys (4) and text (16).
        e.feed(b"\x1b[=31u");
        e.key_down(Key::Char('a'), Modifiers::default());
        assert_eq!(sent(&rx), b"\x1b[97;1;97u");
        e.key_down(Key::Char('A'), shift);
        assert_eq!(sent(&rx), b"\x1b[97:65;2;65u");
        e.key_event(Key::Char('A'), shift, KeyAction::Release);
        assert_eq!(sent(&rx), b"\x1b[97:65;2:3u");
        // Typed through an input method, a capital is a press and a release of Shift+a.
        e.type_text("B");
        assert_eq!(sent(&rx), b"\x1b[98:66;2;66u\x1b[98:66;2:3u");
        // Only flag 8: the plainest form.
        e.feed(b"\x1b[=8u");
        e.key_down(Key::Char('a'), Modifiers::default());
        assert_eq!(sent(&rx), b"\x1b[97u");
    }

    #[test]
    fn the_screen_is_read_as_text_with_the_cursor_in_it() {
        let mut e = Emulator::new(GridSize::new(4, 20), Box::new(std::io::sink()));
        e.feed(b"one\r\nprompt$ ");
        let (text, caret) = e.screen_text();
        assert_eq!(text, "one\nprompt$ \n\n");
        assert_eq!(caret, "one\nprompt$ ".chars().count());
        e.feed("é漢x".as_bytes());
        let (text, caret) = e.screen_text();
        assert!(text.starts_with("one\nprompt$ é漢x"));
        assert_eq!(caret, "one\nprompt$ é漢x".chars().count(), "a wide character is one character, not two cells");
    }

    #[test]
    fn a_selection_is_placed_in_the_text_a_screen_reader_reads() {
        let mut e = Emulator::new(GridSize::new(4, 20), Box::new(std::io::sink()));
        e.feed("one two\r\né漢x end\r\n$ ".as_bytes());
        let (text, _) = e.screen_text();
        assert_eq!(text, "one two\né漢x end\n$ \n");
        let top = e.top_row(0);
        let at = |row: i64, col: usize| Point { row: top + row, col };
        let selected = |a: Point, b: Point| {
            e.screen_selection(a, b).map(|(from, to)| text.chars().skip(from).take(to - from).collect::<String>())
        };
        assert_eq!(selected(at(0, 4), at(0, 6)).as_deref(), Some("two"));
        assert_eq!(selected(at(0, 6), at(0, 4)).as_deref(), Some("two"), "dragged backwards");
        // é is in column 0, 漢 in columns 1 and 2, x in column 3.
        assert_eq!(e.screen_selection(at(1, 1), at(1, 3)), Some((9, 11)), "a wide character is one character");
        assert_eq!(selected(at(1, 1), at(1, 3)).as_deref(), Some("漢x"));
        assert_eq!(selected(at(1, 2), at(1, 3)).as_deref(), Some("x"), "its second half alone selects nothing, as when copying");
        assert_eq!(selected(at(1, 0), at(1, 1)).as_deref(), Some("é漢"));
        // A whole row, as a triple click selects it: the blanks after its end are not text.
        assert_eq!(selected(at(0, 0), at(0, 19)).as_deref(), Some("one two"));
        assert_eq!(selected(at(2, 0), at(2, 19)).as_deref(), Some("$ "), "up to the cursor");
        assert_eq!(e.screen_selection(at(0, 10), at(0, 15)), None, "nothing but blanks after the line's end");
        assert_eq!(selected(at(0, 4), at(1, 0)).as_deref(), Some("two\né"), "the line break between rows is part of it");
        assert_eq!(e.screen_selection(at(-5, 0), at(3, 19)), Some((0, text.chars().count())), "everything");

        // With history: only what is on the screen is reported.
        for n in 0..10 {
            e.feed(format!("\r\nline {n}").as_bytes());
        }
        let (text, _) = e.screen_text();
        assert_eq!(text, "line 6\nline 7\nline 8\nline 9");
        let (first, top) = (e.top_row(e.scrollback_len()), e.top_row(0));
        assert!(first < top);
        assert_eq!(e.screen_selection(Point { row: first, col: 0 }, Point { row: top - 1, col: 19 }), None, "in the history only");
        assert_eq!(e.screen_selection(Point { row: first, col: 0 }, Point { row: top + 1, col: 3 }), Some((0, 11)));
        assert_eq!(e.screen_selection(Point { row: first, col: 0 }, Point { row: top + 3, col: 19 }), Some((0, 27)));
    }

    #[test]
    fn a_copy_can_keep_the_look_of_the_text() {
        let mut e = Emulator::new(GridSize::new(4, 30), Box::new(std::io::sink()));
        e.feed(b"plain \x1b[1;31mbold red\x1b[0m <&>\r\n\x1b[3;4mslanted\x1b[0m   \x1b[42m  \x1b[0m  \r\nlast");
        let plain = e.default_text_attributes();
        let css = |c: Rgb| format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2);
        let red = e.text_run_at(0, 7, 30).unwrap().attributes.fg;
        let green = e.text_run_at(1, 10, 30).unwrap().attributes.bg;
        let html = e.html_between(Point { row: 0, col: 0 }, Point { row: 2, col: 29 }, "JetBrains Mono\"; x");
        let expected = format!(
            concat!(
                "<div style=\"font-family:'JetBrains Mono x',monospace;white-space:pre;color:{fg};background-color:{bg}\">",
                "plain <span style=\"color:{red};font-weight:bold;\">bold red</span> &lt;&amp;&gt;<br>",
                "<span style=\"font-style:italic;text-decoration:underline;\">slanted</span>   <span style=\"background-color:{green};\">  </span><br>",
                "last</div>"
            ),
            fg = css(plain.fg),
            bg = css(plain.bg),
            red = css(red),
            green = css(green),
        );
        assert_eq!(html, expected);
        // Part of one row, as a selection inside a line is.
        assert!(e.html_between(Point { row: 0, col: 6 }, Point { row: 0, col: 9 }, "Mono").contains(">bold</span></div>"));
    }

    #[test]
    fn a_copy_can_be_rich_text() {
        let mut e = Emulator::new(GridSize::new(4, 30), Box::new(std::io::sink()));
        e.feed("plain \x1b[1;31mbold {red}\x1b[0m a\\b\r\n\x1b[3;4;9mz\u{142}\u{1f600}\x1b[0m   \x1b[42m  \x1b[0m  \r\nlast".as_bytes());
        let plain = e.default_text_attributes();
        let rgb = |c: Rgb| format!("\\red{}\\green{}\\blue{};", c.0, c.1, c.2);
        let red = e.text_run_at(0, 7, 30).unwrap().attributes.fg;
        let green = e.text_run_at(1, 7, 30).unwrap().attributes.bg;
        let rtf = e.rtf_between(Point { row: 0, col: 0 }, Point { row: 2, col: 29 }, "JetBrains Mono;}{", 22);
        let expected = format!(
            concat!(
                "{{\\rtf1\\ansi\\ansicpg1252\\deff0{{\\fonttbl{{\\f0\\fmodern\\fcharset0 JetBrains Mono;}}}}",
                "{{\\colortbl ;{fg}{bg}{red}{green}}}\\pard\\f0\\fs22",
                "{{\\cf1\\chshdng0\\chcbpat2 plain }}{{\\cf3\\chshdng0\\chcbpat2\\b bold \\{{red\\}}}}{{\\cf1\\chshdng0\\chcbpat2  a\\\\b}}\\line ",
                "{{\\cf1\\chshdng0\\chcbpat2\\i\\ul\\strike z\\u322?\\u-10179?\\u-8704?}}{{\\cf1\\chshdng0\\chcbpat2    }}{{\\cf1\\chshdng0\\chcbpat4   }}\\line ",
                "{{\\cf1\\chshdng0\\chcbpat2 last}}}}"
            ),
            fg = rgb(plain.fg),
            bg = rgb(plain.bg),
            red = rgb(red),
            green = rgb(green),
        );
        assert_eq!(rtf, expected);
    }

    #[test]
    fn a_screen_reader_is_told_how_a_run_of_text_looks() {
        let mut e = Emulator::new(GridSize::new(4, 40), Box::new(std::io::sink()));
        e.feed("ab \x1b[1;31mBOLD\x1b[0m \x1b[3;4;9;48;2;0;0;255m漢z\x1b[0m end\r\n".as_bytes());
        e.feed(b"\x1b[7mrev\x1b[0m\x1b[4:3mwavy\x1b[0m\x1b[21mtwo\x1b[0m");
        let plain = e.default_text_attributes();
        assert!(!plain.bold && !plain.italic && !plain.strikethrough && plain.underline == UnderlineKind::None);
        assert_eq!((plain.fg, plain.bg), (e.frame(0).default_fg, e.frame(0).default_bg));

        // Row 0 is "ab BOLD 漢z end": 14 characters in 15 columns.
        let len = e.row_text(0).chars().count();
        assert_eq!(len, 14);
        let run = |at: usize| e.text_run_at(0, at, len).unwrap();
        assert_eq!(run(1), TextRun { start: 0, end: 3, attributes: plain });
        let bold = run(4);
        assert_eq!((bold.start, bold.end), (3, 7));
        let drawn = e.frame(0).rows[0].cells.iter().find(|cell| cell.col == 3).unwrap().fg;
        assert_eq!(bold.attributes, TextAttributes { bold: true, fg: drawn, ..plain }, "the colour is the one drawn");
        assert_ne!(drawn, plain.fg);
        assert_eq!(run(7), TextRun { start: 7, end: 8, attributes: plain });
        let fancy = TextAttributes { italic: true, underline: UnderlineKind::Single, strikethrough: true, bg: Rgb(0, 0, 255), ..plain };
        assert_eq!(run(8), TextRun { start: 8, end: 10, attributes: fancy }, "a wide character is one character");
        assert_eq!(run(9), run(8));
        assert_eq!(run(13), TextRun { start: 10, end: 14, attributes: plain }, "it ends where the row's text ends");
        assert_eq!(e.text_run_at(0, 14, len), None);
        assert_eq!(e.text_run_at(0, 1, 2), Some(TextRun { start: 0, end: 2, attributes: plain }), "nothing past the given length");

        // Row 1 is "revwavytwo".
        let run = |at: usize| e.text_run_at(1, at, 10).unwrap();
        assert_eq!(run(0), TextRun { start: 0, end: 3, attributes: TextAttributes { fg: plain.bg, bg: plain.fg, ..plain } });
        assert_eq!(run(5), TextRun { start: 3, end: 7, attributes: TextAttributes { underline: UnderlineKind::Curly, ..plain } });
        assert_eq!(run(9), TextRun { start: 7, end: 10, attributes: TextAttributes { underline: UnderlineKind::Double, ..plain } });
        // Past the row's cells (the blanks up to a cursor, say) text is plain.
        assert_eq!(e.text_run_at(1, 12, 14), Some(TextRun { start: 10, end: 14, attributes: plain }));
        assert_eq!(e.text_run_at(2, 0, 0), None, "an empty row");
        assert_eq!(e.text_run_at(9, 0, 5), None, "no such row");

        // A hyperlink is drawn underlined, so it is reported so.
        e.feed(b"\r\n\x1b]8;;https://example.org\x1b\\link\x1b]8;;\x1b\\ x");
        assert_eq!(e.text_run_at(2, 0, 6), Some(TextRun { start: 0, end: 4, attributes: TextAttributes { underline: UnderlineKind::Single, ..plain } }));
    }

    #[test]
    fn keys_are_encoded_for_the_current_mode() {
        let (mut e, rx) = emu_with_replies();
        e.key_down(Key::Up, Modifiers::default());
        assert_eq!(sent(&rx), b"\x1b[A");
        // Application cursor keys (DECCKM), as vim and less enable.
        e.feed(b"\x1b[?1h");
        e.key_down(Key::Up, Modifiers::default());
        assert_eq!(sent(&rx), b"\x1bOA");
        e.key_down(Key::Char('c'), Modifiers { ctrl: true, ..Default::default() });
        assert_eq!(sent(&rx), b"\x03");
        e.key_down(Key::Enter, Modifiers::default());
        assert_eq!(sent(&rx), b"\r");
        e.key_down(Key::Backspace, Modifiers::default());
        assert_eq!(sent(&rx), b"\x7f");
    }

    #[test]
    fn paste_is_bracketed_only_when_requested() {
        let (mut e, rx) = emu_with_replies();
        e.paste("ls");
        assert_eq!(sent(&rx), b"ls");
        e.feed(b"\x1b[?2004h");
        e.paste("ls");
        assert_eq!(sent(&rx), b"\x1b[200~ls\x1b[201~");
    }

    #[test]
    fn frame_resolves_colours_and_reverse_video() {
        let mut e = emu();
        e.feed(b"\x1b[38;2;10;20;30ma\x1b[0m \x1b[7mb\x1b[0m\x1b[1mc");
        let frame = e.frame(0);
        let cells = &frame.rows[0].cells;
        // The blank between "a" and "b" draws nothing and is left out.
        assert_eq!(cells.iter().map(|c| c.col).collect::<Vec<_>>(), [0, 2, 3]);
        assert_eq!((cells[0].fg, cells[0].bg), (Rgb(10, 20, 30), None));
        assert_eq!((cells[1].fg, cells[1].bg), (frame.default_bg, Some(frame.default_fg)));
        assert!(cells[2].style.bold && !cells[0].style.bold);
        assert_eq!(frame.cursor, Some(Cursor { x: 4, y: 0 }));
        assert_eq!(frame.rows.len(), 24);
    }

    #[test]
    fn frame_can_show_scrollback() {
        let mut e = emu();
        for i in 1..=100 {
            e.feed(format!("line {i}\r\n").as_bytes());
        }
        // 100 lines plus the empty prompt row: rows 78..=100 and a blank are on screen.
        assert_eq!(e.scrollback_len(), 77);
        let text = |f: &Frame, y: usize| f.rows[y].cells.iter().map(|c| c.text.as_str()).collect::<String>();
        assert_eq!(text(&e.frame(0), 0), "line78");
        let back = e.frame(10);
        assert_eq!(text(&back, 0), "line68");
        assert_eq!(back.cursor, None, "the cursor is below the scrolled view");
        // Asking for more history than exists stops at the oldest row.
        assert_eq!(text(&e.frame(10_000), 0), "line1");
    }

    #[test]
    fn frame_carries_image_slices() {
        let mut e = emu();
        e.feed(format!("\x1b]1337;File=inline=1;width=4;height=2:{PNG_1X1}\x07").as_bytes());
        let frame = e.frame(0);
        // A 4x2-cell image: one slice per row, each spanning the full width and half the height.
        for (y, (top, bottom)) in [(0.0, 0.5), (0.5, 1.0)].into_iter().enumerate() {
            let [slice] = frame.rows[y].images.as_slice() else {
                panic!("row {y} has {} slices", frame.rows[y].images.len());
            };
            assert_eq!((slice.col, slice.cols), (0, 4));
            assert_eq!((slice.left, slice.right), (0.0, 1.0));
            assert_eq!((slice.top, slice.bottom), (top, bottom));
        }
        assert_eq!(frame.rows[0].images[0].image, frame.rows[1].images[0].image);
        assert!(frame.rows[2].images.is_empty());

        let pixels = frame.rows[0].images[0].image.decode().expect("the PNG decodes");
        assert_eq!((pixels.width, pixels.height, pixels.rgba.len()), (1, 1, 4));
    }

    #[test]
    fn an_image_that_ends_inside_a_cell_leaves_the_rest_of_it_uncovered() {
        let mut e = emu();
        // Cells are 8x16 pixels here: 20x24 pixels is two and a half columns, one and a half rows.
        e.feed(format!("\x1b]1337;File=inline=1;width=20px;height=24px;preserveAspectRatio=0:{PNG_1X1}\x07").as_bytes());
        let frame = e.frame(0);
        let [first] = frame.rows[0].images.as_slice() else { panic!("one slice in the first row") };
        let [second] = frame.rows[1].images.as_slice() else { panic!("one slice in the second row") };
        assert_eq!((first.col, first.cols), (0, 3));
        assert_eq!(first.uncovered, [0.0, 0.0, 0.5, 0.0], "half of the third column");
        assert_eq!(second.uncovered, [0.0, 0.0, 0.5, 0.5], "and half of the second row");
        assert!(frame.rows[2].images.is_empty());
        // The parts of the image shown match the parts of the cells covered.
        assert!((first.bottom - first.top - 2.0 / 3.0).abs() < 1e-4);
        assert!((second.bottom - second.top - 1.0 / 3.0).abs() < 1e-4);
    }

    #[test]
    fn copies_text_between_points() {
        let mut e = emu();
        e.feed("alpha beta\r\n日本 gamma   \r\ndelta".as_bytes());
        let p = |row, col| Point { row, col };
        assert_eq!(e.text_between(p(0, 6), p(0, 9)), "beta");
        // Either order; a row taken to its end loses the blanks after its last character.
        assert_eq!(e.text_between(p(2, 2), p(0, 6)), "beta\n日本 gamma\ndel");
        // "日" covers columns 0 and 1: it is selected through its first column.
        assert_eq!(e.text_between(p(1, 0), p(1, 3)), "日本");
        assert_eq!(e.text_between(p(1, 2), p(1, 3)), "本");
    }

    #[test]
    fn copied_text_rejoins_wrapped_lines() {
        let mut e = Emulator::new(GridSize::new(5, 10), Box::new(std::io::sink()));
        e.feed(b"0123456789abcde\r\nnext");
        let all = e.text_between(Point { row: 0, col: 0 }, Point { row: 2, col: 9 });
        assert_eq!(all, "0123456789abcde\nnext");
    }

    #[test]
    fn copies_from_scrollback_by_session_row() {
        let mut e = emu();
        for i in 1..=100 {
            e.feed(format!("line {i}\r\n").as_bytes());
        }
        let frame = e.frame(0);
        assert_eq!(frame.top_row, 77);
        // Row 0 of the session is "line 1" no matter how far the output has scrolled.
        assert_eq!(e.text_between(Point { row: 0, col: 0 }, Point { row: 1, col: 99 }), "line 1\nline 2");
    }

    #[test]
    fn finds_words_for_double_click() {
        let mut e = emu();
        e.feed("see ~/src/st-core/lib.rs:42 (日本語) ok".as_bytes());
        let word = |col| {
            let (a, b) = e.word_at(Point { row: 0, col }).unwrap();
            e.text_between(a, b)
        };
        assert_eq!(word(1), "see");
        assert_eq!(word(10), "~/src/st-core/lib.rs:42");
        assert_eq!(word(28), "(", "punctuation outside paths is a word of its own");
        assert_eq!(word(31), "日本語");
        assert_eq!(e.word_at(Point { row: 0, col: 79 }), None, "nothing past the end of the line");
        // With delimiters of one's own (wordDelimiters), they and white space end a word.
        let delimited = |col, delimiters| {
            let (a, b) = e.word_at_with(Point { row: 0, col }, Some(delimiters)).unwrap();
            e.text_between(a, b)
        };
        assert_eq!(delimited(7, "/"), "src", "a slash ends a word now");
        assert_eq!(delimited(12, "/"), "st-core");
        assert_eq!(delimited(19, "/:"), "lib.rs");
        assert_eq!(delimited(1, "/"), "see");
    }

    #[test]
    fn indistinguishable_colours_are_adjusted_when_asked() {
        let palette = Palette {
            foreground: Rgb(200, 200, 200),
            background: Rgb(30, 30, 30),
            cursor: Rgb(255, 255, 255),
            ansi: std::array::from_fn(|_| Rgb(40, 40, 40)),
        };
        let mut e = emu();
        e.set_options(Options { palette: Some(palette.clone()), ..Options::default() });
        e.feed(b"\x1b[30mA\x1b[38;2;35;35;35mB\x1b[0m");
        let colours = |e: &Emulator| (e.frame(0).rows[0].cells[0].fg, e.frame(0).rows[0].cells[1].fg);
        assert_eq!(colours(&e), (Rgb(40, 40, 40), Rgb(35, 35, 35)), "as asked for by default");
        e.set_options(Options { palette: Some(palette.clone()), adjust_colors: AdjustColors::Indexed, ..Options::default() });
        let (a, b) = colours(&e);
        assert!(contrast(a, Rgb(30, 30, 30)) >= MIN_CONTRAST && a.0 > 40, "a scheme colour is lightened: {a:?}");
        assert_eq!(b, Rgb(35, 35, 35), "an exact colour is left alone with indexed");
        e.set_options(Options { palette: Some(palette), adjust_colors: AdjustColors::Always, ..Options::default() });
        assert!(contrast(colours(&e).1, Rgb(30, 30, 30)) >= MIN_CONTRAST);
        // Already readable text stays as it is.
        assert_eq!(distinguishable(Rgb(200, 200, 200), Rgb(30, 30, 30)), Rgb(200, 200, 200));
    }

    #[test]
    fn bold_text_is_bold_or_bright_as_asked() {
        let test_palette = || Palette {
            foreground: Rgb(200, 200, 200),
            background: Rgb(0, 0, 0),
            cursor: Rgb(255, 255, 255),
            ansi: std::array::from_fn(|i| Rgb(i as u8 * 10, 0, 0)),
        };
        let mut e = emu();
        e.set_options(Options { palette: Some(test_palette()), ..Options::default() });
        e.feed(b"\x1b[1;31mX\x1b[0m");
        let cell = |e: &Emulator| e.frame(0).rows[0].cells[0].clone();
        let (bold, red) = (cell(&e).style.bold, cell(&e).fg);
        assert!(bold, "bold by default");
        e.set_options(Options { palette: Some(test_palette()), intense_bold: false, intense_bright: true, ..Options::default() });
        let bright = cell(&e);
        assert!(!bright.style.bold);
        assert_eq!(bright.fg, test_palette().ansi[9], "red in its bright variant");
        assert_ne!(bright.fg, red);
    }

    #[test]
    fn typed_text_reaches_the_program() {
        let (mut e, rx) = emu_with_replies();
        e.type_text("zażółć");
        assert_eq!(String::from_utf8(sent(&rx)).unwrap(), "zażółć");
    }

    #[test]
    fn mouse_is_reported_only_when_the_program_asks() {
        let (mut e, rx) = emu_with_replies();
        assert!(!e.wants_mouse());
        e.mouse(MouseAction::Press, Some(MouseButton::Left), 4, 2, Modifiers::default());
        assert!(rx.recv_timeout(std::time::Duration::from_millis(100)).is_err(), "nothing is sent");

        // Button tracking with SGR coordinates, as vim's `set mouse=a` enables.
        e.feed(b"\x1b[?1000h\x1b[?1006h");
        assert!(e.wants_mouse());
        e.mouse(MouseAction::Press, Some(MouseButton::Left), 4, 2, Modifiers::default());
        assert_eq!(sent(&rx), b"\x1b[<0;5;3M");
        e.mouse(MouseAction::Release, Some(MouseButton::Left), 4, 2, Modifiers::default());
        assert_eq!(sent(&rx), b"\x1b[<0;5;3m");
        e.mouse(MouseAction::Press, Some(MouseButton::WheelDown), 0, 0, Modifiers::default());
        assert_eq!(sent(&rx), b"\x1b[<65;1;1M");
    }

    #[test]
    fn wheel_scrolls_pagers_on_the_alternate_screen() {
        let (mut e, rx) = emu_with_replies();
        e.feed(b"\x1b[?1049h");
        assert!(e.alt_screen() && !e.wants_mouse());
        e.mouse(MouseAction::Press, Some(MouseButton::WheelDown), 0, 0, Modifiers::default());
        let keys = sent(&rx);
        assert!(!keys.is_empty() && keys.chunks(3).all(|k| k == b"\x1b[B"), "arrow-down keys, got {keys:?}");
    }

    #[test]
    fn cursor_shape_follows_the_program() {
        let mut e = emu();
        let f = e.frame(0);
        assert_eq!((f.cursor_shape, f.cursor_blinks), (CursorShape::Block, false));
        e.feed(b"\x1b[5 q");
        let f = e.frame(0);
        assert_eq!((f.cursor_shape, f.cursor_blinks), (CursorShape::Bar, true));
        e.feed(b"\x1b[4 q");
        assert_eq!(e.frame(0).cursor_shape, CursorShape::Underline);
        e.feed(b"\x1b[?25l");
        assert_eq!(e.frame(0).cursor, None, "the program hid the cursor");
    }

    #[test]
    fn row_fingerprint_tracks_appearance() {
        let mut e = emu();
        e.feed(b"same\r\nsame\r\n\x1b[31msame\x1b[0m\r\nother");
        let f = e.frame(0);
        let print = |y: usize| f.rows[y].fingerprint();
        assert_eq!(print(0), print(1));
        assert_ne!(print(0), print(2), "colour is part of the look");
        assert_ne!(print(0), print(3));
    }

    #[test]
    fn options_set_colours_history_and_cursor() {
        let mut ansi = [Rgb(0, 0, 0); 16];
        ansi[1] = Rgb(0xC5, 0x0F, 0x1F);
        let options = Options {
            palette: Some(Palette {
                foreground: Rgb(0xCC, 0xCC, 0xCC),
                background: Rgb(0x0C, 0x0C, 0x0C),
                cursor: Rgb(0xFF, 0xFF, 0xFF),
                ansi,
            }),
            scrollback: 5,
            cursor: (CursorShape::Bar, true),
            ..Options::default()
        };
        let mut e = Emulator::with_options(GridSize::new(3, 20), Box::new(std::io::sink()), options);
        e.feed(b"\x1b[31mred\x1b[0m plain \x1b[38;5;196mcube");
        let f = e.frame(0);
        assert_eq!((f.default_fg, f.default_bg), (Rgb(0xCC, 0xCC, 0xCC), Rgb(0x0C, 0x0C, 0x0C)));
        assert_eq!(f.cursor_color, Rgb(0xFF, 0xFF, 0xFF));
        assert_eq!((f.cursor_shape, f.cursor_blinks), (CursorShape::Bar, true));
        let cells = &f.rows[0].cells;
        assert_eq!(cells[0].fg, Rgb(0xC5, 0x0F, 0x1F), "ANSI red comes from the scheme");
        assert_eq!(cells[3].fg, Rgb(0xCC, 0xCC, 0xCC), "default text uses the scheme's foreground");
        assert_eq!(cells.last().unwrap().fg, Rgb(255, 0, 0), "the 256-colour cube is not the scheme's");

        // A program that asks for a steady block gets it, whatever the default is.
        e.feed(b"\x1b[2 q");
        assert_eq!(e.frame(0).cursor_shape, CursorShape::Block);

        for i in 0..20 {
            e.feed(format!("\r\nline {i}").as_bytes());
        }
        assert_eq!(e.scrollback_len(), 5);
    }

    #[test]
    fn tail_text_is_what_a_tool_reads() {
        let mut e = Emulator::new(GridSize::new(4, 10), Box::new(std::io::sink()));
        e.feed(b"$ make\r\n0123456789abc\r\nerror: no rule   \r\n$ ");
        assert_eq!(e.tail_text(100), "$ make\n0123456789abc\nerror: no rule\n$");
        assert_eq!(e.tail_text(2), "error: no rule\n$");
        assert_eq!(Emulator::new(GridSize::new(4, 10), Box::new(std::io::sink())).tail_text(10), "");
    }

    #[test]
    fn shell_marks_are_reported_as_they_arrive() {
        let mut e = emu();
        e.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07ls /nope\r\n\x1b]133;C\x07ls: cannot access\r\n\x1b]133;D;2\x07");
        assert_eq!(e.take_shell_marks(), ["A", "B", "C", "D;2"]);
        assert!(e.take_shell_marks().is_empty(), "each mark is reported once");

        // Split anywhere, ended by ESC \ instead of BEL, with other sequences around.
        for chunk in [&b"\x1b[31mx\x1b]2;a title\x07\x1b"[..], b"]13", b"3;D", b";0\x1b", b"\\\x1b]133;A\x1b\\"] {
            e.feed(chunk);
        }
        assert_eq!(e.take_shell_marks(), ["D;0", "A"]);

        // A long OSC (an inline image) that happens to start like a mark is not one.
        let mut long = b"\x1b]133;".to_vec();
        long.extend(std::iter::repeat_n(b'x', 500));
        long.push(0x07);
        e.feed(&long);
        assert!(e.take_shell_marks().is_empty());
        // The engine still records the zones from the same bytes.
        assert!(!e.zone_kinds().is_empty());
    }

    #[test]
    fn changed_options_recolour_a_running_terminal() {
        let mut emulator = Emulator::new(GridSize::new(4, 20), Box::new(std::io::sink()));
        emulator.feed(b"plain \x1b[31mred");
        let palette = Palette {
            foreground: Rgb(1, 2, 3),
            background: Rgb(4, 5, 6),
            cursor: Rgb(7, 8, 9),
            ansi: [Rgb(200, 10, 10); 16],
        };
        emulator.set_options(Options { palette: Some(palette), scrollback: 100, cursor: (CursorShape::Bar, true), ..Options::default() });
        let frame = emulator.frame(0);
        assert_eq!((frame.default_fg, frame.default_bg), (Rgb(1, 2, 3), Rgb(4, 5, 6)));
        // Text that was already there follows: default colour and palette colour alike.
        assert_eq!(frame.rows[0].cells[0].fg, Rgb(1, 2, 3));
        assert_eq!(frame.rows[0].cells[6].fg, Rgb(200, 10, 10));
        assert_eq!(frame.cursor_shape, CursorShape::Bar);
    }

    #[test]
    fn programs_can_set_the_clipboard_notify_and_ring_the_bell() {
        let mut emulator = Emulator::new(GridSize::new(4, 40), Box::new(std::io::sink()));
        // OSC 52: "hello" for the clipboard, "sel" for the primary selection; then OSC 9 and
        // OSC 777 notifications and a bell.
        emulator.feed(b"\x1b]52;c;aGVsbG8=\x07\x1b]52;p;c2Vs\x07\x1b]9;build done\x07\x1b]777;notify;Tests;all green\x07\x07");
        assert_eq!(
            emulator.take_requests(),
            [
                Request::SetClipboard { text: "hello".into(), primary: false },
                Request::SetClipboard { text: "sel".into(), primary: true },
                Request::Notify { title: None, body: "build done".into() },
                Request::Notify { title: Some("Tests".into()), body: "all green".into() },
                Request::Bell,
            ]
        );
        assert_eq!(emulator.take_requests(), [], "each request is handed over once");
    }

    #[test]
    fn links_are_hyperlinks_or_addresses_in_the_text() {
        let mut emulator = Emulator::new(GridSize::new(4, 60), Box::new(std::io::sink()));
        emulator.feed(b"see \x1b]8;;https://example.org/docs\x1b\\the docs\x1b]8;;\x1b\\ or https://example.com/a?b=1.\r\nplain words");
        let at = |row: i64, col: usize| emulator.link_at(Point { row, col });
        assert_eq!(at(0, 6).as_deref(), Some("https://example.org/docs"), "a hyperlink, by its target");
        assert_eq!(at(0, 20).as_deref(), Some("https://example.com/a?b=1"), "an address, without the full stop");
        assert_eq!(at(0, 1), None);
        assert_eq!(at(1, 2), None);
    }

    #[test]
    fn a_program_can_report_its_state() {
        let mut emulator = Emulator::new(GridSize::new(4, 40), Box::new(std::io::sink()));
        emulator.feed(b"\x1b]7501;state=working\x07text\x1b]7501;state=blocked:kind=question\x07");
        // A report can arrive in pieces, and end with ST instead of BEL.
        emulator.feed(b"\x1b]7501;state=er");
        emulator.feed(b"ror:message=build failed\x1b\\\x1b]7501;state=dancing\x07\x1b]133;D;0\x07");
        let status = |state, kind: Option<&str>, message: Option<&str>| {
            Request::Status(ProgramStatus { state, kind: kind.map(String::from), message: message.map(String::from) })
        };
        assert_eq!(
            emulator.take_requests(),
            [
                status(ProgramState::Working, None, None),
                status(ProgramState::Blocked, Some("question"), None),
                status(ProgramState::Error, None, Some("build failed")),
            ],
            "an unknown state is ignored"
        );
        assert_eq!(emulator.take_shell_marks(), ["D;0"], "status reports are not shell marks");
        assert_eq!(emulator.row_text(0), "text");
    }
}

