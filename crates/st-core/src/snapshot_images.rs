//! The images of a [snapshot](crate::Snapshot): what the cells it covers showed of each image,
//! carried after the escape sequences that rebuild the text.
//!
//! No standard sequence can say it. The image protocols place a whole image at the cursor,
//! measured in the cell size of whoever reads them, and the cursor cannot reach the history,
//! so an image half scrolled off, or one in the history, would come back cut or moved. Instead
//! the snapshot ends with one APC string that holds the pixels of each image once and, for
//! every cell that shows part of one, exactly which part: the image's corners in that cell, its
//! padding, its layer and its kitty ids. [`Emulator::feed_snapshot`] reads it and puts those
//! back on the cells the text replay made.
//!
//! An emulator that does not know the string ignores it: the engine passes over APC strings
//! that do not start with `G` (kitty's). So a window from an older smarterterm attaches as
//! before, without the images, and an older host sends no string at all.
//!
//! What is still lost: the images over [`BUDGET`] (older ones are kept first; the cells of the
//! rest come back empty), and the kitty protocol's list of the images a program sent by id,
//! so a program that later places or deletes one by its id finds nothing.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use wezterm_term::image::{ImageCell, ImageData, ImageDataType, TextureCoordinate};
use wezterm_term::{Cell, CellAttributes, Line};

use crate::Emulator;

/// Starts the APC string: `ESC _`, then a name no other APC user would pick, never `G`.
pub(crate) const PREFIX: &[u8] = b"\x1b_smarterterm-images;";
/// Ends it (ST).
const END: &[u8] = b"\x1b\\";
/// Layout of what the string holds; a reader skips one it does not know.
const FORMAT: u8 = 1;
/// The most image data, decoded, a snapshot carries: an image is a lot more than its text.
pub(crate) const BUDGET: usize = 32 << 20;

const RGBA: u8 = 0;
const ANIMATION: u8 = 1;
const ENCODED: u8 = 2;

/// A cell that shows images: its row among those written, its column, and each image part
/// with the index of its image.
type ImageCellsAt = (u32, u16, Vec<(u32, ImageCell)>);

/// Collects the image cells of the rows a snapshot writes, to write them out at its end.
#[derive(Default)]
pub(crate) struct Collector {
    /// Each image's pixels, in the string's layout, in the order first seen.
    images: Vec<Vec<u8>>,
    /// Index in `images` by content hash; `None` for one left out (too large, or unreadable).
    index: HashMap<[u8; 32], Option<u32>>,
    spent: usize,
    cells: Vec<ImageCellsAt>,
}

impl Collector {
    /// Note the images on one row, the `row`th the snapshot writes.
    pub(crate) fn row(&mut self, row: usize, line: &Line, cols: usize) {
        for cell in line.visible_cells() {
            let col = cell.cell_index();
            if col >= cols {
                break;
            }
            let Some(parts) = cell.attrs().images() else { continue };
            let parts: Vec<(u32, ImageCell)> =
                parts.into_iter().filter_map(|part| Some((self.image(part.image_data())?, part))).collect();
            if !parts.is_empty() {
                self.cells.push((row as u32, col as u16, parts));
            }
        }
    }

    fn image(&mut self, data: &Arc<ImageData>) -> Option<u32> {
        let hash = data.hash();
        if let Some(&known) = self.index.get(&hash) {
            return known;
        }
        let encoded = encode_image(&data.data()).filter(|bytes| self.spent + bytes.len() <= BUDGET);
        let at = encoded.map(|bytes| {
            self.spent += bytes.len();
            self.images.push(bytes);
            (self.images.len() - 1) as u32
        });
        self.index.insert(hash, at);
        at
    }

