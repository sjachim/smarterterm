//! GTK4 terminal widget for smarterterm.
//!
//! [`TerminalView`] runs a program on a PTY, keeps an [`st_core::Emulator`] fed with its output,
//! and paints the grid with GSK render nodes and Pango text.

use std::cell::{Cell, RefCell};
use std::io::Read;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, pango};

use st_core::{Emulator, Frame, GridSize, Key, Modifiers, RenderCell, Rgb};
use st_pty::{Command, Pty, PtyGeometry, Spawned};

const DEFAULT_FONT: &str = "Monospace 11";
const INITIAL_ROWS: usize = 24;
const INITIAL_COLS: usize = 80;
/// Rows moved per mouse-wheel step.
const WHEEL_ROWS: f64 = 3.0;
/// How long one batch of program output may be processed before the screen is repainted.
const FEED_BUDGET: Duration = Duration::from_millis(8);

/// Pixel geometry of one cell for the current font.
#[derive(Debug, Clone, Copy)]
struct CellMetrics {
    width: f32,
    height: f32,
    /// Extra advance per glyph, in Pango units, that makes the font's own advance land exactly on
    /// the cell grid. Without it a long run of text drifts off the grid by a fraction of a pixel
    /// per character.
    letter_spacing: i32,
}

struct Session {
    emulator: Emulator,
    pty: Pty,
}

type ExitCallback = Box<dyn Fn(u32)>;
type TitleCallback = Box<dyn Fn(&str)>;

mod imp {
    use super::*;

    pub struct TerminalView {
        pub(super) session: RefCell<Option<Session>>,
        pub(super) font: RefCell<pango::FontDescription>,
        pub(super) metrics: Cell<Option<CellMetrics>>,
        pub(super) grid: Cell<(usize, usize)>,
        pub(super) scrolled_back: Cell<usize>,
        pub(super) focused: Cell<bool>,
        pub(super) title: RefCell<String>,
        pub(super) on_exit: RefCell<Option<ExitCallback>>,
        pub(super) on_title: RefCell<Option<TitleCallback>>,
    }

