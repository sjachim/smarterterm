//! Painting: turns an [`st_core::Frame`] into GSK render nodes.
//!
//! Each row is built into its own render node and kept while the row looks the same, so a
//! repaint lays out only the rows that changed and GTK redraws only those.

use std::collections::HashMap;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};

use st_core::{CursorShape, Frame, Image, RenderCell, RenderRow, Rgb};

use crate::{CellMetrics, TerminalView};

type Textures = HashMap<[u8; 32], Option<Picture>>;

/// An image ready to draw: its frames as textures, each with how long it shows. A still image
/// has one frame.
pub(crate) struct Picture {
    frames: Vec<(gdk::Texture, std::time::Duration)>,
    /// The length of one round of the animation; zero for a still image.
    cycle: std::time::Duration,
}

impl Picture {
    fn animated(&self) -> bool {
        self.frames.len() > 1 && !self.cycle.is_zero()
    }

    /// The frame to show `now` (time since the terminal started) and how long until the next.
    fn frame_at(&self, now: std::time::Duration) -> (&gdk::Texture, Option<std::time::Duration>) {
        if !self.animated() {
            return (&self.frames[0].0, None);
        }
        let mut into = std::time::Duration::from_nanos((now.as_nanos() % self.cycle.as_nanos()) as u64);
        for (texture, duration) in &self.frames {
            if into < *duration {
                return (texture, Some(*duration - into));
            }
            into -= *duration;
        }
        (&self.frames[0].0, Some(self.frames[0].1))
    }
}

/// The colour of the mark beside a failed command: a red that reads on dark and light schemes.
pub(crate) const FAILED_MARK: gdk::RGBA = gdk::RGBA::new(0.91, 0.30, 0.24, 0.9);

/// How wide the mark is: a quarter of a cell, at least 2 pixels, so that it stays clear of
/// most of the first column's character.
pub(crate) fn failed_mark_width(m: CellMetrics) -> f32 {
    (m.width * 0.25).round().max(2.0)
}

/// Where the mark starts, from the left edge of the first column: in the middle of the left
/// padding when it fits there, else over the edge of the first column.
pub(crate) fn failed_mark_x(m: CellMetrics, left_padding: f32) -> f32 {
    let width = failed_mark_width(m);
    if left_padding >= width + 2.0 { ((left_padding - width) / 2.0).floor() - left_padding } else { 0.0 }
}

/// The retro effect's scan lines: one dark line in every so many pixels.
const RETRO_LINES: f32 = 3.0;
/// How strong the retro effect's glow round the text is.
const RETRO_GLOW: f64 = 0.7;

fn rgba(c: Rgb, alpha: f32) -> gdk::RGBA {
    gdk::RGBA::new(c.0 as f32 / 255.0, c.1 as f32 / 255.0, c.2 as f32 / 255.0, alpha)
}

/// Whether a cell can share a Pango layout with its neighbours: one ASCII character, one column.
/// Anything else (wide characters, emoji, combining sequences, fallback fonts) is laid out alone
/// so that it starts exactly on its own column.
fn is_simple(cell: &RenderCell) -> bool {
    cell.width == 1 && cell.text.len() == 1 && cell.text.is_ascii()
}

/// Upload one frame to a texture; `None` if its pixels do not add up.
fn texture_of(pixels: st_core::Pixels) -> Option<gdk::Texture> {
    let stride = pixels.width as usize * 4;
    if pixels.width == 0 || pixels.rgba.len() < stride * pixels.height as usize {
        return None;
    }
    let texture = gdk::MemoryTexture::new(
        pixels.width as i32,
        pixels.height as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from_owned(pixels.rgba),
        stride,
    );
    Some(texture.upcast())
}

/// Upload an image's frames; `None` if it cannot be decoded.
fn picture_for(image: &Image) -> Option<Picture> {
    let frames: Vec<_> = image.decode_frames()?.into_iter().filter_map(|(pixels, duration)| Some((texture_of(pixels)?, duration))).collect();
    if frames.is_empty() {
        return None;
    }
    let cycle = if frames.len() > 1 { frames.iter().map(|(_, d)| *d).sum() } else { std::time::Duration::ZERO };
    Some(Picture { frames, cycle })
}

