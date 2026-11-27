//! Box-drawing and block characters (U+2500–U+259F) drawn as shapes instead of with the font, so
//! that lines join across cells whatever the font and the cell size, as in Windows Terminal and
//! most terminals. Written from the Unicode charts; nothing here is from another terminal.
//!
//! [`pieces`] works out the shapes for one cell; the renderer draws them. Coordinates are pixels
//! from the cell's row top, with `left` and `right` the cell's edges rounded to whole pixels, so
//! the lines of neighbouring cells meet exactly.

/// One shape to draw in the text's colour.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Piece {
    /// A filled rectangle; `alpha` scales the colour's opacity (the shade characters).
    Rect { x: f32, y: f32, w: f32, h: f32, alpha: f32 },
    /// A stroked path (arcs and diagonals), `width` pixels wide.
    Stroke { path: Vec<Step>, width: f32 },
}

/// One step of a path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Step {
    Move(f32, f32),
    Line(f32, f32),
    /// A cubic Bézier curve: two control points, then the end.
    Curve(f32, f32, f32, f32, f32, f32),
}

/// The cell, in pixels.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cell {
    pub left: f32,
    pub right: f32,
    pub height: f32,
}

/// What a line in one direction from the centre is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Weight {
    None,
    Light,
    Heavy,
    Double,
}

use Weight::{Double as D, Heavy as H, Light as L, None as N};

/// Lines from the centre to the left, right, up and down, for U+2500 to U+254B (light and heavy
/// lines and their junctions) and U+2550 to U+256C (double lines). `None` marks the dashed lines,
/// handled apart.
fn arms(c: char) -> Option<[Weight; 4]> {
    // [left, right, up, down]
    const T: [[Weight; 4]; 0x4C] = [
        [L, L, N, N], [H, H, N, N], [N, N, L, L], [N, N, H, H], // ─ ━ │ ┃
        [N, N, N, N], [N, N, N, N], [N, N, N, N], [N, N, N, N], // ┄ ┅ ┆ ┇ (dashes)
        [N, N, N, N], [N, N, N, N], [N, N, N, N], [N, N, N, N], // ┈ ┉ ┊ ┋ (dashes)
        [N, L, N, L], [N, H, N, L], [N, L, N, H], [N, H, N, H], // ┌ ┍ ┎ ┏
        [L, N, N, L], [H, N, N, L], [L, N, N, H], [H, N, N, H], // ┐ ┑ ┒ ┓
        [N, L, L, N], [N, H, L, N], [N, L, H, N], [N, H, H, N], // └ ┕ ┖ ┗
        [L, N, L, N], [H, N, L, N], [L, N, H, N], [H, N, H, N], // ┘ ┙ ┚ ┛
        [N, L, L, L], [N, H, L, L], [N, L, H, L], [N, L, L, H], // ├ ┝ ┞ ┟
        [N, L, H, H], [N, H, H, L], [N, H, L, H], [N, H, H, H], // ┠ ┡ ┢ ┣
        [L, N, L, L], [H, N, L, L], [L, N, H, L], [L, N, L, H], // ┤ ┥ ┦ ┧
        [L, N, H, H], [H, N, H, L], [H, N, L, H], [H, N, H, H], // ┨ ┩ ┪ ┫
        [L, L, N, L], [H, L, N, L], [L, H, N, L], [H, H, N, L], // ┬ ┭ ┮ ┯
        [L, L, N, H], [H, L, N, H], [L, H, N, H], [H, H, N, H], // ┰ ┱ ┲ ┳
        [L, L, L, N], [H, L, L, N], [L, H, L, N], [H, H, L, N], // ┴ ┵ ┶ ┷
        [L, L, H, N], [H, L, H, N], [L, H, H, N], [H, H, H, N], // ┸ ┹ ┺ ┻
        [L, L, L, L], [H, L, L, L], [L, H, L, L], [H, H, L, L], // ┼ ┽ ┾ ┿
        [L, L, H, L], [L, L, L, H], [L, L, H, H], [H, L, H, L], // ╀ ╁ ╂ ╃
        [L, H, H, L], [H, L, L, H], [L, H, L, H], [H, H, H, L], // ╄ ╅ ╆ ╇
        [H, H, L, H], [H, L, H, H], [L, H, H, H], [H, H, H, H], // ╈ ╉ ╊ ╋
    ];
    const DOUBLE: [[Weight; 4]; 0x1D] = [
        [D, D, N, N], [N, N, D, D], // ═ ║
        [N, D, N, L], [N, L, N, D], [N, D, N, D], // ╒ ╓ ╔
        [D, N, N, L], [L, N, N, D], [D, N, N, D], // ╕ ╖ ╗
        [N, D, L, N], [N, L, D, N], [N, D, D, N], // ╘ ╙ ╚
        [D, N, L, N], [L, N, D, N], [D, N, D, N], // ╛ ╜ ╝
        [N, D, L, L], [N, L, D, D], [N, D, D, D], // ╞ ╟ ╠
        [D, N, L, L], [L, N, D, D], [D, N, D, D], // ╡ ╢ ╣
        [D, D, N, L], [L, L, N, D], [D, D, N, D], // ╤ ╥ ╦
        [D, D, L, N], [L, L, D, N], [D, D, D, N], // ╧ ╨ ╩
        [D, D, L, L], [L, L, D, D], [D, D, D, D], // ╪ ╫ ╬
    ];
    let code = c as u32;
    match code {
        0x2500..=0x254B => Some(T[(code - 0x2500) as usize]).filter(|a| a.iter().any(|w| *w != N)),
        0x2550..=0x256C => Some(DOUBLE[(code - 0x2550) as usize]),
        // Half lines: ╴ ╵ ╶ ╷ ╸ ╹ ╺ ╻ ╼ ╽ ╾ ╿
        0x2574 => Some([L, N, N, N]),
        0x2575 => Some([N, N, L, N]),
        0x2576 => Some([N, L, N, N]),
        0x2577 => Some([N, N, N, L]),
        0x2578 => Some([H, N, N, N]),
        0x2579 => Some([N, N, H, N]),
        0x257A => Some([N, H, N, N]),
        0x257B => Some([N, N, N, H]),
        0x257C => Some([L, H, N, N]),
        0x257D => Some([N, N, L, H]),
        0x257E => Some([H, L, N, N]),
        0x257F => Some([N, N, H, L]),
        _ => None,
    }
}

