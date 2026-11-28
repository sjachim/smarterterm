//! A terminal's state written back out as escape sequences: what lets a window attach to a
//! session that kept running without one.
//!
//! The session host feeds an [`Emulator`] while no window is open. When one attaches, the host
//! sends [`Emulator::snapshot`] and the window feeds those bytes to an emulator of its own,
//! which then shows what the host's does. Escape sequences were chosen over a private format
//! because every emulator already reads them: the receiving side needs no code of its own, and
//! the engine behind [`Emulator`] can change on either side without the two having to agree
//! on anything but the terminal's language.
//!
//! The snapshot is as large as what it shows (history rows times their width), however much
//! the program printed to get there.
//!
//! **What it carries:** the text of the history and the screen, with wide characters and
//! combined ones; colours and text attributes; hyperlinks (OSC 8); which cells are prompt,
//! typed text or output (OSC 133), so command blocks survive; which rows were wrapped, so they
//! reflow and copy as one line; the alternate screen; the cursor's place, shape and
//! visibility; the colours and attributes the next output will have; the scroll margins; the
//! keyboard and mouse modes (application cursor keys and keypad, bracketed paste, mouse
//! tracking and its encoding, focus reports, the kitty keyboard flags); insert, origin,
//! auto-wrap and reverse-video modes; the line-drawing character set; the title and the
//! working directory.
//!
//! **What it loses**, because the engine does not let it be read or because nothing was done
//! about it yet:
//!
//! - **Images** over a budget, and kitty's list of images by id: see `snapshot_images`, which
//!   carries the images in a string at the end that [`Emulator::feed_snapshot`] reads.
//! - **The normal screen and its history while a full-screen program is showing** (the engine
//!   only shows the screen that is active). The session host sends a second snapshot when the
//!   program leaves the alternate screen.
//! - **Whether the cursor is waiting to wrap.** After a character lands in the last column the
//!   cursor stays on it until the next one arrives, which then starts a new row. The engine does
//!   not say whether that is so. It is assumed whenever the cursor is on a character that
//!   reaches the last column, which is right for output that is being printed line after line.
//!   It is wrong when the cursor got onto such a character another way (moved there, or printed
//!   up to it over an older row): the next character then lands on the next row instead of over
//!   it. Programs that place the cursor before they print, as full-screen ones do, do not
//!   notice either way. A wait after a plain blank is not seen at all.
//! - The position saved with DECSC, the older entries of the kitty keyboard stack (the flags
//!   in force are kept), `modifyOtherKeys`, tab stops set by the program, colours changed with
//!   OSC 4/10/11/12, character sets other than line drawing, sixel colour registers, the
//!   progress state, user variables.
//! - Three things in the engine's rows that never show: a wrap mark on the bottom row (it has
//!   no row below to continue on), a cell beyond the last column (a wide character put in the
//!   last column leaves one), and whether a row that ends in blanks holds them as cells. The
//!   engine lets later output depend on them in corners (an erased row can keep its wrap mark;
//!   deleting characters pulls coloured blanks in from the edge only when the row reaches it).
//! - Shell-integration marks as events: the kind of each cell is kept, but
//!   [`Emulator::take_shell_marks`] of the receiving emulator reports the marks the snapshot
//!   itself contains, not the commands that ran. Drain it after feeding a snapshot.
//!
//! One thing the receiving emulator may say on its own while reading a snapshot: when the
//! program asked for focus reports, it reports its focus state once, as it does whenever that
//! mode is switched on.

use std::fmt::Write as _;
use std::sync::Arc;

use termwiz::input::KeyboardEncoding;
use wezterm_surface::{CursorShape as EngineCursorShape, CursorVisibility};
use wezterm_term::color::ColorAttribute;
use wezterm_term::{
    Blink, CellAttributes, CharSet, Hyperlink, Intensity, Line, MouseEncoding, SemanticType, Underline, VerticalAlign,
};

use crate::{Cursor, Emulator};

/// A terminal's state at one moment, as [`Emulator::snapshot`] gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// Size of the grid the snapshot was taken from. Feed [`bytes`](Snapshot::bytes) to an
    /// emulator of this size: at another width the rows would wrap differently.
    pub rows: usize,
    pub cols: usize,
    /// Rows of history above the screen that are included.
    pub history_rows: usize,
    /// Whether a full-screen program's own screen is showing. Then there is no history.
    pub alt_screen: bool,
    /// Where the cursor ends up, for a check on the receiving side.
    pub cursor: Cursor,
    /// Escape sequences that rebuild the state. They start with a full reset, so they can be
    /// fed to a new emulator or to one that has shown something else.
    pub bytes: Vec<u8>,
}

/// How a cell is drawn: everything SGR sets.
#[derive(Debug, Clone, PartialEq)]
struct Look {
    intensity: Intensity,
    underline: Underline,
    blink: Blink,
    vertical_align: VerticalAlign,
    italic: bool,
    reverse: bool,
    strikethrough: bool,
    invisible: bool,
    overline: bool,
    fg: ColorAttribute,
    bg: ColorAttribute,
    underline_color: ColorAttribute,
}

impl Look {
    fn of(attrs: &CellAttributes) -> Self {
        Self {
            intensity: attrs.intensity(),
            underline: attrs.underline(),
            blink: attrs.blink(),
            vertical_align: attrs.vertical_align(),
            italic: attrs.italic(),
            reverse: attrs.reverse(),
            strikethrough: attrs.strikethrough(),
            invisible: attrs.invisible(),
            overline: attrs.overline(),
            fg: attrs.foreground(),
            bg: attrs.background(),
            underline_color: attrs.underline_color(),
        }
    }

    fn plain() -> Self {
        Self::of(&CellAttributes::blank())
    }

