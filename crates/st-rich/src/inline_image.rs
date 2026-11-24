//! A rendered formula as something a terminal can show: sized to the text rows, encoded as a PNG
//! file and wrapped in the escape sequence of iTerm2's inline image protocol (OSC 1337), which
//! smarterterm, WezTerm, iTerm2 and others display.
//!
//! `stex` and the Markdown renderer both print formulas this way; what they share lives here.

use base64::Engine;

use crate::{FONT_SIZE_RANGE, RenderedMath};

/// Row height assumed when the terminal does not say, in pixels.
pub const DEFAULT_CELL_HEIGHT: u32 = 18;

/// The tallest row a terminal is believed to have, in pixels. An answer beyond this is taken
/// for a mistake: the image is padded to whole rows, and must not be padded to gigabytes.
pub const MAX_CELL_HEIGHT: u32 = 1024;

/// The font size that makes a plain formula about as tall as the text of a row. The spike that
/// chose the engine measured it: at 0.78 of the row height, formulas such as `E = mc^2` are 12
/// to 15 pixels tall in an 18-pixel row.
pub fn font_size_for_row(cell_height: u32) -> f32 {
    (cell_height as f32 * 0.78).round().clamp(*FONT_SIZE_RANGE.start(), *FONT_SIZE_RANGE.end())
}

/// Pad an inline formula to whole rows so that it sits on the baseline of the text around it.
///
/// A terminal places an image with its top edge at the top of the cursor's row and leaves the
/// cursor on the image's last row. A formula 13 pixels tall would hang from the top of an
/// 18-pixel row, above the line of the text. So the image is made as tall as the rows it
/// occupies anyway, and the formula is moved down inside it until its baseline is as close as it
/// can get to the text baseline of the last row. Where a terminal's text baseline is, it does
/// not say; four fifths of the way down the row is right for the usual monospace fonts.
///
/// Rows are never added: a formula that fits in one row stays in one row.
pub fn fit_to_rows(image: &RenderedMath, cell_height: u32) -> RenderedMath {
    let cell_height = cell_height.max(1);
    let rows = image.height.div_ceil(cell_height).max(1);
    let Some(free) = (rows * cell_height).checked_sub(image.height).filter(|free| *free > 0) else {
        return image.clone();
    };
    let text_baseline = ((rows - 1) * cell_height) as f32 + cell_height as f32 * 0.8;
    let top = (text_baseline - image.baseline).round().clamp(0.0, free as f32) as u32;
    pad(image, image.width, rows * cell_height, top)
}

/// Pad a formula on the right and at the bottom to a whole number of cells, and say how many
/// columns and rows that is. With `centred`, the free rows of pixels are shared between top and
/// bottom instead (for a formula on a line of its own, which has no text baseline to meet).
///
/// An image that covers its cells exactly can be given to the terminal with its size in cells
/// (see [`inline_image_sequence_in_cells`]): the text around it is then laid out the same
/// whatever the terminal's real cell size is, and the pixels are shown unscaled when the cell
/// size was known.
pub fn fit_to_cells(
    image: &RenderedMath,
    cell_width: u32,
    cell_height: u32,
    centred: bool,
) -> (RenderedMath, u32, u32) {
    let (cell_width, cell_height) = (cell_width.max(1), cell_height.max(1));
    let columns = image.width.div_ceil(cell_width).max(1);
    let rows = image.height.div_ceil(cell_height).max(1);
    let (width, height) = (columns * cell_width, rows * cell_height);
    if (width, height) == (image.width, image.height) {
        return (image.clone(), columns, rows);
    }
    let top = if centred { (height - image.height) / 2 } else { 0 };
    (pad(image, width, height, top), columns, rows)
}

/// `image` on a transparent canvas of `width` x `height` pixels, `top` pixels down from its
/// top edge and at its left edge. The canvas must be large enough.
fn pad(image: &RenderedMath, width: u32, height: u32, top: u32) -> RenderedMath {
    let (old_row, new_row) = (image.width as usize * 4, width as usize * 4);
    let mut rgba = vec![0u8; new_row * height as usize];
    for (y, row) in image.rgba.chunks_exact(old_row.max(1)).enumerate() {
        let start = new_row * (top as usize + y);
        rgba[start..start + old_row].copy_from_slice(row);
    }
    RenderedMath { width, height, rgba, baseline: image.baseline + top as f32 }
}

/// The pixels as a PNG file.
pub fn encode_png(image: &RenderedMath) -> Result<Vec<u8>, String> {
    let failed = |error: png::EncodingError| format!("could not encode the image: {error}");
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(failed)?;
    writer.write_image_data(&image.rgba).map_err(failed)?;
    writer.finish().map_err(failed)?;
    Ok(bytes)
}

/// The escape sequence that shows a PNG at the cursor: iTerm2's inline image protocol.
///
/// The size is given in pixels, and is the size of the PNG, so that the terminal shows the image
/// as rendered. `preserveAspectRatio=0` says to take both numbers as they are: by default a
/// terminal works the height out again from the width and the aspect ratio, and wezterm-term
/// (smarterterm's emulator) does that in single precision and rounds down, which for some sizes
/// (55 x 27, for one) gives a pixel less and a formula blurred by rescaling.
pub fn inline_image_sequence(png: &[u8], width: u32, height: u32) -> String {
    let payload = base64::engine::general_purpose::STANDARD.encode(png);
    format!("\x1b]1337;File=inline=1;width={width}px;height={height}px;preserveAspectRatio=0:{payload}\x07")
}