    impl Default for TerminalView {
        fn default() -> Self {
            Self {
                session: RefCell::new(None),
                font: RefCell::new(pango::FontDescription::from_string(DEFAULT_FONT)),
                metrics: Cell::new(None),
                grid: Cell::new((INITIAL_ROWS, INITIAL_COLS)),
                scrolled_back: Cell::new(0),
                focused: Cell::new(false),
                title: RefCell::new(String::new()),
                on_exit: RefCell::new(None),
                on_title: RefCell::new(None),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TerminalView {
        const NAME: &'static str = "StTerminalView";
        type Type = super::TerminalView;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for TerminalView {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_focusable(true);
            obj.set_hexpand(true);
            obj.set_vexpand(true);
            obj.install_controllers();
        }
    }

    impl WidgetImpl for TerminalView {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let m = self.obj().cell_metrics();
            let (cell, natural_cells) = match orientation {
                gtk::Orientation::Horizontal => (m.width, INITIAL_COLS),
                _ => (m.height, INITIAL_ROWS),
            };
            // The window may shrink to a couple of cells; it opens at 80x24.
            ((cell * 2.0).ceil() as i32, (cell * natural_cells as f32).ceil() as i32, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let m = self.obj().cell_metrics();
            let cols = ((width as f32 / m.width).floor() as usize).max(2);
            let rows = ((height as f32 / m.height).floor() as usize).max(1);
            if self.grid.replace((rows, cols)) == (rows, cols) {
                return;
            }
            if let Some(session) = self.session.borrow_mut().as_mut() {
                session.emulator.resize(grid_size(rows, cols, m));
                // A failed resize only means the program has already gone.
                session.pty.resize(pty_geometry(rows, cols, m)).ok();
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let session = self.session.borrow();
            let Some(session) = session.as_ref() else { return };
            let frame = session.emulator.frame(self.scrolled_back.get());
            obj.paint(snapshot, &frame);
        }
    }
}

glib::wrapper! {
    /// A terminal: one program on a PTY, drawn as a grid of cells.
    pub struct TerminalView(ObjectSubclass<imp::TerminalView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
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

fn rgba(c: Rgb, alpha: f32) -> gdk::RGBA {
    gdk::RGBA::new(c.0 as f32 / 255.0, c.1 as f32 / 255.0, c.2 as f32 / 255.0, alpha)
}

/// Whether a cell can share a Pango layout with its neighbours: one ASCII character, one column.
/// Anything else (wide characters, emoji, combining sequences, fallback fonts) is laid out alone
/// so that it starts exactly on its own column.
fn is_simple(cell: &RenderCell) -> bool {
    cell.width == 1 && cell.text.len() == 1 && cell.text.is_ascii()
}

impl TerminalView {
    /// Start `command` on a new PTY and show it.
    pub fn spawn(command: &Command) -> anyhow::Result<Self> {
        let view: Self = glib::Object::new();
        let imp = view.imp();
        let m = view.cell_metrics();
        let (rows, cols) = imp.grid.get();

        let Spawned { pty, output, input } = st_pty::spawn(command, pty_geometry(rows, cols, m))?;
        let emulator = Emulator::new(grid_size(rows, cols, m), input);
        imp.session.replace(Some(Session { emulator, pty }));
        view.start_reading(output);
        Ok(view)
    }

    /// Call `f` with the exit code once the program has ended.
    pub fn connect_exited(&self, f: impl Fn(u32) + 'static) {
        self.imp().on_exit.replace(Some(Box::new(f)));
    }

    /// Call `f` whenever the program changes the window title.
    pub fn connect_title_changed(&self, f: impl Fn(&str) + 'static) {
        self.imp().on_title.replace(Some(Box::new(f)));
    }

    /// Current grid size as (rows, columns).
    pub fn grid(&self) -> (usize, usize) {
        self.imp().grid.get()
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
        let m = CellMetrics {
            width,
            height,
            letter_spacing: (width * scale) as i32 - advance,
        };
        imp.metrics.set(Some(m));
        m
    }

    /// Read the program's output on a thread and feed it to the emulator on the main loop.
    fn start_reading(&self, mut output: Box<dyn Read + Send>) {
        // Bounded, so a program that prints faster than we can parse is slowed down by the
        // kernel's PTY buffer instead of filling memory.
        let (tx, rx) = async_channel::bounded::<Vec<u8>>(32);
        std::thread::Builder::new()
            .name("pty-reader".into())
            .spawn(move || {
                let mut buf = vec![0u8; 64 * 1024];
                // Reading fails with EIO once the program has exited.
                while let Ok(n) = output.read(&mut buf) {
                    if n == 0 || tx.send_blocking(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            })
            .expect("spawning the PTY reader thread");

        let view = self.downgrade();
        glib::spawn_future_local(async move {
            while let Ok(chunk) = rx.recv().await {
                let Some(view) = view.upgrade() else { return };
                view.feed(&chunk, &rx);
            }
            if let Some(view) = view.upgrade() {
                view.program_exited();
            }
        });
    }

    fn feed(&self, first: &[u8], rx: &async_channel::Receiver<Vec<u8>>) {
        let imp = self.imp();
        let new_title = {
            let mut session = imp.session.borrow_mut();
            let Some(session) = session.as_mut() else { return };
            session.emulator.feed(first);
            // Take whatever else is already waiting, up to a time budget, so that a flood of
            // output costs one repaint per budget instead of one per chunk.
            let started = Instant::now();
            while started.elapsed() < FEED_BUDGET {
                match rx.try_recv() {
                    Ok(chunk) => session.emulator.feed(&chunk),
                    Err(_) => break,
                }
            }
            let title = session.emulator.title();
            (title != imp.title.borrow().as_str()).then(|| title.to_string())
        };
        if let Some(title) = new_title {
            if let Some(f) = imp.on_title.borrow().as_ref() {
                f(&title);
            }
            imp.title.replace(title);
        }
        self.queue_draw();
    }

    fn program_exited(&self) {
        let imp = self.imp();
        let code = imp
            .session
            .borrow_mut()
            .as_mut()
            .and_then(|s| s.pty.wait().ok())
            .unwrap_or(1);
        if let Some(f) = imp.on_exit.borrow().as_ref() {
            f(code);
        }
    }

    fn install_controllers(&self) {
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, keyval, _, state| view.key_pressed(keyval, state)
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

        let click = gtk::GestureClick::new();
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_, _, _, _| {
                view.grab_focus();
            }
        ));
        self.add_controller(click);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll.connect_scroll(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _, dy| {
                view.scroll_by((-dy * WHEEL_ROWS).round() as isize);
                glib::Propagation::Stop
            }
        ));
        self.add_controller(scroll);
    }

    fn focus_changed(&self, focused: bool) {
        let imp = self.imp();
        imp.focused.set(focused);
        if let Some(session) = imp.session.borrow_mut().as_mut() {
            session.emulator.set_focused(focused);
        }
        self.queue_draw();
    }

    /// Move the view `rows` towards older output (negative: towards the live screen).
    fn scroll_by(&self, rows: isize) {
        let imp = self.imp();
        let limit = imp.session.borrow().as_ref().map_or(0, |s| s.emulator.scrollback_len());
        let target = imp.scrolled_back.get().saturating_add_signed(rows).min(limit);
        if imp.scrolled_back.replace(target) != target {
            self.queue_draw();
        }
    }

    fn key_pressed(&self, keyval: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        let imp = self.imp();
        let mods = Modifiers {
            shift: state.contains(gdk::ModifierType::SHIFT_MASK),
            ctrl: state.contains(gdk::ModifierType::CONTROL_MASK),
            alt: state.contains(gdk::ModifierType::ALT_MASK),
        };
        let page = imp.grid.get().0.saturating_sub(1).max(1) as isize;

        // Shortcuts the terminal keeps for itself.
        match keyval {
            gdk::Key::V | gdk::Key::v if mods.ctrl && mods.shift => {
                self.paste_clipboard();
                return glib::Propagation::Stop;
            }
            gdk::Key::Page_Up if mods.shift => {
                self.scroll_by(page);
                return glib::Propagation::Stop;
            }
            gdk::Key::Page_Down if mods.shift => {
                self.scroll_by(-page);
                return glib::Propagation::Stop;
            }
            _ => {}
        }

        let key = match keyval {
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
                _ => return glib::Propagation::Proceed,
            },
        };
        // For printable keys the keyval already is the shifted character.
        let mods = match key {
            Key::Char(_) => Modifiers { shift: false, ..mods },
            _ => mods,
        };

        if let Some(session) = imp.session.borrow_mut().as_mut() {
            session.emulator.key_down(key, mods);
        }
        // Typing returns to the live screen.
        if imp.scrolled_back.replace(0) != 0 {
            self.queue_draw();
        }
        glib::Propagation::Stop
    }

    fn paste_clipboard(&self) {
        let view = self.downgrade();
        self.clipboard().read_text_async(gtk::gio::Cancellable::NONE, move |text| {
            let (Some(view), Ok(Some(text))) = (view.upgrade(), text) else { return };
            if let Some(session) = view.imp().session.borrow_mut().as_mut() {
                session.emulator.paste(&text);
            }
        });
    }

    fn paint(&self, snapshot: &gtk::Snapshot, frame: &Frame) {
        let imp = self.imp();
        let m = self.cell_metrics();
        let font = imp.font.borrow();
        let context = self.pango_context();
        let (width, height) = (self.width() as f32, self.height() as f32);

        snapshot.append_color(
            &rgba(frame.default_bg, 1.0),
            &graphene::Rect::new(0.0, 0.0, width, height),
        );

        for (y, row) in frame.rows.iter().enumerate() {
            let top = y as f32 * m.height;

            // Backgrounds: one rectangle per stretch of adjacent cells sharing a colour.
            let mut i = 0;
            while i < row.cells.len() {
                let first = &row.cells[i];
                let Some(bg) = first.bg else {
                    i += 1;
                    continue;
                };
                let mut end = first.col + first.width;
                let mut j = i + 1;
                while j < row.cells.len() && row.cells[j].bg == Some(bg) && row.cells[j].col == end {
                    end += row.cells[j].width;
                    j += 1;
                }
                snapshot.append_color(
                    &rgba(bg, 1.0),
                    &graphene::Rect::new(
                        first.col as f32 * m.width,
                        top,
                        (end - first.col) as f32 * m.width,
                        m.height,
                    ),
                );
                i = j;
            }

            // Text: adjacent plain-ASCII cells with the same look share one layout.
            let mut i = 0;
            while i < row.cells.len() {
                let first = &row.cells[i];
                let mut text = first.text.clone();
                let mut j = i + 1;
                if is_simple(first) {
                    let mut next_col = first.col + 1;
                    while j < row.cells.len() {
                        let c = &row.cells[j];
                        let joins = is_simple(c)
                            && c.col == next_col
                            && c.fg == first.fg
                            && c.style == first.style;
                        if !joins {
                            break;
                        }
                        text.push_str(&c.text);
                        next_col += 1;
                        j += 1;
                    }
                }
                i = j;
                if text.trim().is_empty() && !first.style.underline && !first.style.strikethrough {
                    continue;
                }

                let layout = pango::Layout::new(&context);
                layout.set_font_description(Some(&font));
                layout.set_text(&text);
                let attrs = pango::AttrList::new();
                if is_simple(first) {
                    attrs.insert(pango::AttrInt::new_letter_spacing(m.letter_spacing));
                }
                if first.style.bold {
                    attrs.insert(pango::AttrInt::new_weight(pango::Weight::Bold));
                }
                if first.style.italic {
                    attrs.insert(pango::AttrInt::new_style(pango::Style::Italic));
                }
                if first.style.underline {
                    attrs.insert(pango::AttrInt::new_underline(pango::Underline::Single));
                }
                if first.style.strikethrough {
                    attrs.insert(pango::AttrInt::new_strikethrough(true));
                }
                layout.set_attributes(Some(&attrs));

                snapshot.save();
                snapshot.translate(&graphene::Point::new(first.col as f32 * m.width, top));
                let alpha = if first.style.dim { 0.6 } else { 1.0 };
                snapshot.append_layout(&layout, &rgba(first.fg, alpha));
                snapshot.restore();
            }
        }

        if let Some(cursor) = frame.cursor {
            let rect = graphene::Rect::new(
                cursor.x as f32 * m.width,
                cursor.y as f32 * m.height,
                m.width,
                m.height,
            );
            // A translucent block while focused, a faint one otherwise.
            let alpha = if imp.focused.get() { 0.7 } else { 0.3 };
            snapshot.append_color(&rgba(frame.cursor_color, alpha), &rect);
        }
    }
}
