//! Sparklines: a row of numbers drawn as a chart small enough to sit in a line of text.
//!
//! [`render`] draws one as pixels (a line, with the area under it lightly filled and a dot on the
//! last value, or bars), for the inline image protocol that formulas use too. [`text`] writes
//! one with the eight block characters `▁▂▃▄▅▆▇█`, for a terminal that shows no images, a file or
//! a log.

use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

use crate::RenderedMath;

/// The most numbers one chart takes. More are refused rather than drawn into a blur: a chart of a
/// few hundred pixels shows a few hundred values at best.
pub const MAX_VALUES: usize = 100_000;

/// The block characters of [`text`], lowest first.
const BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// How the values are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    /// A line through the values, the area under it lightly filled, a dot on the last value.
    #[default]
    Line,
    /// One bar per value, or per group of values when there are more than room for bars.
    Bars,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SparkOptions {
    /// Size of the picture in pixels.
    pub width: u32,
    pub height: u32,
    /// Red, green, blue.
    pub color: [u8; 3],
    pub style: Style,
    /// The values at the bottom and the top edge; the smallest and largest value when `None`.
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl Default for SparkOptions {
    fn default() -> Self {
        Self {
            width: 160,
            height: 18,
            color: DEFAULT_COLOR,
            style: Style::Line,
            min: None,
            max: None,
        }
    }
}

/// A blue that reads on dark and on light backgrounds.
pub const DEFAULT_COLOR: [u8; 3] = [0x5a, 0xa9, 0xe6];

/// The numbers in a text: separated by blanks, commas or semicolons. With `lenient`, words that
/// are not numbers are skipped (the header lines of `vmstat` and the like); otherwise the first
/// one is an error that names it. Infinite and not-a-number values are never taken.
pub fn parse_values(text: &str, lenient: bool) -> Result<Vec<f64>, String> {
    let mut values = Vec::new();
    for word in text
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .filter(|word| !word.is_empty())
    {
        match word.parse::<f64>() {
            Ok(value) if value.is_finite() => values.push(value),
            _ if lenient => {}
            _ => {
                return Err(format!(
                    "\"{}\" is not a number",
                    crate::tty::printable(word)
                ));
            }
        }
        if values.len() > MAX_VALUES {
            return Err(format!("more than {MAX_VALUES} numbers"));
        }
    }
    Ok(values)
}

/// `values` brought down to at most `count` by averaging neighbours, oldest first. Fewer values
/// than that are returned as they are.
pub fn downsample(values: &[f64], count: usize) -> Vec<f64> {
    if values.len() <= count || count == 0 {
        return values.to_vec();
    }
    (0..count)
        .map(|i| {
            let (start, end) = (
                i * values.len() / count,
                ((i + 1) * values.len() / count).max(i * values.len() / count + 1),
            );
            values[start..end].iter().sum::<f64>() / (end - start) as f64
        })
        .collect()
}

/// The range the chart spans: the asked-for ends, or the values' own. A flat series, or ends
/// that meet, get a range of one around them, so that the line runs through the middle.
fn range(values: &[f64], min: Option<f64>, max: Option<f64>) -> (f64, f64) {
    let low = min.unwrap_or_else(|| values.iter().copied().fold(f64::INFINITY, f64::min));
    let high = max.unwrap_or_else(|| values.iter().copied().fold(f64::NEG_INFINITY, f64::max));
    if !(low.is_finite() && high.is_finite()) || high <= low {
        let middle = if low.is_finite() { low } else { 0.0 };
        return (middle - 0.5, middle + 0.5);
    }
    (low, high)
}

/// Where a value falls between the ends, from 0 (bottom) to 1 (top), clamped.
fn level(value: f64, (low, high): (f64, f64)) -> f64 {
    ((value - low) / (high - low)).clamp(0.0, 1.0)
}

/// The values as block characters, at most `width` of them (averaged when there are more).
pub fn text(values: &[f64], width: usize, min: Option<f64>, max: Option<f64>) -> String {
    let values = downsample(values, width.max(1));
    let span = range(&values, min, max);
    values
        .iter()
        .map(|value| BLOCKS[((level(*value, span) * 7.0).round() as usize).min(7)])
        .collect()
}

/// The chart as pixels with a transparent background. An empty series is an empty picture.
pub fn render(values: &[f64], options: &SparkOptions) -> RenderedMath {
    let (width, height) = (options.width.max(1), options.height.max(1));
    let mut pixmap = Pixmap::new(width, height).expect("a picture of at least one pixel");
    if !values.is_empty() {
        match options.style {
            Style::Line => draw_line(&mut pixmap, values, options),
            Style::Bars => draw_bars(&mut pixmap, values, options),
        }
    }
    // tiny-skia keeps premultiplied alpha; pictures here have straight alpha.
    let rgba = pixmap.pixels().iter().flat_map(|pixel| {
        let pixel = pixel.demultiply();
        [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()]
    });
    RenderedMath {
        width,
        height,
        rgba: rgba.collect(),
        baseline: height as f32,
    }
}

fn paint(color: [u8; 3], alpha: u8) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], alpha);
    paint.anti_alias = true;
    paint
}