/// The same, with the size in character cells: the image fills exactly `columns` x `rows` cells
/// and leaves the cursor after its last column, on its last row.
///
/// For an image inside laid-out text, where a line must come out as wide as it was counted.
/// Pad the image with [`fit_to_cells`] first, or the terminal stretches it to the cells.
pub fn inline_image_sequence_in_cells(png: &[u8], columns: u32, rows: u32) -> String {
    let payload = base64::engine::general_purpose::STANDARD.encode(png);
    format!("\x1b]1337;File=inline=1;width={columns};height={rows};preserveAspectRatio=0:{payload}\x07")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inline_formula_is_moved_down_to_the_text_baseline_of_its_row() {
        // 10 pixels tall with the baseline 8 from the top, in an 18-pixel row whose text
        // baseline is at 14.4: moved down by 6.
        let small = RenderedMath { width: 2, height: 10, rgba: vec![7; 2 * 10 * 4], baseline: 8.0 };
        let fitted = fit_to_rows(&small, 18);
        assert_eq!((fitted.width, fitted.height, fitted.baseline), (2, 18, 14.0));
        let row = 2 * 4;
        assert!(fitted.rgba[..6 * row].iter().all(|byte| *byte == 0), "transparent above");
        assert!(fitted.rgba[6 * row..16 * row].iter().all(|byte| *byte == 7), "the formula");
        assert!(fitted.rgba[16 * row..].iter().all(|byte| *byte == 0), "transparent below");

        // No room to go down far enough: as far as it goes, and never a second row.
        let deep = RenderedMath { width: 1, height: 16, rgba: vec![7; 16 * 4], baseline: 8.0 };
        assert_eq!((fit_to_rows(&deep, 18).height, fit_to_rows(&deep, 18).baseline), (18, 10.0));
        // Higher than the row above its baseline: it stays at the top.
        let high = RenderedMath { width: 1, height: 17, rgba: vec![7; 17 * 4], baseline: 16.0 };
        assert_eq!((fit_to_rows(&high, 18).height, fit_to_rows(&high, 18).baseline), (18, 16.0));
        // Exactly a row: nothing to do.
        let exact = RenderedMath { width: 1, height: 18, rgba: vec![7; 18 * 4], baseline: 12.0 };
        assert_eq!(fit_to_rows(&exact, 18), exact);
        // Taller than a row: whole rows, with the baseline in the last one, where the cursor
        // is left and the text goes on.
        let tall = RenderedMath { width: 1, height: 40, rgba: vec![7; 40 * 4], baseline: 30.0 };
        let fitted = fit_to_rows(&tall, 18);
        assert_eq!((fitted.height, fitted.baseline), (54, 44.0));
        assert_eq!(fitted.rgba.len(), 54 * 4);
    }

    #[test]
    fn an_image_is_padded_to_whole_cells_and_its_pixels_are_kept() {
        // 5 x 3 pixels in cells of 4 x 2: two columns and two rows, 8 x 4 pixels.
        let image = RenderedMath { width: 5, height: 3, rgba: vec![9; 5 * 3 * 4], baseline: 2.0 };
        let (fitted, columns, rows) = fit_to_cells(&image, 4, 2, false);
        assert_eq!((columns, rows, fitted.width, fitted.height, fitted.baseline), (2, 2, 8, 4, 2.0));
        for (y, row) in fitted.rgba.as_chunks::<32>().0.iter().enumerate() {
            let inked = row.iter().filter(|byte| **byte == 9).count();
            assert_eq!(inked, if y < 3 { 5 * 4 } else { 0 }, "row {y}");
            assert!(row[..inked].iter().all(|byte| *byte == 9), "ink is at the left, row {y}");
        }
        // Centred: 5 pixels tall in two rows of 4 leaves 3 free, 1 of them above.
        let image = RenderedMath { width: 4, height: 5, rgba: vec![9; 4 * 5 * 4], baseline: 4.0 };
        let (fitted, columns, rows) = fit_to_cells(&image, 4, 4, true);
        assert_eq!((columns, rows, fitted.height, fitted.baseline), (1, 2, 8, 5.0));
        assert!(fitted.rgba[..16].iter().all(|byte| *byte == 0), "transparent above");
        assert!(fitted.rgba[16..6 * 16].iter().all(|byte| *byte == 9), "the formula");
        assert!(fitted.rgba[6 * 16..].iter().all(|byte| *byte == 0), "transparent below");
        // Already whole cells: unchanged. A cell size of zero is taken as one pixel.
        assert_eq!(fit_to_cells(&image, 4, 5, true), (image.clone(), 1, 1));
        assert_eq!(fit_to_cells(&image, 0, 0, false), (image.clone(), 4, 5));
    }

    #[test]
    fn font_size_follows_the_row_height_within_what_the_renderer_accepts() {
        assert_eq!((font_size_for_row(18), font_size_for_row(36), font_size_for_row(20)), (14.0, 28.0, 16.0));
        assert_eq!((font_size_for_row(1), font_size_for_row(100_000)), (4.0, 512.0));
    }

    #[test]
    fn the_escape_sequence_states_the_size_in_pixels_or_in_cells() {
        assert_eq!(
            inline_image_sequence(b"abc", 55, 27),
            "\x1b]1337;File=inline=1;width=55px;height=27px;preserveAspectRatio=0:YWJj\x07"
        );
        assert_eq!(
            inline_image_sequence_in_cells(b"abc", 7, 2),
            "\x1b]1337;File=inline=1;width=7;height=2;preserveAspectRatio=0:YWJj\x07"
        );
    }

    #[test]
    fn the_png_file_holds_the_pixels() {
        let image = RenderedMath { width: 2, height: 1, rgba: vec![1, 2, 3, 4, 5, 6, 7, 8], baseline: 1.0 };
        let file = encode_png(&image).unwrap();
        let mut reader = png::Decoder::new(&file[..]).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((frame.width, frame.height, &pixels[..frame.buffer_size()]), (2, 1, &image.rgba[..]));
    }
}