/// Whether `c` is drawn by [`pieces`] rather than with the font.
pub(crate) fn handles(c: char) -> bool {
    matches!(c as u32, 0x2500..=0x259F)
}

/// The width of a light line for cells `height` pixels tall.
pub(crate) fn light_width(height: f32) -> f32 {
    (height / 16.0).round().max(1.0)
}

/// The shapes for `c` in `cell`, or `None` if `c` is not one of ours.
pub(crate) fn pieces(c: char, cell: Cell) -> Option<Vec<Piece>> {
    let code = c as u32;
    if !handles(c) {
        return None;
    }
    let (left, right, height) = (cell.left, cell.right, cell.height);
    let width = right - left;
    let light = light_width(height);
    let heavy = light * 2.0;
    // The centre lines, on whole pixels so that a light line is crisp.
    let cx = left + ((width - light) / 2.0).floor() + light / 2.0;
    let cy = ((height - light) / 2.0).floor() + light / 2.0;
    let rect = |x: f32, y: f32, w: f32, h: f32| Piece::Rect { x, y, w, h, alpha: 1.0 };

    if let Some(arms) = arms(c) {
        return Some(lines(arms, cell, cx, cy, light, heavy));
    }
    let mut out = Vec::new();
    match code {
        // Dashed lines: ┄ ┅ ┆ ┇ ┈ ┉ ┊ ┋ ╌ ╍ ╎ ╏
        0x2504..=0x250B | 0x254C..=0x254F => {
            let (dashes, heavy_line, vertical) = match code {
                0x2504..=0x250B => (if code < 0x2508 { 3 } else { 4 }, code % 2 == 1, code % 4 >= 2),
                _ => (2, code % 2 == 1, code >= 0x254E),
            };
            let thick = if heavy_line { heavy } else { light };
            let length = if vertical { height } else { width };
            let step = length / dashes as f32;
            let dash = (step / 2.0).max(1.0);
            for n in 0..dashes {
                let start = n as f32 * step + (step - dash) / 2.0;
                out.push(if vertical {
                    rect(cx - thick / 2.0, start, thick, dash)
                } else {
                    rect(left + start, cy - thick / 2.0, dash, thick)
                });
            }
        }
        // Rounded corners: ╭ ╮ ╯ ╰, a quarter circle between the middles of two edges.
        0x256D..=0x2570 => {
            let r = (width / 2.0).min(height / 2.0);
            let k = 0.552_284_8 * r;
            let (sx, sy) = match code {
                0x256D => (1.0, 1.0),   // to the right and down
                0x256E => (-1.0, 1.0),  // to the left and down
                0x256F => (-1.0, -1.0), // to the left and up
                _ => (1.0, -1.0),       // to the right and up
            };
            let edge_x = if sx > 0.0 { right } else { left };
            let edge_y = if sy > 0.0 { height } else { 0.0 };
            let path = vec![
                Step::Move(edge_x, cy),
                Step::Line(cx + sx * r, cy),
                Step::Curve(cx + sx * (r - k), cy, cx, cy + sy * (r - k), cx, cy + sy * r),
                Step::Line(cx, edge_y),
            ];
            out.push(Piece::Stroke { path, width: light });
        }
        // Diagonals: ╱ ╲ ╳
        0x2571..=0x2573 => {
            if code != 0x2572 {
                out.push(Piece::Stroke { path: vec![Step::Move(right, 0.0), Step::Line(left, height)], width: light });
            }
            if code != 0x2571 {
                out.push(Piece::Stroke { path: vec![Step::Move(left, 0.0), Step::Line(right, height)], width: light });
            }
        }
        // Lower eighths ▁ to ▇, and the full block █.
        0x2581..=0x2588 => {
            let h = (height * (code - 0x2580) as f32 / 8.0).round();
            out.push(rect(left, height - h, width, h));
        }
        // Left eighths ▉ to ▏.
        0x2589..=0x258F => {
            let w = (width * (0x2590 - code) as f32 / 8.0).round();
            out.push(rect(left, 0.0, w, height));
        }
        0x2580 => out.push(rect(left, 0.0, width, (height / 2.0).round())), // ▀
        0x2590 => {
            // ▐
            let w = (width / 2.0).round();
            out.push(rect(right - w, 0.0, w, height));
        }
        // Shades ░ ▒ ▓: the whole cell, a quarter, half or three quarters opaque.
        0x2591..=0x2593 => out.push(Piece::Rect { x: left, y: 0.0, w: width, h: height, alpha: (code - 0x2590) as f32 / 4.0 }),
        0x2594 => out.push(rect(left, 0.0, width, (height / 8.0).round().max(1.0))), // ▔
        0x2595 => {
            // ▕
            let w = (width / 8.0).round().max(1.0);
            out.push(rect(right - w, 0.0, w, height));
        }
        // Quadrants ▖ ▗ ▘ ▙ ▚ ▛ ▜ ▝ ▞ ▟: upper left, upper right, lower left, lower right.
        0x2596..=0x259F => {
            const QUADRANTS: [[bool; 4]; 10] = [
                [false, false, true, false], // ▖
                [false, false, false, true], // ▗
                [true, false, false, false], // ▘
                [true, false, true, true],   // ▙
                [true, false, false, true],  // ▚
                [true, true, true, false],   // ▛
                [true, true, false, true],   // ▜
                [false, true, false, false], // ▝
                [false, true, true, false],  // ▞
                [false, true, true, true],   // ▟
            ];
            let mid_x = left + (width / 2.0).round();
            let mid_y = (height / 2.0).round();
            let quarters = [
                (left, 0.0, mid_x - left, mid_y),
                (mid_x, 0.0, right - mid_x, mid_y),
                (left, mid_y, mid_x - left, height - mid_y),
                (mid_x, mid_y, right - mid_x, height - mid_y),
            ];
            for (on, (x, y, w, h)) in QUADRANTS[(code - 0x2596) as usize].iter().zip(quarters) {
                if *on {
                    out.push(rect(x, y, w, h));
                }
            }
        }
        _ => return None,
    }
    Some(out)
}