/// What is needed to lay out text for one repaint.
struct Pen<'a> {
    metrics: CellMetrics,
    /// Time since the terminal started, which picks an animation's frame.
    now: std::time::Duration,
    font: &'a pango::FontDescription,
    context: &'a pango::Context,
    /// OpenType features asked for by the profile, as Pango writes them; empty for none.
    features: &'a str,
}

impl Pen<'_> {
    /// Draw `text` with its baseline on the cell baseline of a row whose top is at y = 0. Text
    /// that is one character `cells` wide is centred in those cells if the font draws it
    /// narrower (a wide character from a font whose glyphs are not quite two cells wide).
    fn text(&self, snapshot: &gtk::Snapshot, x: f32, text: &str, attrs: &pango::AttrList, color: &gdk::RGBA, cells: Option<usize>) {
        let layout = pango::Layout::new(self.context);
        layout.set_font_description(Some(self.font));
        layout.set_text(text);
        if self.features.is_empty() {
            layout.set_attributes(Some(attrs));
        } else {
            // The profile's font features hold for all text, on top of what this text asks for.
            let with_features = attrs.copy().unwrap_or_default();
            with_features.insert(pango::AttrFontFeatures::new(self.features));
            layout.set_attributes(Some(&with_features));
        }
        // Whatever font the text ended up in, its baseline goes on the cell's baseline.
        let rise = (self.metrics.baseline - layout.baseline() as f32 / pango::SCALE as f32).round();
        let room = cells.map_or(0.0, |cells| cells as f32 * self.metrics.width);
        let drawn = layout.extents().1.width() as f32 / pango::SCALE as f32;
        let x = if cells.is_some() && drawn > 0.0 && drawn < room { x + ((room - drawn) / 2.0).floor() } else { x };
        snapshot.save();
        snapshot.translate(&graphene::Point::new(x, rise));
        snapshot.append_layout(&layout, color);
        snapshot.restore();
    }

    /// Draw a box-drawing or block character of `cell` as shapes (see [`crate::boxdraw`]).
    /// False if it is not one, or is more than one character.
    fn shapes(&self, snapshot: &gtk::Snapshot, cell: &RenderCell, color: &gdk::RGBA) -> bool {
        let mut chars = cell.text.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else { return false };
        let m = self.metrics;
        let left = (cell.col as f32 * m.width).round();
        let right = ((cell.col + cell.width.max(1)) as f32 * m.width).round();
        let Some(pieces) = crate::boxdraw::pieces(c, crate::boxdraw::Cell { left, right, height: m.height }) else { return false };
        for piece in pieces {
            match piece {
                crate::boxdraw::Piece::Rect { x, y, w, h, alpha } => {
                    let color = gdk::RGBA::new(color.red(), color.green(), color.blue(), color.alpha() * alpha);
                    snapshot.append_color(&color, &graphene::Rect::new(x, y, w, h));
                }
                crate::boxdraw::Piece::Stroke { path, width } => {
                    let builder = gsk::PathBuilder::new();
                    for step in path {
                        match step {
                            crate::boxdraw::Step::Move(x, y) => builder.move_to(x, y),
                            crate::boxdraw::Step::Line(x, y) => builder.line_to(x, y),
                            crate::boxdraw::Step::Curve(x1, y1, x2, y2, x, y) => builder.cubic_to(x1, y1, x2, y2, x, y),
                        }
                    }
                    snapshot.append_stroke(&builder.to_path(), &gsk::Stroke::new(width), color);
                }
            }
        }
        true
    }

    /// Build the render node for one row, positioned with its top at y = 0.
    fn row(&self, row: &RenderRow, textures: &mut Textures) -> Option<gsk::RenderNode> {
        let m = self.metrics;
        let snapshot = gtk::Snapshot::new();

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
                    0.0,
                    (end - first.col) as f32 * m.width,
                    m.height,
                ),
            );
            i = j;
        }

        for slice in &row.images {
            let picture = textures.entry(slice.image.id()).or_insert_with(|| picture_for(&slice.image));
            let Some(picture) = picture else { continue };
            let (texture, _) = picture.frame_at(self.now);
            // The part of the cells the slice covers: all of them, except in the last row and
            // column of an image whose size is not a whole number of cells.
            let [pad_left, pad_top, pad_right, pad_bottom] = slice.uncovered;
            let cells = graphene::Rect::new(
                (slice.col as f32 + pad_left) * m.width,
                pad_top * m.height,
                ((slice.cols as f32 - pad_left - pad_right) * m.width).max(0.0),
                ((1.0 - pad_top - pad_bottom) * m.height).max(0.0),
            );
            // Place the whole image so that the wanted region lands on these cells, and clip
            // away the rest.
            let full_width = cells.width() / (slice.right - slice.left).max(f32::EPSILON);
            let full_height = cells.height() / (slice.bottom - slice.top).max(f32::EPSILON);
            let whole = graphene::Rect::new(
                cells.x() - slice.left * full_width,
                cells.y() - slice.top * full_height,
                full_width,
                full_height,
            );
            snapshot.push_clip(&cells);
            snapshot.append_scaled_texture(texture, gsk::ScalingFilter::Linear, &whole);
            snapshot.pop();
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
            let alpha = if first.style.dim { 0.6 } else { 1.0 };
            if self.shapes(&snapshot, first, &rgba(first.fg, alpha)) {
                continue;
            }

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
            // A character laid out alone is centred in its cells; runs of ASCII fill theirs.
            let alone = (!is_simple(first)).then_some(first.width.max(1));
            self.text(&snapshot, first.col as f32 * m.width, &text, &attrs, &rgba(first.fg, alpha), alone);
        }

        snapshot.to_node()
    }
}