    /// The APC string for `written` rows, or nothing when no row showed an image.
    pub(crate) fn finish(self, written: usize, out: &mut String) {
        if self.cells.is_empty() {
            return;
        }
        let mut data = vec![FORMAT];
        put_u32(&mut data, written as u32);
        put_u32(&mut data, self.images.len() as u32);
        for image in &self.images {
            data.extend_from_slice(image);
        }
        put_u32(&mut data, self.cells.len() as u32);
        for (row, col, parts) in &self.cells {
            put_u32(&mut data, *row);
            data.extend_from_slice(&col.to_le_bytes());
            data.push(parts.len().min(255) as u8);
            for (image, part) in parts.iter().take(255) {
                put_u32(&mut data, *image);
                let (top_left, bottom_right) = (part.top_left(), part.bottom_right());
                for value in [*top_left.x, *top_left.y, *bottom_right.x, *bottom_right.y] {
                    data.extend_from_slice(&value.to_le_bytes());
                }
                data.extend_from_slice(&part.z_index().to_le_bytes());
                let (left, top, right, bottom) = part.padding();
                for value in [left, top, right, bottom] {
                    data.extend_from_slice(&value.to_le_bytes());
                }
                let ids = [part.image_id(), part.placement_id()];
                data.push(ids.iter().enumerate().map(|(i, id)| u8::from(id.is_some()) << i).sum());
                for id in ids.into_iter().flatten() {
                    put_u32(&mut data, id);
                }
            }
        }
        // Base64 keeps the string to characters an APC string may hold.
        out.push_str(std::str::from_utf8(PREFIX).expect("ASCII"));
        out.push_str(&base64::engine::general_purpose::STANDARD.encode(&data));
        out.push_str(std::str::from_utf8(END).expect("ASCII"));
    }
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// One image in the string's layout: a kind, then its pixels (or its file, when the engine kept
/// it undecoded).
fn encode_image(data: &ImageDataType) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    match data {
        ImageDataType::Rgba8 { data, width, height, .. } => {
            out.push(RGBA);
            put_u32(&mut out, *width);
            put_u32(&mut out, *height);
            put_u32(&mut out, data.len() as u32);
            out.extend_from_slice(data);
        }
        ImageDataType::AnimRgba8 { width, height, durations, frames, .. } => {
            out.push(ANIMATION);
            put_u32(&mut out, *width);
            put_u32(&mut out, *height);
            put_u32(&mut out, frames.len() as u32);
            for (i, frame) in frames.iter().enumerate() {
                let ms = durations.get(i).map_or(100, |d| d.as_millis().min(u32::MAX as u128) as u32);
                put_u32(&mut out, ms);
                put_u32(&mut out, frame.len() as u32);
                out.extend_from_slice(frame);
            }
        }
        ImageDataType::EncodedFile(bytes) => {
            out.push(ENCODED);
            put_u32(&mut out, bytes.len() as u32);
            out.extend_from_slice(bytes);
        }
        ImageDataType::EncodedLease(lease) => {
            let bytes = lease.get_data().ok()?;
            out.push(ENCODED);
            put_u32(&mut out, bytes.len() as u32);
            out.extend_from_slice(&bytes);
        }
    }
    Some(out)
}

/// Reads the string's bytes; every read fails rather than panics on a short or odd one.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.0.len() {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn i32(&mut self) -> Option<i32> {
        Some(i32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn f32(&mut self) -> Option<f32> {
        Some(f32::from_le_bytes(self.take(4)?.try_into().ok()?)).filter(|v| v.is_finite())
    }
}

/// Pixels of one frame: as many bytes as the size says, and not more than the budget.
fn frame(reader: &mut Reader, width: u32, height: u32, spent: &mut usize) -> Option<Vec<u8>> {
    let len = reader.u32()? as usize;
    let expected = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    *spent += len;
    (len == expected && width > 0 && *spent <= BUDGET).then_some(())?;
    Some(reader.take(len)?.to_vec())
}