fn draw_line(pixmap: &mut Pixmap, values: &[f64], options: &SparkOptions) {
    let (width, height) = (pixmap.width() as f32, pixmap.height() as f32);
    // About a twelfth of the height, between a pixel and a bit and two pixels: thick enough to
    // see in a row of text, thin enough to keep the shape in a chart of several rows.
    let stroke_width = (height / 12.0).clamp(1.25, 2.0);
    let dot = stroke_width * 1.4;
    // Room for the dot on the last value at the right, and for half the line at top and bottom.
    let (left, right) = (stroke_width / 2.0, width - dot - 0.5);
    let (top, bottom) = (
        dot.max(stroke_width / 2.0) + 0.5,
        height - stroke_width / 2.0 - 0.5,
    );
    let values = downsample(values, ((right - left).max(1.0) as usize).max(1));
    let span = range(&values, options.min, options.max);
    let points: Vec<(f32, f32)> = values
        .iter()
        .enumerate()
        .map(|(i, value)| {
            let x = if values.len() == 1 {
                right
            } else {
                left + (right - left) * i as f32 / (values.len() - 1) as f32
            };
            (x, bottom - (bottom - top) * level(*value, span) as f32)
        })
        .collect();

    if points.len() > 1 {
        let mut area = PathBuilder::new();
        area.move_to(points[0].0, height);
        for (x, y) in &points {
            area.line_to(*x, *y);
        }
        area.line_to(points[points.len() - 1].0, height);
        area.close();
        if let Some(area) = area.finish() {
            pixmap.fill_path(
                &area,
                &paint(options.color, 0x40),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        let mut line = PathBuilder::new();
        line.move_to(points[0].0, points[0].1);
        for (x, y) in &points[1..] {
            line.line_to(*x, *y);
        }
        if let Some(line) = line.finish() {
            let stroke = Stroke {
                width: stroke_width,
                line_cap: tiny_skia::LineCap::Round,
                line_join: tiny_skia::LineJoin::Round,
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &line,
                &paint(options.color, 0xff),
                &stroke,
                Transform::identity(),
                None,
            );
        }
    }
    let (x, y) = points[points.len() - 1];
    if let Some(circle) = PathBuilder::from_circle(x, y, dot) {
        pixmap.fill_path(
            &circle,
            &paint(options.color, 0xff),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn draw_bars(pixmap: &mut Pixmap, values: &[f64], options: &SparkOptions) {
    let (width, height) = (pixmap.width() as f32, pixmap.height() as f32);
    // Bars of at least two pixels with a pixel between them; more values are averaged in groups.
    let gap = if width >= 8.0 { 1.0 } else { 0.0 };
    let values = downsample(values, ((width + gap) / (2.0 + gap)).max(1.0) as usize);
    let pitch = (width + gap) / values.len() as f32;
    let span = range(&values, options.min, options.max);
    let fill = paint(options.color, 0xff);
    for (i, value) in values.iter().enumerate() {
        // The smallest value still gets a sliver, so that a bar is there to see.
        let bar = (height * level(*value, span) as f32).max(1.0);
        let x = (i as f32 * pitch).round();
        let right = ((i + 1) as f32 * pitch - gap).round().max(x + 1.0);
        if let Some(rect) = Rect::from_ltrb(x, height - bar, right, height) {
            pixmap.fill_rect(rect, &fill, Transform::identity(), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_between_blanks_and_commas() {
        assert_eq!(
            parse_values("1 2,3;\n-4.5\t1e2", false),
            Ok(vec![1.0, 2.0, 3.0, -4.5, 100.0])
        );
        assert_eq!(parse_values("", false), Ok(vec![]));
        assert_eq!(
            parse_values("1 two 3", false),
            Err("\"two\" is not a number".to_string())
        );
        assert!(parse_values("1 inf", false).is_err() && parse_values("nan", false).is_err());
        assert_eq!(
            parse_values("procs us sy\n 3 12 4 NaN", true),
            Ok(vec![3.0, 12.0, 4.0])
        );
    }

    #[test]
    fn many_values_are_averaged_down_and_few_kept() {
        assert_eq!(downsample(&[1.0, 3.0, 5.0, 7.0], 2), vec![2.0, 6.0]);
        assert_eq!(downsample(&[1.0, 2.0, 3.0], 2), vec![1.0, 2.5]);
        assert_eq!(downsample(&[1.0, 2.0], 5), vec![1.0, 2.0]);
        assert_eq!(downsample(&[1.0, 2.0, 3.0], 3).len(), 3);
    }

    #[test]
    fn text_uses_the_lowest_block_for_the_least_and_the_full_one_for_the_most() {
        assert_eq!(
            text(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0], 80, None, None),
            "▁▂▃▄▅▆▇█"
        );
        assert_eq!(
            text(&[5.0, 5.0, 5.0], 80, None, None),
            "▅▅▅",
            "a flat series runs through the middle"
        );
        assert_eq!(
            text(&[0.0, 50.0, 200.0], 80, Some(0.0), Some(100.0)),
            "▁▅█",
            "fixed ends, clamped"
        );
        assert_eq!(
            text(&[0.0, 0.0, 10.0, 10.0], 2, None, None),
            "▁█",
            "averaged to the width"
        );
        assert_eq!(text(&[], 10, None, None), "");
    }

    /// The rows of a picture's column that have ink in them (alpha of a half or more).
    fn inked(image: &RenderedMath, x: u32) -> Vec<u32> {
        (0..image.height)
            .filter(|y| image.rgba[((y * image.width + x) * 4 + 3) as usize] >= 128)
            .collect()
    }

    #[test]
    fn a_rising_line_starts_low_and_ends_high_with_a_dot() {
        let options = SparkOptions {
            width: 60,
            height: 18,
            ..SparkOptions::default()
        };
        let image = render(&[0.0, 1.0, 2.0, 3.0], &options);
        assert_eq!(
            (image.width, image.height, image.rgba.len()),
            (60, 18, 60 * 18 * 4)
        );
        let (first, last) = (inked(&image, 1), inked(&image, 56));
        assert!(
            first.iter().all(|y| *y >= 12),
            "the start is low: {first:?}"
        );
        assert!(last.iter().any(|y| *y <= 5), "the end is high: {last:?}");
        // The colour is the one asked for, where the line is solid.
        let solid = image
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .find(|px| px[3] == 255)
            .expect("solid ink");
        assert_eq!(&solid[..3], &DEFAULT_COLOR);
        // The area under the line is filled lightly, not solidly.
        let below = ((17 * 60 + 30) * 4 + 3) as usize;
        assert!(
            (0x20..0x80).contains(&image.rgba[below]),
            "alpha under the line: {}",
            image.rgba[below]
        );
    }

    #[test]
    fn bars_rise_with_their_values() {
        let options = SparkOptions {
            width: 30,
            height: 20,
            style: Style::Bars,
            ..SparkOptions::default()
        };
        let image = render(&[1.0, 2.0, 3.0], &options);
        let heights: Vec<usize> = [4, 14, 24]
            .iter()
            .map(|x| inked(&image, *x).len())
            .collect();
        assert!(
            heights[0] >= 1 && heights[0] < heights[1] && heights[1] < heights[2],
            "{heights:?}"
        );
        assert_eq!(heights[2], 20, "the largest reaches the top");
        assert!(inked(&image, 9).is_empty(), "a gap between bars");
    }

    #[test]
    fn nothing_to_draw_is_a_transparent_picture() {
        let image = render(
            &[],
            &SparkOptions {
                width: 5,
                height: 3,
                ..SparkOptions::default()
            },
        );
        assert!(image.rgba.iter().all(|byte| *byte == 0));
        let one = render(
            &[7.0],
            &SparkOptions {
                width: 20,
                height: 10,
                ..SparkOptions::default()
            },
        );
        assert!(
            one.rgba.as_chunks::<4>().0.iter().any(|px| px[3] == 255),
            "a single value is a dot"
        );
    }
}