impl TerminalView {
    pub(crate) fn paint(&self, snapshot: &gtk::Snapshot, frame: &Frame) {
        snapshot.save();
        self.paint_content(snapshot, frame);
        snapshot.restore();
        if self.imp().retro.get() {
            // Scan lines over everything, as on an old screen: a dark line every third pixel.
            let whole = graphene::Rect::new(0.0, 0.0, self.width() as f32, self.height() as f32);
            let (clear, dark) = (gdk::RGBA::new(0.0, 0.0, 0.0, 0.0), gdk::RGBA::new(0.0, 0.0, 0.0, 0.32));
            snapshot.append_repeating_linear_gradient(
                &whole,
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(0.0, RETRO_LINES),
                &[gsk::ColorStop::new(0.0, clear), gsk::ColorStop::new(0.62, clear), gsk::ColorStop::new(0.62, dark), gsk::ColorStop::new(1.0, dark)],
            );
        }
        // The bell, with `bellStyle` "window": the whole terminal lit up for a moment.
        if let Some(until) = self.imp().flash_until.get() {
            if std::time::Instant::now() < until {
                let whole = graphene::Rect::new(0.0, 0.0, self.width() as f32, self.height() as f32);
                snapshot.append_color(&rgba(frame.default_fg, 0.25), &whole);
            } else {
                self.imp().flash_until.set(None);
            }
        }
    }

