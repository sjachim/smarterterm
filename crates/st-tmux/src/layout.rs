//! tmux's layout strings: how the panes of a window are arranged.
//!
//! A layout such as `6b8b,100x30,0,0{50x30,0,0,0,49x30,51,0,1}` is a checksum followed by a
//! tree of cells. Every cell starts with `WIDTHxHEIGHT,X,Y` in character cells, measured from
//! the window's top left corner. A pane ends with `,ID`; a split is followed by its children,
//! in `{}` when they sit side by side and in `[]` when they are stacked. Neighbouring panes are
//! one cell apart: tmux keeps that column or row for the border it draws between them (50
//! columns, one for the border, 49 columns: 100).

use std::fmt;

use crate::PaneId;

/// One cell of a layout: a pane, or a split holding more cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// Size in character cells.
    pub width: u32,
    pub height: u32,
    /// Position of the top left cell within the window.
    pub x: u32,
    pub y: u32,
    pub kind: LayoutKind,
}

/// What a cell holds. The names are tmux's own, which avoid the question of whether a
/// "horizontal split" is the one with a horizontal divider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutKind {
    Pane(PaneId),
    /// Children side by side, left to right, with vertical dividers (`{}`; made by
    /// `split-window -h`).
    LeftRight(Vec<Layout>),
    /// Children stacked, top to bottom, with horizontal dividers (`[]`; `split-window -v`).
    TopBottom(Vec<Layout>),
}

/// Where one pane is, taken out of the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneGeometry {
    pub pane: PaneId,
    pub width: u32,
    pub height: u32,
    pub x: u32,
    pub y: u32,
}

/// Why a layout string was not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError {
    /// The string does not follow the format; `at` is the byte where reading stopped.
    Syntax { at: usize },
    /// The checksum in front does not belong to the rest of the string, so the string was cut
    /// short or altered on the way.
    Checksum { stated: u16, computed: u16 },
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutError::Syntax { at } => write!(f, "malformed tmux layout at byte {at}"),
            LayoutError::Checksum { stated, computed } => {
                write!(f, "tmux layout checksum is {stated:04x} but the layout sums to {computed:04x}")
            }
        }
    }
}

impl std::error::Error for LayoutError {}

/// Splits nested deeper than this are refused. A real window cannot come near it (every level
/// needs at least two panes of at least one cell), and the limit keeps a hostile string from
/// exhausting the stack.
const MAX_DEPTH: usize = 100;

impl Layout {
    /// Read a layout as tmux prints it in `%layout-change` and `#{window_layout}`, checksum
    /// included.
    pub fn parse(text: &str) -> Result<Layout, LayoutError> {
        let (sum, body) = text.split_once(',').ok_or(LayoutError::Syntax { at: text.len() })?;
        if sum.len() != 4 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(LayoutError::Syntax { at: 0 });
        }
        let stated = u16::from_str_radix(sum, 16).map_err(|_| LayoutError::Syntax { at: 0 })?;
        let computed = Layout::checksum(body);
        if stated != computed {
            return Err(LayoutError::Checksum { stated, computed });
        }
        // Positions in errors count from the start of the whole string.
        let mut reader = Reader { text: text.as_bytes(), at: sum.len() + 1 };
        let layout = reader.cell(0)?;
        if reader.at != reader.text.len() {
            return Err(reader.error());
        }
        Ok(layout)
    }

    /// tmux's checksum of a layout: `body` is everything after the first comma.
    ///
    /// A 16-bit rotate-and-add over the bytes, the same sum tmux's `layout_checksum` computes
    /// (see `NOTICE.md`). Needed to check what tmux sends and to write a layout tmux will
    /// accept in `select-layout`.
    pub fn checksum(body: &str) -> u16 {
        body.bytes().fold(0u16, |sum, byte| sum.rotate_right(1).wrapping_add(u16::from(byte)))
    }

    /// Every pane with its place, in the order tmux lists them: left to right, top to bottom
    /// within each split.
    pub fn panes(&self) -> Vec<PaneGeometry> {
        let mut out = Vec::new();
        self.collect_panes(&mut out);
        out
    }

    fn collect_panes(&self, out: &mut Vec<PaneGeometry>) {
        match &self.kind {
            LayoutKind::Pane(pane) => {
                out.push(PaneGeometry { pane: *pane, width: self.width, height: self.height, x: self.x, y: self.y })
            }
            LayoutKind::LeftRight(children) | LayoutKind::TopBottom(children) => {
                children.iter().for_each(|child| child.collect_panes(out))
            }
        }
    }

    fn write_body(&self, out: &mut String) {
        use fmt::Write;
        let _ = write!(out, "{}x{},{},{}", self.width, self.height, self.x, self.y);
        let (open, children, close) = match &self.kind {
            LayoutKind::Pane(pane) => {
                let _ = write!(out, ",{}", pane.0);
                return;
            }
            LayoutKind::LeftRight(children) => ('{', children, '}'),
            LayoutKind::TopBottom(children) => ('[', children, ']'),
        };
        out.push(open);
        for (i, child) in children.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            child.write_body(out);
        }
        out.push(close);
    }
}