    /// One SGR sequence that sets exactly this look, whatever was set before.
    fn write_sgr(&self, out: &mut String) {
        out.push_str("\x1b[0");
        match self.intensity {
            Intensity::Normal => {}
            Intensity::Bold => out.push_str(";1"),
            Intensity::Half => out.push_str(";2"),
        }
        if self.italic {
            out.push_str(";3");
        }
        match self.underline {
            Underline::None => {}
            Underline::Single => out.push_str(";4"),
            Underline::Double => out.push_str(";21"),
            Underline::Curly => out.push_str(";4:3"),
            Underline::Dotted => out.push_str(";4:4"),
            Underline::Dashed => out.push_str(";4:5"),
        }
        match self.blink {
            Blink::None => {}
            Blink::Slow => out.push_str(";5"),
            Blink::Rapid => out.push_str(";6"),
        }
        for (set, code) in [
            (self.reverse, ";7"),
            (self.invisible, ";8"),
            (self.strikethrough, ";9"),
            (self.overline, ";53"),
        ] {
            if set {
                out.push_str(code);
            }
        }
        match self.vertical_align {
            VerticalAlign::BaseLine => {}
            VerticalAlign::SuperScript => out.push_str(";73"),
            VerticalAlign::SubScript => out.push_str(";74"),
        }
        write_colour(out, self.fg, 30, 38);
        write_colour(out, self.bg, 40, 48);
        // The underline colour has no short form, and the engine reads it with colons only.
        match self.underline_color {
            ColorAttribute::Default => {}
            ColorAttribute::PaletteIndex(index) => write!(out, ";58:5:{index}").unwrap(),
            ColorAttribute::TrueColorWithPaletteFallback(colour, _)
            | ColorAttribute::TrueColorWithDefaultFallback(colour) => {
                let (r, g, b, _) = colour.to_srgb_u8();
                write!(out, ";58:2::{r}:{g}:{b}").unwrap();
            }
        }
        out.push('m');
    }
}

/// A foreground (`base` 30, `extended` 38) or background (40, 48) colour as SGR parameters.
fn write_colour(out: &mut String, colour: ColorAttribute, base: u8, extended: u8) {
    match colour {
        ColorAttribute::Default => {}
        ColorAttribute::PaletteIndex(index @ 0..8) => write!(out, ";{}", base + index).unwrap(),
        ColorAttribute::PaletteIndex(index @ 8..16) => write!(out, ";{}", base + 52 + index).unwrap(),
        ColorAttribute::PaletteIndex(index) => write!(out, ";{extended};5;{index}").unwrap(),
        ColorAttribute::TrueColorWithPaletteFallback(colour, _) | ColorAttribute::TrueColorWithDefaultFallback(colour) => {
            let (r, g, b, _) = colour.to_srgb_u8();
            write!(out, ";{extended};2;{r};{g};{b}").unwrap();
        }
    }
}

/// Text that came from the program, made safe to put inside an OSC sequence or a cell: a
/// control character in it would end the sequence early or be carried out.
fn push_clean(out: &mut String, text: &str) {
    out.extend(text.chars().filter(|c| !c.is_control()));
}

/// Whether a cell shows nothing and marks nothing: a blank in plain colours that is not part of
/// a link, a prompt or typed text.
fn leaves_no_trace(text: &str, attrs: &CellAttributes) -> bool {
    (text == " " || text.is_empty())
        && attrs.hyperlink().is_none()
        && attrs.semantic_type() == SemanticType::Output
        && Look::of(attrs) == Look::plain()
}

/// The column after the last cell the engine holds for a row, on a screen `cols` wide.
///
/// Blanks at the end of a row are written too when the engine holds them. They look like
/// nothing, but the engine treats a row that ends early differently from one with blanks up
/// to the edge: deleting characters in the middle pulls coloured blanks in from the edge
/// only in the second.
///
/// A wide character put in the last column leaves the row a cell longer than the screen is
/// wide. What lies beyond the edge is never shown and is left out.
fn written_width(line: &Line, cols: usize) -> usize {
    line.len().min(cols)
}

/// Builds the snapshot's bytes, remembering what the emulator reading them has set so far so
/// that only changes are written.
struct Replay {
    out: String,
    /// Attributes of the cell written last. Most cells repeat their neighbour's, and one
    /// comparison then spares the three below.
    last: Option<CellAttributes>,
    look: Look,
    link: Option<Arc<Hyperlink>>,
    kind: SemanticType,
    /// Column the reading emulator's cursor is in.
    col: usize,
}

impl Replay {
    fn new() -> Self {
        Self {
            // RIS: a full reset. It also drops the history and returns to the normal screen.
            out: String::from("\x1bc"),
            last: None,
            look: Look::plain(),
            link: None,
            kind: SemanticType::Output,
            col: 0,
        }
    }

    /// Make what is written next carry these attributes.
    fn set_attrs(&mut self, attrs: &CellAttributes) {
        if self.last.as_ref() == Some(attrs) {
            return;
        }
        self.last = Some(attrs.clone());

        let look = Look::of(attrs);
        if look != self.look {
            look.write_sgr(&mut self.out);
            self.look = look;
        }

        // Links the engine found by itself in the text are not the program's; the reading
        // emulator finds its own.
        let link = attrs.hyperlink().filter(|link| !link.is_implicit());
        if link != self.link.as_ref() {
            self.out.push_str("\x1b]8;");
            if let Some(link) = link {
                let mut params: Vec<_> = link.params().iter().collect();
                params.sort();
                for (i, (key, value)) in params.into_iter().enumerate() {
                    if i > 0 {
                        self.out.push(':');
                    }
                    push_clean(&mut self.out, key);
                    self.out.push('=');
                    push_clean(&mut self.out, value);
                }
                self.out.push(';');
                push_clean(&mut self.out, link.uri());
            } else {
                self.out.push(';');
            }
            self.out.push_str("\x1b\\");
            self.link = link.cloned();
        }

        let kind = attrs.semantic_type();
        if kind != self.kind {
            self.out.push_str(match kind {
                // `P` rather than the usual `A`, which would also start a new line.
                SemanticType::Prompt => "\x1b]133;P;k=i\x1b\\",
                SemanticType::Input => "\x1b]133;B\x1b\\",
                SemanticType::Output => "\x1b]133;C\x1b\\",
            });
            self.kind = kind;
        }
    }