    fn paint_content(&self, snapshot: &gtk::Snapshot, frame: &Frame) {
        let imp = self.imp();
        let m = self.cell_metrics();
        let font = imp.font.borrow();
        let context = self.pango_context();
        let now = imp.started.elapsed();
        let features = imp.font_features.borrow();
        let pen = Pen { metrics: m, now, font: &font, context: &context, features: &features };
        // When the next frame of an animation on screen is due.
        let mut next_frame: Option<std::time::Duration> = None;

        let whole = graphene::Rect::new(0.0, 0.0, self.width() as f32, self.height() as f32);
        // With an opacity under 1, what is behind the window shows through the background.
        snapshot.append_color(&rgba(frame.default_bg, imp.opacity.get()), &whole);
        // The picture behind the text, if the profile has one: over the background colour,
        // under everything a program draws.
        if let Some((background, Some(texture))) = imp.background.borrow().as_ref() {
            let (x, y, width, height) = background.fit.place_aligned((texture.width() as f32, texture.height() as f32), (whole.width(), whole.height()), background.align);
            snapshot.push_clip(&whole);
            snapshot.push_opacity(f64::from(background.opacity));
            snapshot.append_texture(texture, &graphene::Rect::new(x, y, width, height));
            snapshot.pop();
            snapshot.pop();
        }
        // Everything else is drawn in grid coordinates, inside the padding.
        let pad = imp.padding.get();
        snapshot.translate(&graphene::Point::new(pad.left, pad.top));

        let selection = imp.selection.get().map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        let last_col = imp.grid.get().1.saturating_sub(1);
        let mut textures = imp.textures.borrow_mut();
        let mut cache = imp.rows.borrow_mut();
        let mut rows_on_screen = Vec::with_capacity(frame.rows.len());
        let mut images_on_screen = Vec::new();
        // The rows are drawn apart, to be drawn twice with the retro effect; what lies over them
        // (the selection) after them.
        let text = gtk::Snapshot::new();
        let mut over: Vec<(gdk::RGBA, graphene::Rect)> = Vec::new();

        for (y, row) in frame.rows.iter().enumerate() {
            let top = y as f32 * m.height;
            images_on_screen.extend(row.images.iter().map(|s| s.image.id()));

            let key = row.fingerprint();
            rows_on_screen.push(key);
            // A row with an animation is built again for each frame, not kept.
            let mut animated = false;
            for slice in &row.images {
                let picture = textures.entry(slice.image.id()).or_insert_with(|| picture_for(&slice.image));
                if let Some(wait) = picture.as_ref().and_then(|picture| picture.frame_at(now).1) {
                    animated = true;
                    next_frame = Some(next_frame.map_or(wait, |next| next.min(wait)));
                }
            }
            let fresh;
            let node = if animated {
                fresh = pen.row(row, &mut textures);
                &fresh
            } else {
                &*cache.entry(key).or_insert_with(|| pen.row(row, &mut textures))
            };
            if let Some(node) = node {
                text.save();
                text.translate(&graphene::Point::new(0.0, top));
                text.append_node(node);
                text.restore();
            }

            if let Some((start, end)) = selection {
                let session_row = frame.top_row + y as i64;
                if (start.row..=end.row).contains(&session_row) {
                    // A block has the same columns in every row; other selections run from
                    // their first place to their last through whole rows.
                    let (first, last) = if imp.block.get() {
                        let (_, cols) = crate::block_of(start, end);
                        (*cols.start(), (*cols.end()).min(last_col))
                    } else {
                        (if session_row == start.row { start.col } else { 0 }, if session_row == end.row { end.col.min(last_col) } else { last_col })
                    };
                    if first <= last {
                        over.push((
                            rgba(frame.default_fg, 0.3),
                            graphene::Rect::new(first as f32 * m.width, top, (last - first + 1) as f32 * m.width, m.height),
                        ));
                    }
                }
            }
        }
        if let Some(node) = text.to_node() {
            if imp.retro.get() {
                // The glow: the same text again under it, blurred and fainter.
                snapshot.push_opacity(RETRO_GLOW);
                snapshot.push_blur(f64::from(m.height) * 0.2);
                snapshot.append_node(&node);
                snapshot.pop();
                snapshot.pop();
            }
            snapshot.append_node(&node);
        }
        for (color, rect) in over {
            snapshot.append_color(&color, &rect);
        }

        // Commands that failed: a thin bar along the left edge, from the prompt to the end of
        // the output.
        let bottom = frame.top_row + frame.rows.len() as i64 - 1;
        for failed in imp.failed.borrow().iter() {
            if failed.last_row < frame.top_row || failed.first_row > bottom {
                continue;
            }
            let first = failed.first_row.max(frame.top_row) - frame.top_row;
            let last = failed.last_row.min(bottom) - frame.top_row;
            snapshot.append_color(
                &FAILED_MARK,
                &graphene::Rect::new(
                    failed_mark_x(m, pad.left),
                    first as f32 * m.height,
                    failed_mark_width(m),
                    (last - first + 1) as f32 * m.height,
                ),
            );
        }

        // Search matches: every one marked, the current one more strongly.
        if let Some(search) = imp.search.borrow().as_ref() {
            let bottom = frame.top_row + frame.rows.len() as i64 - 1;
            let from = search.matches.partition_point(|m| m.end.row < frame.top_row);
            for (index, found) in search.matches.iter().enumerate().skip(from) {
                if found.start.row > bottom {
                    break;
                }
                let color = if search.current == Some(index) {
                    gdk::RGBA::new(1.0, 0.55, 0.0, 0.6)
                } else {
                    gdk::RGBA::new(1.0, 0.85, 0.2, 0.3)
                };
                for row in found.start.row.max(frame.top_row)..=found.end.row.min(bottom) {
                    let first = if row == found.start.row { found.start.col } else { 0 };
                    let last = if row == found.end.row { found.end.col.min(last_col) } else { last_col };
                    if first <= last {
                        snapshot.append_color(
                            &color,
                            &graphene::Rect::new(
                                first as f32 * m.width,
                                (row - frame.top_row) as f32 * m.height,
                                (last - first + 1) as f32 * m.width,
                                m.height,
                            ),
                        );
                    }
                }
            }
        }

        // Forget what has scrolled away or been erased.
        cache.retain(|key, _| rows_on_screen.contains(key));
        textures.retain(|id, _| images_on_screen.contains(id));
        if let Some(wait) = next_frame {
            self.redraw_in(wait);
        }

        imp.cursor_blinks.set(frame.cursor.is_some() && frame.cursor_blinks);
        let Some(cursor) = frame.cursor else { return };
        let (x, y) = (cursor.x as f32 * m.width, cursor.y as f32 * m.height);
        // Tell the input method where the text goes, so its candidate window opens there.
        imp.im.set_cursor_location(&gdk::Rectangle::new(
            (x + pad.left) as i32,
            (y + pad.top) as i32,
            m.width as i32,
            m.height as i32,
        ));

        let preedit = imp.preedit.borrow();
        if !preedit.is_empty() {
            // Text still being composed: shown at the cursor, underlined, on a solid background.
            let attrs = pango::AttrList::new();
            attrs.insert(pango::AttrInt::new_underline(pango::Underline::Single));
            let width = (preedit.chars().count() as f32 * m.width).max(m.width);
            snapshot.append_color(
                &rgba(frame.default_bg, 1.0),
                &graphene::Rect::new(x, y, width, m.height),
            );
            snapshot.save();
            snapshot.translate(&graphene::Point::new(0.0, y));
            pen.text(snapshot, x, &preedit, &attrs, &rgba(frame.default_fg, 1.0), None);
            snapshot.restore();
            return;
        }

        let color = frame.cursor_color;
        // A hollow block: where typing would go once the window has focus again, or a profile's
        // `emptyBox`.
        let outline = |snapshot: &gtk::Snapshot| {
            let t = 1.0;
            for rect in [
                graphene::Rect::new(x, y, m.width, t),
                graphene::Rect::new(x, y + m.height - t, m.width, t),
                graphene::Rect::new(x, y, t, m.height),
                graphene::Rect::new(x + m.width - t, y, t, m.height),
            ] {
                snapshot.append_color(&rgba(color, 0.8), &rect);
            }
        };
        if !imp.focused.get() {
            outline(snapshot);
        } else if imp.blink_visible.get() || !frame.cursor_blinks {
            let line = (m.height * 0.12).max(2.0);
            let (rect, alpha) = match frame.cursor_shape {
                CursorShape::Block => (graphene::Rect::new(x, y, m.width, m.height), 0.7),
                CursorShape::Bar => (graphene::Rect::new(x, y, (m.width * 0.15).max(2.0), m.height), 1.0),
                CursorShape::Underline => (graphene::Rect::new(x, y + m.height - line, m.width, line), 1.0),
                CursorShape::EmptyBox => return outline(snapshot),
                CursorShape::DoubleUnderline => {
                    let thin = (m.height * 0.07).max(1.0);
                    snapshot.append_color(&rgba(color, 1.0), &graphene::Rect::new(x, y + m.height - 3.0 * thin, m.width, thin));
                    (graphene::Rect::new(x, y + m.height - thin, m.width, thin), 1.0)
                }
                CursorShape::Vintage(percent) => {
                    let height = (m.height * f32::from(percent.clamp(1, 100)) / 100.0).max(1.0);
                    (graphene::Rect::new(x, y + m.height - height, m.width, height), 0.85)
                }
            };
            snapshot.append_color(&rgba(color, alpha), &rect);
        }
    }
}