/// Writes the layout the way tmux does, checksum first, so that the result can be given to
/// `select-layout`.
impl fmt::Display for Layout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut body = String::new();
        self.write_body(&mut body);
        write!(f, "{:04x},{body}", Layout::checksum(&body))
    }
}

struct Reader<'a> {
    text: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn error(&self) -> LayoutError {
        LayoutError::Syntax { at: self.at }
    }

    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn expect(&mut self, byte: u8) -> Result<(), LayoutError> {
        if self.peek() != Some(byte) {
            return Err(self.error());
        }
        self.at += 1;
        Ok(())
    }

    fn number(&mut self) -> Result<u32, LayoutError> {
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        // The slice is ASCII digits only; an empty one or one too large for u32 fails here.
        let digits = std::str::from_utf8(&self.text[start..self.at]).expect("ASCII digits");
        digits.parse().map_err(|_| LayoutError::Syntax { at: start })
    }

    fn cell(&mut self, depth: usize) -> Result<Layout, LayoutError> {
        if depth > MAX_DEPTH {
            return Err(self.error());
        }
        let width = self.number()?;
        self.expect(b'x')?;
        let height = self.number()?;
        self.expect(b',')?;
        let x = self.number()?;
        self.expect(b',')?;
        let y = self.number()?;
        let kind = match self.peek() {
            // tmux itself also reads layouts without pane ids, as a user may type them. What it
            // prints always has them, and without one there is no telling which pane a cell is.
            Some(b',') => {
                self.at += 1;
                LayoutKind::Pane(PaneId(self.number()?))
            }
            Some(b'{') => LayoutKind::LeftRight(self.children(b'}', depth)?),
            Some(b'[') => LayoutKind::TopBottom(self.children(b']', depth)?),
            _ => return Err(self.error()),
        };
        Ok(Layout { width, height, x, y, kind })
    }

    fn children(&mut self, close: u8, depth: usize) -> Result<Vec<Layout>, LayoutError> {
        self.at += 1;
        let mut children = Vec::new();
        loop {
            children.push(self.cell(depth + 1)?);
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(byte) if byte == close => {
                    self.at += 1;
                    return Ok(children);
                }
                _ => return Err(self.error()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Layout strings printed by tmux 3.6a on this machine (2026-11-24). The first four are in
    // the transcripts under tests/fixtures; the last is a 120x40 window after `split-window -h`,
    // `split-window -v -t %1` and `split-window -h -t %2`.
    const ONE_PANE: &str = "a87d,100x30,0,0,0";
    const TWO_SIDE_BY_SIDE: &str = "6b8b,100x30,0,0{50x30,0,0,0,49x30,51,0,1}";
    const TWO_AFTER_RESIZE: &str = "f91d,120x40,0,0{60x40,0,0,0,59x40,61,0,1}";
    const ZOOMED: &str = "aafd,120x40,0,0,0";
    const NESTED: &str =
        "d099,120x40,0,0{60x40,0,0,0,59x40,61,0[59x20,61,0,1,59x19,61,21{29x19,61,21,2,29x19,91,21,3}]}";

    fn pane(id: u32, width: u32, height: u32, x: u32, y: u32) -> Layout {
        Layout { width, height, x, y, kind: LayoutKind::Pane(PaneId(id)) }
    }

    #[test]
    fn a_window_with_one_pane() {
        assert_eq!(Layout::parse(ONE_PANE), Ok(pane(0, 100, 30, 0, 0)));
        assert_eq!(Layout::parse(ZOOMED), Ok(pane(0, 120, 40, 0, 0)));
    }

    #[test]
    fn two_panes_side_by_side_leave_a_column_for_the_divider() {
        let layout = Layout::parse(TWO_SIDE_BY_SIDE).unwrap();
        assert_eq!(
            layout,
            Layout {
                width: 100,
                height: 30,
                x: 0,
                y: 0,
                kind: LayoutKind::LeftRight(vec![pane(0, 50, 30, 0, 0), pane(1, 49, 30, 51, 0)]),
            }
        );
        assert_eq!(Layout::parse(TWO_AFTER_RESIZE).unwrap().panes().len(), 2);
    }

    #[test]
    fn splits_inside_splits() {
        let layout = Layout::parse(NESTED).unwrap();
        let LayoutKind::LeftRight(columns) = &layout.kind else { panic!("{layout:?}") };
        assert_eq!(columns[0], pane(0, 60, 40, 0, 0));
        let LayoutKind::TopBottom(rows) = &columns[1].kind else { panic!("{columns:?}") };
        assert_eq!(rows[0], pane(1, 59, 20, 61, 0));
        assert_eq!(rows[1].kind, LayoutKind::LeftRight(vec![pane(2, 29, 19, 61, 21), pane(3, 29, 19, 91, 21)]));
        assert_eq!(
            layout.panes(),
            [
                PaneGeometry { pane: PaneId(0), width: 60, height: 40, x: 0, y: 0 },
                PaneGeometry { pane: PaneId(1), width: 59, height: 20, x: 61, y: 0 },
                PaneGeometry { pane: PaneId(2), width: 29, height: 19, x: 61, y: 21 },
                PaneGeometry { pane: PaneId(3), width: 29, height: 19, x: 91, y: 21 },
            ]
        );
    }

    #[test]
    fn written_back_exactly_as_tmux_wrote_it() {
        for text in [ONE_PANE, TWO_SIDE_BY_SIDE, TWO_AFTER_RESIZE, ZOOMED, NESTED] {
            assert_eq!(Layout::parse(text).unwrap().to_string(), text);
        }
    }

    #[test]
    fn the_checksum_is_tmuxs() {
        assert_eq!(Layout::checksum("100x30,0,0,0"), 0xa87d);
        assert_eq!(Layout::checksum("100x30,0,0{50x30,0,0,0,49x30,51,0,1}"), 0x6b8b);
        assert_eq!(Layout::checksum(""), 0);
    }

    #[test]
    fn a_damaged_layout_is_refused() {
        // One digit changed, checksum left alone.
        assert_eq!(
            Layout::parse("a87d,100x31,0,0,0"),
            Err(LayoutError::Checksum { stated: 0xa87d, computed: Layout::checksum("100x31,0,0,0") })
        );
        // Cut short on the way.
        assert!(matches!(Layout::parse("6b8b,100x30,0,0{50x30,0,0,0,49x30"), Err(LayoutError::Checksum { .. })));
        let message = Layout::parse("a87d,100x31,0,0,0").unwrap_err().to_string();
        assert!(message.contains("a87d"), "{message}");
    }

    /// `body` with the checksum tmux would put in front of it.
    fn summed(body: &str) -> String {
        format!("{:04x},{body}", Layout::checksum(body))
    }

    #[test]
    fn malformed_layouts_fail_with_a_position_instead_of_panicking() {
        for text in ["", "a87d", "zzzz,1x1,0,0,0", "a87,100x30,0,0,0", "0a87d,100x30,0,0,0"] {
            assert!(matches!(Layout::parse(text), Err(LayoutError::Syntax { .. })), "{text:?}");
        }
        for body in [
            "",
            "100",
            "100x",
            "100x30",
            "100x30,0",
            "100x30,0,0",
            "100x30,0,0,",
            "100x30,0,0,x",
            "100x30,0,0,0,",
            "100x30,0,0,0 ",
            "100x30,0,0{",
            "100x30,0,0{}",
            "100x30,0,0{50x30,0,0,0",
            "100x30,0,0{50x30,0,0,0]",
            "100x30,0,0{50x30,0,0,0,}",
            "100x30,0,0[50x30,0,0,0}",
            "99999999999x30,0,0,0",
            "-1x30,0,0,0",
        ] {
            assert!(matches!(Layout::parse(&summed(body)), Err(LayoutError::Syntax { .. })), "{body:?}");
        }
        assert_eq!(Layout::parse(&summed("100x30,0,0,0,")), Err(LayoutError::Syntax { at: 17 }));
    }

    #[test]
    fn absurd_nesting_is_refused_rather_than_followed() {
        let deep = format!("{}1x1,0,0,0{}", "1x1,0,0{".repeat(100_000), "}".repeat(100_000));
        assert!(matches!(Layout::parse(&summed(&deep)), Err(LayoutError::Syntax { .. })));
    }
}