fn read_image(reader: &mut Reader, spent: &mut usize) -> Option<Arc<ImageData>> {
    let data = match reader.u8()? {
        RGBA => {
            let (width, height) = (reader.u32()?, reader.u32()?);
            ImageDataType::new_single_frame(width, height, frame(reader, width, height, spent)?)
        }
        ANIMATION => {
            let (width, height, count) = (reader.u32()?, reader.u32()?, reader.u32()?);
            let (mut durations, mut frames, mut hashes) = (Vec::new(), Vec::new(), Vec::new());
            for _ in 0..count {
                durations.push(Duration::from_millis(reader.u32()?.into()));
                let pixels = frame(reader, width, height, spent)?;
                hashes.push(ImageDataType::hash_bytes(&pixels));
                frames.push(pixels);
            }
            (!frames.is_empty()).then_some(())?;
            ImageDataType::AnimRgba8 { width, height, durations, frames, hashes }
        }
        ENCODED => {
            let len = reader.u32()? as usize;
            *spent += len;
            (*spent <= BUDGET).then_some(())?;
            return Some(Arc::new(ImageData::with_raw_data(reader.take(len)?.to_vec())));
        }
        _ => return None,
    };
    Some(Arc::new(ImageData::with_data(data)))
}

/// The image parts of the string: (row among those written, column, parts), and how many rows
/// were written. `None` for a string this reader does not understand.
#[allow(clippy::type_complexity)]
fn parse(text: &[u8]) -> Option<(usize, Vec<(usize, usize, Vec<ImageCell>)>)> {
    let data = base64::engine::general_purpose::STANDARD.decode(text).ok()?;
    let mut reader = Reader(&data);
    (reader.u8()? == FORMAT).then_some(())?;
    let written = reader.u32()? as usize;
    let mut spent = 0;
    let images: Vec<Arc<ImageData>> =
        (0..reader.u32()?).map(|_| read_image(&mut reader, &mut spent)).collect::<Option<_>>()?;
    let mut cells = Vec::new();
    for _ in 0..reader.u32()? {
        let (row, col) = (reader.u32()? as usize, reader.u16()? as usize);
        let mut parts = Vec::new();
        for _ in 0..reader.u8()? {
            let image = images.get(reader.u32()? as usize)?.clone();
            let [left, top, right, bottom] = [reader.f32()?, reader.f32()?, reader.f32()?, reader.f32()?];
            let z_index = reader.i32()?;
            let padding = [reader.u16()?, reader.u16()?, reader.u16()?, reader.u16()?];
            let flags = reader.u8()?;
            let image_id = if flags & 1 != 0 { Some(reader.u32()?) } else { None };
            let placement_id = if flags & 2 != 0 { Some(reader.u32()?) } else { None };
            parts.push(ImageCell::with_z_index(
                TextureCoordinate::new_f32(left, top),
                TextureCoordinate::new_f32(right, bottom),
                image,
                z_index,
                padding[0],
                padding[1],
                padding[2],
                padding[3],
                image_id,
                placement_id,
            ));
        }
        cells.push((row, col, parts));
    }
    Some((written, cells))
}

/// Split a snapshot's bytes into the escape sequences and the text of its image string.
fn split(bytes: &[u8]) -> (&[u8], Option<&[u8]>) {
    let Some(body) = bytes.strip_suffix(END) else { return (bytes, None) };
    // Base64 holds no ESC, so the last one before the end opens the string, if it is ours.
    match body.iter().rposition(|&b| b == 0x1b) {
        Some(at) if body[at..].starts_with(PREFIX) => (&bytes[..at], Some(&body[at + PREFIX.len()..])),
        _ => (bytes, None),
    }
}