    fn write_cell(&mut self, text: &str, attrs: &CellAttributes) {
        self.set_attrs(attrs);
        if text.is_empty() || text.chars().any(char::is_control) {
            self.out.push(' ');
        } else {
            self.out.push_str(text);
        }
    }

    /// Write the cells of one row that start before column `end`, carrying on from the column
    /// the cursor is in.
    fn write_row(&mut self, line: &Line, end: usize) {
        for cell in line.visible_cells() {
            let at = cell.cell_index();
            if at >= end {
                break;
            }
            if at < self.col {
                continue;
            }
            if at > self.col {
                write!(self.out, "\x1b[{}C", at - self.col).unwrap();
                self.col = at;
            }
            self.write_cell(cell.str(), cell.attrs());
            self.col += cell.width().max(1);
        }
    }

    /// Write blanks up to column `col`.
    fn fill_to(&mut self, col: usize) {
        while self.col < col {
            self.write_cell(" ", &CellAttributes::blank());
            self.col += 1;
        }
    }

    /// Put colours and attributes back to plain. A row that scrolls into view is filled with
    /// the ones in force, so this comes before anything that scrolls.
    fn plain_look(&mut self) {
        if self.look != Look::plain() {
            self.look = Look::plain();
            self.look.write_sgr(&mut self.out);
            self.last = None;
        }
    }

    /// End the row and go to the start of the next.
    fn line_break(&mut self) {
        self.plain_look();
        self.out.push_str("\r\n");
    }

    /// Make sure there is a row below the cursor's, scrolling if it is on the bottom one, and
    /// come back to where the cursor was: a line feed, then one row up.
    fn open_row_below(&mut self) {
        self.plain_look();
        self.out.push_str("\n\x1b[A");
    }
}

