//! Terminal emulation core for smarterterm.
//!
//! A thin layer over `wezterm-term` (MIT). The rest of the workspace talks to [`Emulator`] and the
//! plain data types here, never to `wezterm-term` directly, so the engine can be replaced without
//! touching the renderer or the daemon.

use std::io::Write;
use std::sync::Arc;

use wezterm_term::color::{ColorAttribute, ColorPalette, SrgbaTuple};
use wezterm_term::{
    Intensity, KeyCode, KeyModifiers, Line, SemanticType, Terminal, TerminalConfiguration,
    TerminalSize, Underline,
};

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl From<SrgbaTuple> for Rgb {
    fn from(c: SrgbaTuple) -> Self {
        let (r, g, b, _) = c.to_srgb_u8();
        Rgb(r, g, b)
    }
}

/// Text decoration of a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
}

/// One cell as the renderer draws it: colours resolved against the palette, reverse video applied.
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// One visible row. Cells that would draw nothing (blank, default background) are left out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RenderRow {
    pub cells: Vec<RenderCell>,
}

/// Everything needed to paint the terminal once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub rows: Vec<RenderRow>,
    /// Cursor cell, if it is visible in this view.
    pub cursor: Option<Cursor>,
    pub default_fg: Rgb,
    pub default_bg: Rgb,
    pub cursor_color: Rgb,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

#[derive(Debug)]
struct Config {
    scrollback: usize,
}

impl TerminalConfiguration for Config {
    fn scrollback_size(&self) -> usize {
        self.scrollback
    }

    fn color_palette(&self) -> ColorPalette {
        ColorPalette::default()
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

/// One terminal screen with scrollback: feed it the program's output, read back cells.
pub struct Emulator {
    term: Terminal,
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
        let term = Terminal::new(
            size.to_terminal_size(),
            Arc::new(Config { scrollback: 10_000 }),
            TERM_PROGRAM,
            env!("CARGO_PKG_VERSION"),
            to_program,
        );
        Self { term }
    }

    /// Feed bytes written by the program. Chunks may split escape sequences anywhere.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.term.advance_bytes(bytes);
    }

    pub fn resize(&mut self, size: GridSize) {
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

    /// Window title set by the program (OSC 0/2).
    pub fn title(&self) -> &str {
        self.term.get_title()
    }

    /// Working directory reported by the shell (OSC 7), as a URL string.
    pub fn working_directory(&self) -> Option<String> {
        self.term.get_current_dir().map(|u| u.to_string())
    }

    /// Rows of history above the screen that can be scrolled back to.
    pub fn scrollback_len(&self) -> usize {
        let screen = self.term.screen();
        screen.scrollback_rows().saturating_sub(screen.physical_rows)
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

        let rows = screen
            .lines_in_phys_range(range)
            .iter()
            .map(|line| {
                let mut cells = Vec::new();
                for cell in line.visible_cells() {
                    let attrs = cell.attrs();
                    let mut fg: Rgb = palette.resolve_fg(attrs.foreground()).into();
                    let mut bg = match attrs.background() {
                        ColorAttribute::Default => None,
                        other => Some(Rgb::from(palette.resolve_bg(other))),
                    };
                    if attrs.reverse() {
                        let old_fg = fg;
                        fg = bg.unwrap_or(default_bg);
                        bg = Some(old_fg);
                    }
                    let style = Style {
                        bold: attrs.intensity() == Intensity::Bold,
                        dim: attrs.intensity() == Intensity::Half,
                        italic: attrs.italic(),
                        underline: attrs.underline() != Underline::None,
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
                RenderRow { cells }
            })
            .collect();

        let pos = self.term.cursor_pos();
        // wezterm-term does not re-export the visibility enum; its default value is "visible".
        let visible = pos.visibility == Default::default();
        let cursor = (scrolled_back == 0 && visible && pos.y >= 0)
            .then_some(Cursor { x: pos.x, y: pos.y.max(0) as usize });

        Frame { rows, cursor, default_fg, default_bg, cursor_color: palette.cursor_bg.into() }
    }

    /// Send a key press to the program, encoded for the modes it has enabled.
    pub fn key_down(&mut self, key: Key, mods: Modifiers) {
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
        let mut flags = KeyModifiers::NONE;
        flags.set(KeyModifiers::SHIFT, mods.shift);
        flags.set(KeyModifiers::CTRL, mods.ctrl);
        flags.set(KeyModifiers::ALT, mods.alt);
        // The only failure is a closed PTY, which the reader side reports as the program exiting.
        self.term.key_down(code, flags).ok();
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
        e.feed(b"\x1b]2;build log\x07\x1b]7;file://host/home/user/src\x07");
        assert_eq!(e.title(), "build log");
        assert_eq!(e.working_directory().as_deref(), Some("file://host/home/user/src"));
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
}