impl Emulator {
    /// Read a [snapshot](crate::Snapshot)'s bytes: [`feed`](Self::feed) them, then put back
    /// the images they carry. Use this rather than `feed` for a snapshot; `feed` shows the
    /// text but leaves the cells that showed an image empty.
    pub fn feed_snapshot(&mut self, bytes: &[u8]) {
        let (sequences, images) = split(bytes);
        // The string goes to the engine as well, which passes over it; only its place matters.
        self.feed(sequences);
        let Some((written, cells)) = images.and_then(parse) else { return };
        let seqno = self.term.current_seqno();
        let screen = self.term.screen_mut();
        let cols = screen.physical_cols;
        // The rows written are the last ones now; with less history kept here than the
        // snapshot had, the oldest are gone and their images with them.
        let total = screen.scrollback_rows();
        for (row, col, parts) in cells {
            if row >= written || col >= cols {
                continue;
            }
            let Some(phys) = (total + row).checked_sub(written) else { continue };
            let line = screen.line_mut(phys);
            if line.len() <= col {
                line.set_cell(col, Cell::blank_with_attrs(CellAttributes::blank()), seqno);
            }
            let attrs = line.cells_mut_for_attr_changes_only()[col].attrs_mut();
            for part in parts {
                attrs.attach_image(Box::new(part));
            }
            line.update_last_change_seqno(seqno);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_string_is_split_off_only_when_it_ends_the_bytes() {
        let bytes = b"\x1bcabc\x1b_smarterterm-images;QUJD\x1b\\";
        assert_eq!(split(bytes), (&b"\x1bcabc"[..], Some(&b"QUJD"[..])));
        assert_eq!(split(b"\x1bcabc\x1b]2;t\x1b\\"), (&b"\x1bcabc\x1b]2;t\x1b\\"[..], None));
        assert_eq!(split(b"abc"), (&b"abc"[..], None));
    }

    #[test]
    fn an_odd_string_is_ignored() {
        assert!(parse(b"not base64!").is_none());
        assert!(parse(base64::engine::general_purpose::STANDARD.encode([9u8, 0, 0]).as_bytes()).is_none());
        // An image whose pixels do not match its size.
        let mut data = vec![FORMAT];
        put_u32(&mut data, 1);
        put_u32(&mut data, 1);
        data.push(RGBA);
        for v in [2u32, 2, 4] {
            put_u32(&mut data, v);
        }
        data.extend_from_slice(&[0; 4]);
        put_u32(&mut data, 0);
        assert!(parse(base64::engine::general_purpose::STANDARD.encode(&data).as_bytes()).is_none());
    }

    #[test]
    fn an_animation_keeps_its_frames_and_timing() {
        let frames = vec![vec![255, 0, 0, 255], vec![0, 0, 255, 255]];
        let hashes = frames.iter().map(|f| ImageDataType::hash_bytes(f)).collect();
        let durations = vec![Duration::from_millis(40), Duration::from_millis(250)];
        let sent = ImageDataType::AnimRgba8 { width: 1, height: 1, durations: durations.clone(), frames: frames.clone(), hashes };
        let bytes = encode_image(&sent).expect("encodes");
        let mut spent = 0;
        let read = read_image(&mut Reader(&bytes), &mut spent).expect("reads back");
        match &*read.data() {
            ImageDataType::AnimRgba8 { width: 1, height: 1, durations: d, frames: f, .. } => {
                assert_eq!((d, f), (&durations, &frames));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(spent, 8);
    }

    #[test]
    fn images_over_the_budget_are_left_out() {
        let big = Arc::new(ImageData::with_data(ImageDataType::new_single_frame(2048, 2048, vec![0; 2048 * 2048 * 4])));
        let small = Arc::new(ImageData::with_data(ImageDataType::new_single_frame(1, 1, vec![1; 4])));
        let other = Arc::new(ImageData::with_data(ImageDataType::new_single_frame(2048, 2048, vec![1; 2048 * 2048 * 4])));
        let mut collector = Collector::default();
        // 16 MiB each, and a few bytes more: one fits in the 32 MiB, a second does not, and a
        // small one still does after it.
        assert!(collector.image(&big).is_some());
        assert!(collector.image(&other).is_none(), "the second large image passes the budget");
        assert!(collector.image(&small).is_some());
        assert!(collector.image(&big).is_some(), "an image seen before is not counted twice");
    }
}