impl Emulator {
    /// The terminal's state as escape sequences that rebuild it in another emulator: the last
    /// `max_history` rows of history, the screen, the cursor and the modes. The module
    /// documentation lists what is carried and what is lost.
    pub fn snapshot(&self, max_history: usize) -> Snapshot {
        let term = &self.term;
        let screen = term.screen();
        let (rows, cols) = (screen.physical_rows, screen.physical_cols);
        let alt_screen = term.is_alt_screen_active();
        // The alternate screen keeps no history: all its rows are the screen.
        let total = screen.scrollback_rows();
        let history_rows = total.saturating_sub(rows).min(max_history);
        let first = total.saturating_sub(rows + history_rows);

        let mut replay = Replay::new();
        if alt_screen {
            replay.out.push_str("\x1b[?1049h");
        }
        // A cursor on a character that reaches the last column is most likely waiting to wrap
        // (the engine does not say). That character is then written last of all, which leaves
        // the reading emulator's cursor waiting as well.
        let pos = term.cursor_pos();
        let side_margins = term.left_and_right_margin_mode_enabled().then(|| term.get_left_and_right_margins());
        let may_wait = term.dec_auto_wrap_enabled() && side_margins.is_none();
        let cursor_row = screen.phys_row(pos.y);
        let mut waiting: Option<(String, CellAttributes)> = None;

        // Written like a program would print them: the rows of history scroll off the top of
        // the reading emulator's screen into its own history.
        let mut continued = false;
        let mut images = crate::snapshot_images::Collector::default();
        screen.for_each_phys_line(|row, line| {
            if row < first {
                return;
            }
            images.row(row - first, line, cols);
            let mut end = written_width(line, cols);
            // (A screen of one row has no row to open below; its wrap marks are not kept.)
            let mut continues = line.last_cell_was_wrapped() && row + 1 < total && rows > 1;
            if row == cursor_row
                && may_wait
                && let Some(cell) = line.get_cell(pos.x)
                && pos.x + cell.width().max(1) >= cols
                && !leaves_no_trace(cell.str(), cell.attrs())
            {
                waiting = Some((cell.str().to_string(), cell.attrs().clone()));
                (end, continues) = (pos.x, false);
            }

            replay.col = 0;
            // How a command ended is not in the cells: it is said again where it was reported,
            // at the start of that row. (Not in a row the one above wraps onto, where the
            // reading emulator's cursor has not arrived yet; that code is lost.)
            if !alt_screen && !continued {
                let stable = screen.phys_to_stable_row_index(row) as i64;
                if let Ok(at) = self.command_ends.binary_search_by_key(&stable, |(row, _)| *row) {
                    write!(replay.out, "\x1b]133;D;{}\x07", self.command_ends[at].1).unwrap();
                }
            }
            if continued && end == 0 {
                // The row above was wrapped onto this one, and it is a character printed here
                // that makes the wrap happen. This row has none left, so print a blank.
                replay.fill_to(1);
            }
            if !continues {
                replay.write_row(line, end);
                if row + 1 < total {
                    replay.line_break();
                }
            } else {
                // A row the terminal wrapped is written out to the last column, which leaves
                // the cursor waiting to wrap. The next row then starts without a line break
                // and its first character wraps as the original did, which marks this row as
                // wrapped in the reading emulator too.
                //
                // On the bottom row that wrap would scroll, and the row scrolling in would be
                // filled with the colours of the character that wraps. So the row below is
                // opened first, in plain colours, just before the cell that reaches the edge.
                let edge = line
                    .visible_cells()
                    .filter(|cell| cell.cell_index() < cols)
                    .last()
                    .filter(|cell| cell.cell_index() + cell.width().max(1) >= cols);
                let stop = edge.as_ref().map_or(cols - 1, |cell| cell.cell_index());
                replay.write_row(line, stop);
                replay.fill_to(stop);
                replay.open_row_below();
                match edge {
                    Some(cell) => replay.write_cell(cell.str(), cell.attrs()),
                    None => replay.write_cell(" ", &CellAttributes::blank()),
                }
            }
            continued = continues;
        });

        // Setting margins or origin mode sends the cursor home, so they come before it.
        let margins = term.get_top_and_bottom_margins();
        if margins != (0..rows as i64) {
            write!(replay.out, "\x1b[{};{}r", margins.start + 1, margins.end).unwrap();
        }
        if let Some(side) = &side_margins {
            write!(replay.out, "\x1b[?69h\x1b[{};{}s", side.start + 1, side.end).unwrap();
        }
        let (mut x, mut y) = (pos.x, pos.y.max(0));
        if term.dec_origin_mode_enabled() {
            // In origin mode positions count from the margins.
            replay.out.push_str("\x1b[?6h");
            y -= margins.start;
            x -= side_margins.as_ref().map_or(0, |side| side.start.min(x));
        }
        write!(replay.out, "\x1b[{};{}H", y + 1, x + 1).unwrap();
        if let Some((text, attrs)) = &waiting {
            replay.write_cell(text, attrs);
        }

        // What the program prints next continues in its current colours, link and kind.
        replay.set_attrs(&term.pen());

        let out = &mut replay.out;
        for (set, sequence) in [
            (term.insert_mode_enabled(), "\x1b[4h"),
            (!term.dec_auto_wrap_enabled(), "\x1b[?7l"),
            (term.get_reverse_video(), "\x1b[?5h"),
            (term.application_cursor_keys_enabled(), "\x1b[?1h"),
            (term.application_keypad_enabled(), "\x1b="),
            (term.bracketed_paste_enabled(), "\x1b[?2004h"),
            (term.mouse_tracking_enabled(), "\x1b[?1000h"),
            (term.button_event_mouse_enabled(), "\x1b[?1002h"),
            (term.any_event_mouse_enabled(), "\x1b[?1003h"),
            (term.focus_tracking_enabled(), "\x1b[?1004h"),
            (pos.visibility == CursorVisibility::Hidden, "\x1b[?25l"),
            (term.g0_charset() == CharSet::DecLineDrawing, "\x1b(0"),
            (term.g1_charset() == CharSet::DecLineDrawing, "\x1b)0"),
            (term.shift_out_enabled(), "\x0e"),
        ] {
            if set {
                out.push_str(sequence);
            }
        }
        out.push_str(match term.get_mouse_encoding() {
            MouseEncoding::X10 => "",
            MouseEncoding::Utf8 => "\x1b[?1005h",
            MouseEncoding::SGR => "\x1b[?1006h",
            MouseEncoding::SgrPixels => "\x1b[?1016h",
        });
        out.push_str(match pos.shape {
            EngineCursorShape::Default => "",
            EngineCursorShape::BlinkingBlock => "\x1b[1 q",
            EngineCursorShape::SteadyBlock => "\x1b[2 q",
            EngineCursorShape::BlinkingUnderline => "\x1b[3 q",
            EngineCursorShape::SteadyUnderline => "\x1b[4 q",
            EngineCursorShape::BlinkingBar => "\x1b[5 q",
            EngineCursorShape::SteadyBar => "\x1b[6 q",
        });
        // Pushed rather than set: the program will pop its flags when it leaves, and that must
        // take the reading emulator back to plain keys as well.
        if let KeyboardEncoding::Kitty(flags) = term.get_keyboard_encoding() {
            write!(out, "\x1b[>{}u", flags.bits()).unwrap();
        }
        if !self.title().is_empty() {
            out.push_str("\x1b]2;");
            push_clean(out, self.title());
            out.push_str("\x1b\\");
        }
        if let Some(directory) = self.working_directory() {
            out.push_str("\x1b]7;");
            push_clean(out, &directory);
            out.push_str("\x1b\\");
        }

        // Last, so that a reader puts the images on cells that are all there by then.
        images.finish(total - first, out);

        Snapshot { rows, cols, history_rows, alt_screen, cursor: self.cursor(), bytes: replay.out.into_bytes() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Color, GridSize, Key, Modifiers, ZoneKind};

    fn emu(rows: usize, cols: usize) -> Emulator {
        Emulator::new(GridSize::new(rows, cols), Box::new(std::io::sink()))
    }

    /// A new emulator of the snapshot's size that has read it.
    fn rebuilt(snapshot: &Snapshot) -> Emulator {
        let mut copy = emu(snapshot.rows, snapshot.cols);
        copy.feed_snapshot(&snapshot.bytes);
        copy
    }

    /// Every row as the comparison sees it, one string each so that a difference reads well:
    /// each cell that leaves a trace with its column, width and whatever is not plain about
    /// it, and the wrap mark.
    ///
    /// Two things the engine keeps and a snapshot drops are not compared: a cell beyond the
    /// last column (a wide character put in the last column leaves one), which is never
    /// shown, and a wrap mark on the bottom row, which has no row after it to continue on.
    fn row_views(e: &Emulator) -> Vec<String> {
        let screen = e.term.screen();
        let (width, last_row) = (screen.physical_cols, screen.scrollback_rows() - 1);
        let mut rows = Vec::new();
        screen.for_each_phys_line(|row, line| {
            // Blanks at the end of a row show nothing. Whether the engine holds them depends on
            // how the row came about, and a copy cannot always match that.
            let end = line
                .visible_cells()
                .filter(|cell| cell.cell_index() < width && !leaves_no_trace(cell.str(), cell.attrs()))
                .last()
                .map_or(0, |cell| cell.cell_index() + 1);
            let mut view = String::new();
            for cell in line.visible_cells().filter(|cell| cell.cell_index() < end) {
                let attrs = cell.attrs();
                write!(view, "{}:{:?}/{}", cell.cell_index(), cell.str(), cell.width()).unwrap();
                if Look::of(attrs) != Look::plain() {
                    // The SGR parameters say it shortest.
                    let mut sgr = String::new();
                    Look::of(attrs).write_sgr(&mut sgr);
                    write!(view, "[{}]", &sgr[4..]).unwrap();
                }
                if let Some(link) = attrs.hyperlink() {
                    write!(view, "<{}>", link.uri()).unwrap();
                }
                if attrs.semantic_type() != SemanticType::Output {
                    write!(view, "{:?}", attrs.semantic_type()).unwrap();
                }
                view.push(' ');
            }
            if line.last_cell_was_wrapped() && row < last_row {
                view.push_str("(wrapped)");
            }
            rows.push(view);
        });
        rows
    }

    /// Everything about the modes that the engine lets be read.
    fn modes(e: &Emulator) -> String {
        let t = &e.term;
        format!(
            "{:?}",
            (
                (t.is_alt_screen_active(), t.insert_mode_enabled(), t.dec_auto_wrap_enabled(), t.dec_origin_mode_enabled()),
                (t.application_cursor_keys_enabled(), t.application_keypad_enabled(), t.bracketed_paste_enabled()),
                (t.mouse_tracking_enabled(), t.button_event_mouse_enabled(), t.any_event_mouse_enabled()),
                (t.get_mouse_encoding(), t.focus_tracking_enabled(), t.get_reverse_video(), t.get_keyboard_encoding()),
                (t.get_top_and_bottom_margins(), t.left_and_right_margin_mode_enabled(), t.get_left_and_right_margins()),
                (t.g0_charset(), t.g1_charset(), t.shift_out_enabled()),
            )
        )
    }

    /// The two emulators show the same and will treat further output and input the same.
    #[track_caller]
    fn assert_same(host: &Emulator, copy: &Emulator) {
        let (a, b) = (row_views(host), row_views(copy));
        // The copy may hold less history than the host; compare the rows it has.
        assert!(b.len() <= a.len(), "the copy has {} rows, the host {}", b.len(), a.len());
        let offset = a.len() - b.len();
        for (i, (in_host, in_copy)) in a[offset..].iter().zip(&b).enumerate() {
            if in_host != in_copy {
                // Rows can be long: show both from a little before where they part.
                let same = in_host.chars().zip(in_copy.chars()).take_while(|(x, y)| x == y).count();
                let part = |row: &str| row.chars().skip(same.saturating_sub(40)).take(200).collect::<String>();
                panic!("row {i} of the copy differs:\n host …{}\n copy …{}", part(in_host), part(in_copy));
            }
        }
        let (pa, pb) = (host.term.cursor_pos(), copy.term.cursor_pos());
        assert_eq!((pa.x, pa.y, pa.shape, pa.visibility), (pb.x, pb.y, pb.shape, pb.visibility), "cursor");
        assert_eq!(modes(host), modes(copy));
        let (pen_a, pen_b) = (host.term.pen(), copy.term.pen());
        assert_eq!(Look::of(&pen_a), Look::of(&pen_b), "the look of what is printed next");
        assert_eq!(pen_a.semantic_type(), pen_b.semantic_type());
        assert_eq!(pen_a.hyperlink().map(|l| l.uri()), pen_b.hyperlink().map(|l| l.uri()));
        assert_eq!(host.title(), copy.title());
        assert_eq!(host.working_directory(), copy.working_directory());
    }

    #[test]
    fn a_copy_shows_the_same_text_colours_and_attributes() {
        let mut host = emu(8, 40);
        host.feed(b"plain \x1b[31mred \x1b[1;4;38;5;208mbold underlined orange\x1b[0m\r\n");
        host.feed(b"\x1b[38;2;10;20;30;48;2;200;190;180mtruecolour\x1b[0m \x1b[92;105mbright\x1b[0m\r\n");
        host.feed(b"\x1b[2mdim\x1b[22m \x1b[3mitalic\x1b[23m \x1b[5mblink\x1b[25m \x1b[7mreverse\x1b[27m \x1b[8mhid\x1b[28m\r\n");
        host.feed(b"\x1b[9mstruck\x1b[29m \x1b[53mover\x1b[55m \x1b[21mdouble\x1b[24m \x1b[4:3mcurly\x1b[4:4mdots\x1b[4:5mdash\x1b[0m\r\n");
        host.feed(b"\x1b[4m\x1b[58:2::1:2:3mcoloured underline\x1b[58:5:99mindexed\x1b[0m\r\n");
        host.feed("日本語 e\u{301} 👨\u{200d}👩\u{200d}👧 zażółć\r\n".as_bytes());
        // A row erased in a background colour: blank cells that still show.
        host.feed(b"\x1b[44m\x1b[Kbar\x1b[0m\r\n");
        host.feed(b"\x1b[35mthe end");

        let snapshot = host.snapshot(100);
        let copy = rebuilt(&snapshot);
        assert_same(&host, &copy);
        assert_eq!((snapshot.rows, snapshot.cols, snapshot.alt_screen), (8, 40, false));
        assert_eq!(snapshot.cursor, copy.cursor());

        // The same through the public interface, which is what a renderer reads.
        assert_eq!(copy.row_text(0), "plain red bold underlined orange");
        assert_eq!(copy.cell(6, 0).unwrap().fg, Color::Palette(1));
        assert_eq!(copy.cell(0, 1).unwrap().bg, Color::Rgb(200, 190, 180));
        assert_eq!(copy.cell(39, 6).unwrap().bg, Color::Palette(4), "erased to the edge in blue");
        assert_eq!(host.frame(0), copy.frame(0));
    }

    #[test]
    fn output_after_the_snapshot_looks_the_same_in_both() {
        let mut host = emu(6, 30);
        // Left in the middle of coloured, linked text typed at a prompt.
        host.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07\x1b[1;33m\x1b]8;id=7;https://example.org/\x1b\\half a wo");
        let mut copy = rebuilt(&host.snapshot(100));
        assert_same(&host, &copy);
        for e in [&mut host, &mut copy] {
            e.feed(b"rd\x1b]8;;\x1b\\ and more\x1b[0m\r\n\x1b]133;C\x07done\r\n");
        }
        assert_same(&host, &copy);
        assert_eq!(copy.cell(2, 0).unwrap().hyperlink.as_deref(), Some("https://example.org/"));
        assert_eq!(copy.row_text(0), "$ half a word and more");
    }

    #[test]
    fn history_comes_along_up_to_the_limit() {
        let mut host = emu(5, 20);
        for i in 1..=50 {
            host.feed(format!("\x1b[3{}mline {i}\x1b[0m\r\n", i % 8).as_bytes());
        }
        assert_eq!(host.scrollback_len(), 46);

        let all = host.snapshot(1000);
        assert_eq!(all.history_rows, 46);
        let copy = rebuilt(&all);
        assert_eq!(copy.scrollback_len(), 46);
        assert_same(&host, &copy);
        assert_eq!(copy.tail_text(1000), host.tail_text(1000));

        let some = host.snapshot(10);
        assert_eq!(some.history_rows, 10);
        let copy = rebuilt(&some);
        assert_eq!(copy.scrollback_len(), 10);
        assert_same(&host, &copy);
        assert_eq!(copy.tail_text(1000), host.tail_text(14));
        assert!(some.bytes.len() < all.bytes.len());

        let none = rebuilt(&host.snapshot(0));
        assert_eq!(none.scrollback_len(), 0);
        assert_same(&host, &none);
    }

    #[test]
    fn wrapped_rows_stay_one_line() {
        let mut host = emu(4, 10);
        host.feed(b"0123456789abcdefghijKLM\r\nshort\r\n");
        // A wrapped row whose continuation was erased afterwards is no longer continued.
        host.feed(b"ABCDEFGHIJrest\x1b[2K\r\nlast");
        let copy = rebuilt(&host.snapshot(100));
        assert_same(&host, &copy);
        assert_eq!(copy.tail_text(100), host.tail_text(100));
        assert_eq!(copy.tail_text(100), "0123456789abcdefghijKLM\nshort\nABCDEFGHIJ\nlast");
        // Copying across the wrap gives one line, as in the host.
        let (a, b) = (crate::Point { row: 0, col: 0 }, crate::Point { row: 3, col: 9 });
        assert_eq!(copy.text_between(a, b), host.text_between(a, b));
    }

    #[test]
    fn a_cursor_waiting_at_the_right_edge_still_wraps() {
        let mut host = emu(4, 10);
        host.feed(b"0123456789");
        let mut copy = rebuilt(&host.snapshot(100));
        assert_same(&host, &copy);
        for e in [&mut host, &mut copy] {
            e.feed(b"next");
        }
        assert_same(&host, &copy);
        assert_eq!((copy.row_text(0), copy.row_text(1)), ("0123456789".into(), "next".into()));

        // The same with a wide character ending the row, and with the wait in the last row.
        let mut host = emu(2, 10);
        host.feed("\r\n01234567日".as_bytes());
        let mut copy = rebuilt(&host.snapshot(100));
        assert_same(&host, &copy);
        for e in [&mut host, &mut copy] {
            e.feed(b"x");
        }
        assert_same(&host, &copy);
        assert_eq!(copy.row_text(1), "x");
    }

    #[test]
    fn the_alternate_screen_is_shown_while_it_is_active() {
        let mut host = emu(6, 30);
        host.feed(b"shell prompt\r\n");
        host.feed(b"\x1b[?1049h\x1b[2;5H\x1b[7mfull-screen program\x1b[0m\x1b[6;1Hstatus\x1b[3;3H");
        let snapshot = host.snapshot(100);
        assert!(snapshot.alt_screen);
        assert_eq!(snapshot.history_rows, 0);
        let mut copy = rebuilt(&snapshot);
        assert!(copy.alt_screen());
        assert_same(&host, &copy);
        assert_eq!(copy.row_text(1), "    full-screen program");

        // What was on the normal screen is not in such a snapshot: the engine keeps it out of
        // reach while the other screen shows. The copy comes back to an empty screen.
        for e in [&mut host, &mut copy] {
            e.feed(b"\x1b[?1049l");
        }
        assert_eq!(host.row_text(0), "shell prompt");
        assert_eq!(copy.row_text(0), "");
        // A snapshot taken now puts that right.
        assert_same(&host, &rebuilt(&host.snapshot(100)));
    }

    #[test]
    fn keyboard_and_mouse_modes_come_along() {
        let (tx, rx) = std::sync::mpsc::channel();
        struct Sent(std::sync::mpsc::Sender<Vec<u8>>);
        impl std::io::Write for Sent {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.send(buf.to_vec()).ok();
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let sent = |rx: &std::sync::mpsc::Receiver<Vec<u8>>| {
            let mut all = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("something is sent");
            while let Ok(more) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
                all.extend(more);
            }
            all
        };

        let mut host = emu(10, 40);
        // Application cursor keys and keypad, bracketed paste, mouse with SGR coordinates, a
        // hidden bar cursor, a scroll region, line drawing in G1 and the kitty keyboard flags.
        host.feed(b"\x1b[?1h\x1b=\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b[?25l\x1b[6 q\x1b[2;8r\x1b)0\x1b[>5u\x1b[4;7H");
        let snapshot = host.snapshot(100);
        let mut copy = Emulator::new(GridSize::new(10, 40), Box::new(Sent(tx)));
        copy.feed(&snapshot.bytes);
        assert_same(&host, &copy);
        assert!(copy.wants_mouse());
        assert_eq!(copy.frame(0).cursor, None, "the cursor stays hidden");

        // The kitty keyboard flags are in force, so keys come in that protocol's form.
        copy.key_down(Key::Up, Modifiers::default());
        assert_eq!(sent(&rx), b"\x1b[1;1A", "kitty keyboard encoding");
        copy.paste("ls");
        assert_eq!(sent(&rx), b"\x1b[200~ls\x1b[201~");
        copy.mouse(crate::MouseAction::Press, Some(crate::MouseButton::Left), 4, 2, Modifiers::default());
        assert_eq!(sent(&rx), b"\x1b[<0;5;3M");
        // The kitty keyboard flags, as the copy reports them when asked.
        copy.feed(b"\x1b[?u");
        assert_eq!(sent(&rx), b"\x1b[?5u");

        // The program pops its keyboard flags when it leaves: application cursor keys, which
        // came along too, then show; switching those off returns both to plain keys.
        for e in [&mut host, &mut copy] {
            e.feed(b"\x1b[<u");
        }
        copy.key_down(Key::Up, Modifiers::default());
        assert_eq!(sent(&rx), b"\x1bOA", "application cursor keys");
        for e in [&mut host, &mut copy] {
            e.feed(b"\x1b[?1l");
        }
        assert_same(&host, &copy);
        copy.key_down(Key::Up, Modifiers::default());
        assert_eq!(sent(&rx), b"\x1b[A");
        copy.feed(b"\x1b[?u");
        assert_eq!(sent(&rx), b"\x1b[?0u");
    }

    #[test]
    fn insert_origin_and_wrap_modes_come_along() {
        let mut host = emu(10, 20);
        host.feed(b"0123456789\r\nabcdefghij\x1b[3;7r\x1b[?6h\x1b[2;4H\x1b[4h\x1b[?7l\x1b[?5h");
        let mut copy = rebuilt(&host.snapshot(100));
        assert_same(&host, &copy);
        // Further output lands in the same cells: positions count from the margin, typing inserts.
        for e in [&mut host, &mut copy] {
            e.feed(b"XY\x1b[1;1Hhome\x1b[99;1Hbottom\r\n\r\nscrolled");
        }
        assert_same(&host, &copy);
    }

    #[test]
    fn prompts_title_and_directory_come_along() {
        let mut host = emu(8, 40);
        host.feed(b"\x1b]2;build log\x07\x1b]7;file://host/home/user/src\x07");
        host.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07make\r\n\x1b]133;C\x07error: no rule\r\n\x1b]133;D;2\x07");
        host.feed(b"\x1b]133;A\x07$ \x1b]133;B\x07");
        let mut copy = rebuilt(&host.snapshot(100));
        assert_same(&host, &copy);
        assert_eq!(copy.title(), "build log");
        assert_eq!(copy.working_directory().as_deref(), Some("file://host/home/user/src"));
        assert_eq!(copy.zone_kinds(), host.zone_kinds());
        assert_eq!(
            copy.zone_kinds(),
            [ZoneKind::Prompt, ZoneKind::Input, ZoneKind::Output, ZoneKind::Prompt]
        );
        // The command blocks, which are read from the same cells, are the host's too.
        assert_eq!(copy.prompts(), host.prompts());
        assert_eq!(copy.last_command(), host.last_command());
    }

    #[test]
    fn a_used_emulator_can_read_a_snapshot_too() {
        let mut host = emu(5, 20);
        host.feed(b"\x1b[32mthe session\x1b[0m\r\nsecond row");
        let mut used = emu(5, 20);
        for i in 0..40 {
            used.feed(format!("\x1b[41mold stuff {i}\r\n").as_bytes());
        }
        used.feed(b"\x1b[?1049h\x1b[?1h\x1b[?2004h\x1b[2;4rfull screen");
        used.feed(&host.snapshot(100).bytes);
        assert_same(&host, &used);
        assert_eq!(used.scrollback_len(), 0);
    }

    const PNG_1X1: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

    /// Every image part on every row, history included, as text: where, which part of which
    /// pixels, padding, layer and ids. The pixels are compared rather than the engine's id of
    /// the image, which for a file kept as it was sent is the hash of the file.
    fn image_views(e: &Emulator) -> Vec<String> {
        let mut views = Vec::new();
        e.term.screen().for_each_phys_line(|row, line| {
            for cell in line.visible_cells() {
                for part in cell.attrs().images().unwrap_or_default() {
                    let decoded = part.image_data().data().clone().decode();
                    let pixels = match decoded {
                        wezterm_term::image::ImageDataType::Rgba8 { data, .. } => {
                            wezterm_term::image::ImageDataType::hash_bytes(&data)[..4].to_vec()
                        }
                        other => panic!("not an image: {other:?}"),
                    };
                    views.push(format!(
                        "{row}:{} {:?}-{:?} z{} {:?} {:?}/{:?} {pixels:02x?}",
                        cell.cell_index(),
                        part.top_left(),
                        part.bottom_right(),
                        part.z_index(),
                        part.padding(),
                        part.image_id(),
                        part.placement_id(),
                    ));
                }
            }
        });
        views
    }

    #[test]
    fn images_come_along() {
        let mut host = emu(6, 20);
        host.feed(format!("before\r\n\x1b]1337;File=inline=1;width=4;height=2:{PNG_1X1}\x07after").as_bytes());
        assert!(host.cell(0, 1).unwrap().images > 0);
        let copy = rebuilt(&host.snapshot(100));
        assert_eq!(image_views(&copy), image_views(&host));
        assert_eq!(image_views(&copy).len(), 8, "a 4x2-cell image covers 8 cells");
        // The text around it and the cursor are where they were.
        assert_eq!(copy.row_text(0), "before");
        assert_eq!(copy.cursor(), host.cursor());
        assert_same(&host, &copy);
    }

    #[test]
    fn images_in_the_history_and_half_scrolled_off_come_along() {
        let mut host = emu(4, 20);
        // 3 rows high: after the scrolling, its top row is in the history and the rest on screen.
        host.feed(format!("\x1b]1337;File=inline=1;width=5;height=3:{PNG_1X1}\x07\r\none\r\ntwo\r\nthree").as_bytes());
        assert!(host.scrollback_len() > 0);
        let copy = rebuilt(&host.snapshot(100));
        assert_eq!(image_views(&copy), image_views(&host));
        assert_eq!(image_views(&copy).len(), 15);
        // With less history than the image needs, the part that would be in it is left out.
        let short = rebuilt(&host.snapshot(0));
        let kept = image_views(&short).len();
        assert!(kept > 0 && kept < 15, "{kept} cells");
    }

    #[test]
    fn kitty_placements_keep_their_layer_offset_and_ids() {
        let mut host = emu(6, 20);
        // Under the text (z=-1), 3 by 2 cells, 2 pixels in from the cell's corner, ids 7 and 9.
        host.feed(format!("text\r\n\x1b_Ga=T,f=100,i=7,p=9,z=-1,X=2,Y=2,c=3,r=2;{PNG_1X1}\x1b\\over").as_bytes());
        let views = image_views(&host);
        assert_eq!(views.len(), 6);
        assert!(views[0].contains("z-1") && views[0].contains("Some(7)/Some(9)"), "{}", views[0]);
        let copy = rebuilt(&host.snapshot(100));
        assert_eq!(image_views(&copy), views);
        assert_same(&host, &copy);
    }

    #[test]
    fn a_reader_that_knows_no_images_shows_the_rest_as_before() {
        let mut host = emu(6, 20);
        host.feed(format!("before\r\n\x1b]1337;File=inline=1;width=4;height=2:{PNG_1X1}\x07after").as_bytes());
        let snapshot = host.snapshot(100);
        let mut plain = emu(6, 20);
        plain.feed(&snapshot.bytes);
        assert!(image_views(&plain).is_empty());
        assert_eq!(plain.row_text(0), "before");
        assert_eq!(plain.cursor(), host.cursor());
        assert_eq!(plain.title(), host.title());
    }

    #[test]
    fn a_snapshot_without_images_has_no_image_string() {
        let mut host = emu(6, 20);
        host.feed(b"just text");
        let bytes = host.snapshot(100).bytes;
        assert!(!bytes.windows(crate::snapshot_images::PREFIX.len()).any(|w| w == crate::snapshot_images::PREFIX));
    }

    #[test]
    fn text_from_the_program_cannot_smuggle_sequences_into_a_snapshot() {
        let mut host = emu(4, 40);
        // A link whose address holds a C1 control character (CSI as one code point).
        host.feed("\x1b]8;;https://example.org/\u{9b}31m\x1b\\link\x1b]8;;\x1b\\".as_bytes());
        let snapshot = host.snapshot(10);
        let text = String::from_utf8(snapshot.bytes.clone()).unwrap();
        assert!(!text.contains('\u{9b}'));
        assert_eq!(rebuilt(&snapshot).row_text(0), "link");
    }

    /// A small deterministic generator, so that a failure can be reproduced from its seed.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self, below: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) % below
        }
    }

    /// Something a program might print: text, colours, cursor movement, erasing, scrolling.
    fn random_output(rng: &mut Lcg, rows: u64, cols: u64) -> String {
        let words = ["ls", "日本", "zażółć", "a longer piece of text", "x", "é", "👍", "   ", "#"];
        match rng.next(16) {
            0..6 => words[rng.next(words.len() as u64) as usize].to_string(),
            6 => "\r\n".into(),
            7 => format!("\x1b[{}m", [0, 1, 2, 3, 4, 7, 9, 31, 42, 93, 104, 22, 24, 27, 39, 49][rng.next(16) as usize]),
            8 => format!("\x1b[38;2;{};{};{}m", rng.next(256), rng.next(256), rng.next(256)),
            9 => format!("\x1b[48;5;{}m", rng.next(256)),
            // Never the last column: a cursor moved there cannot be told from one waiting to
            // wrap, which is the loss the module documentation describes.
            10 => format!("\x1b[{};{}H", 1 + rng.next(rows), 1 + rng.next(cols - 1)),
            11 => format!("\x1b[{}K", rng.next(3)),
            12 => format!("\x1b[{}J", rng.next(3)),
            13 => ["\x1b[L", "\x1b[M", "\x1b[2P", "\x1b[3@", "\x1bM", "\x1b[2S", "\x1b[T"][rng.next(7) as usize].into(),
            14 => format!("\x1b[{};{}r", 1 + rng.next(rows / 2), rows / 2 + 1 + rng.next(rows / 2)),
            _ => ["\x1b[?1049h", "\x1b[?1049l", "\x1b]8;;https://example.org/\x1b\\", "\x1b]8;;\x1b\\", "\x08", "\r"]
                [rng.next(6) as usize]
                .into(),
        }
    }

    #[test]
    fn copies_of_many_random_screens_match_and_keep_matching() {
        let check = |host: &Emulator, copy: &Emulator, what: &dyn Fn() -> String| {
            if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| assert_same(host, copy))) {
                eprintln!("{}", what());
                std::panic::resume_unwind(panic);
            }
        };
        let (mut checked, mut carried_on) = (0, 0);
        for seed in 0..150 {
            let mut rng = Lcg(seed);
            let (rows, cols) = (4 + rng.next(8), 8 + rng.next(30));
            let mut host = emu(rows as usize, cols as usize);
            let mut fed = String::new();
            for _ in 0..rng.next(120) {
                fed.push_str(&random_output(&mut rng, rows, cols));
            }
            host.feed(fed.as_bytes());
            // A cursor at the right edge is either waiting to wrap or was put there, and a
            // snapshot has to guess (see the module documentation). That case has a test of
            // its own; here it would fail whenever the guess is wrong.
            if host.cursor().x + 2 >= cols as usize {
                continue;
            }
            checked += 1;
            let mut copy = rebuilt(&host.snapshot(1000));
            check(&host, &copy, &|| format!("seed {seed}, {rows}x{cols}, after {fed:?}"));

            // The two things `row_views` leaves out are not in the copy, and what is printed
            // later can make that show: an erased row keeps its wrap mark when the mark sits
            // on a cell beyond the last column.
            let (mut bottom_row_wrapped, mut beyond_the_edge) = (false, false);
            host.term.screen().for_each_phys_line(|_, line| {
                bottom_row_wrapped = line.last_cell_was_wrapped();
                beyond_the_edge |= line.visible_cells().any(|cell| cell.cell_index() + cell.width() > cols as usize);
            });
            if bottom_row_wrapped || beyond_the_edge {
                continue;
            }
            carried_on += 1;
            // Carry on in both, without changing screens: the screen that was not showing is
            // not in the snapshot.
            let mut done = String::new();
            for _ in 0..40 {
                let next = random_output(&mut rng, rows, cols);
                if next.contains("1049") {
                    continue;
                }
                host.feed(next.as_bytes());
                copy.feed(next.as_bytes());
                check(&host, &copy, &|| format!("seed {seed}, {rows}x{cols}, after {fed:?} then {done:?} and last {next:?}"));
                done.push_str(&next);
            }
        }
        assert!(checked > 110 && carried_on > 75, "only {checked} screens were compared, {carried_on} carried on");
    }
}