/// The rectangles of a junction of straight lines (single, heavy or double) from the centre.
fn lines([l, r, u, d]: [Weight; 4], cell: Cell, cx: f32, cy: f32, light: f32, heavy: f32) -> Vec<Piece> {
    let (left, right, height) = (cell.left, cell.right, cell.height);
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| Piece::Rect { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0), alpha: 1.0 };
    // A double line is two light lines, a light line's width apart on each side of the centre.
    let gap = light;
    let thickness = |w: Weight| match w {
        Light => light,
        Heavy => heavy,
        _ => 0.0,
    };
    // How far past the centre a line reaches to meet the lines across it: half the widest of
    // them, or to the far side of a double line.
    let reach = |a: Weight, b: Weight| {
        let half = |w: Weight| match w {
            N => 0.0,
            D => gap + light / 2.0,
            w => thickness(w) / 2.0,
        };
        half(a).max(half(b))
    };
    let mut out = Vec::new();
    use Weight::{Heavy, Light};

    // Horizontal arms.
    for (w, to_left) in [(l, true), (r, false)] {
        match w {
            N => {}
            D => {
                // Each of the two lines stops where it meets a double line across it, or turns
                // the corner round it.
                let (top_y, bottom_y) = (cy - gap, cy + gap);
                let sign = if to_left { -1.0 } else { 1.0 };
                let end = |near_up: bool| {
                    let (same, other) = if near_up { (u, d) } else { (d, u) };
                    // Over the line it meets by half a line, so the corners close.
                    if same == D {
                        cx + sign * (gap - light / 2.0)
                    } else if other == D {
                        cx - sign * (gap + light / 2.0)
                    } else {
                        cx
                    }
                };
                for (y, near_up) in [(top_y, true), (bottom_y, false)] {
                    let stop = end(near_up);
                    let (x0, x1) = if to_left { (left, stop) } else { (stop, right) };
                    out.push(rect(x0, y - light / 2.0, x1, y + light / 2.0));
                }
            }
            w => {
                let half = thickness(w) / 2.0;
                let over = reach(u, d).max(if (to_left && r == N) || (!to_left && l == N) { half } else { 0.0 });
                let (x0, x1) = if to_left { (left, cx + over) } else { (cx - over, right) };
                out.push(rect(x0, cy - half, x1, cy + half));
            }
        }
    }
    // Vertical arms.
    for (w, upward) in [(u, true), (d, false)] {
        match w {
            N => {}
            D => {
                let (left_x, right_x) = (cx - gap, cx + gap);
                let sign = if upward { -1.0 } else { 1.0 };
                let end = |near_left: bool| {
                    let (same, other) = if near_left { (l, r) } else { (r, l) };
                    // Over the line it meets by half a line, so the corners close.
                    if same == D {
                        cy + sign * (gap - light / 2.0)
                    } else if other == D {
                        cy - sign * (gap + light / 2.0)
                    } else {
                        cy
                    }
                };
                for (x, near_left) in [(left_x, true), (right_x, false)] {
                    let stop = end(near_left);
                    let (y0, y1) = if upward { (0.0, stop) } else { (stop, height) };
                    out.push(rect(x - light / 2.0, y0, x + light / 2.0, y1));
                }
            }
            w => {
                let half = thickness(w) / 2.0;
                let over = reach(l, r).max(if (upward && d == N) || (!upward && u == N) { half } else { 0.0 });
                let (y0, y1) = if upward { (0.0, cy + over) } else { (cy - over, height) };
                out.push(rect(cx - half, y0, cx + half, y1));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL: Cell = Cell { left: 10.0, right: 20.0, height: 20.0 };

    /// The pixels covered by the rectangles of `c`, as a grid of characters (`#` covered).
    fn picture(c: char) -> Vec<String> {
        let pieces = pieces(c, CELL).unwrap();
        (0..20)
            .map(|y| {
                (10..20)
                    .map(|x| {
                        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                        let on = pieces.iter().any(|p| match p {
                            Piece::Rect { x, y, w, h, .. } => px >= *x && px < x + w && py >= *y && py < y + h,
                            Piece::Stroke { .. } => false,
                        });
                        if on { '#' } else { '.' }
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn every_character_of_the_two_blocks_has_a_shape() {
        for code in 0x2500..=0x259F {
            let c = char::from_u32(code).unwrap();
            let shapes = pieces(c, CELL).unwrap_or_default();
            assert!(!shapes.is_empty(), "U+{code:04X} {c} has no shape");
        }
        assert!(pieces('a', CELL).is_none() && !handles('a'));
    }

    #[test]
    fn lines_reach_the_edges_they_point_to_so_neighbours_join() {
        let p = picture('┼');
        // Light lines are one pixel wide in a 20-pixel cell, on row and column 9 (cell x 14).
        assert_eq!(p[9], "##########");
        assert!(p.iter().all(|row| row.as_bytes()[4] == b'#'));
        let corner = picture('┌');
        assert_eq!(&corner[9], "....######");
        assert_eq!(&corner[19], "....#.....");
        assert_eq!(&corner[0], "..........");
    }

    #[test]
    fn heavy_lines_are_twice_as_wide() {
        let p = picture('━');
        assert_eq!(p.iter().filter(|row| row.as_str() == "##########").count(), 2);
    }

    #[test]
    fn double_corners_leave_the_inside_open() {
        let p = picture('╔');
        // Outer lines at row and column 8, inner ones at 10 (cell x 13 and 15).
        assert_eq!(&p[8], "...#######");
        assert_eq!(&p[10], "...#.#####");
        assert_eq!(&p[19], "...#.#....");
        let cross = picture('╬');
        assert_eq!(&cross[9], "..........", "the middle row is the gap between the lines");
        assert_eq!(&cross[8], "####.#####");
    }

    #[test]
    fn blocks_fill_their_part_of_the_cell() {
        let half = picture('▄');
        assert!(half[..10].iter().all(|row| row == ".........."));
        assert!(half[10..].iter().all(|row| row == "##########"));
        let quadrants = picture('▚');
        assert_eq!(&quadrants[0], "#####.....");
        assert_eq!(&quadrants[19], ".....#####");
        let Piece::Rect { alpha, .. } = pieces('▒', CELL).unwrap()[0] else { panic!() };
        assert_eq!(alpha, 0.5);
    }
}
