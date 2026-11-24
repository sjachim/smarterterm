//! What `stmd` prints, as a terminal understands it.
//!
//! The other tests compare bytes. These feed the bytes to smarterterm's own emulator, without a
//! window, and look at the screen: which text stands in which row, which cells are bold or
//! linked, which cells a formula covers. That is the closest a test gets to seeing the output.

use std::io::Write;
use std::process::{Command, Stdio};

use st_core::{Emulator, GridSize, Rgb};

const COLUMNS: usize = 60;
const ROWS: usize = 70;

/// Run `stmd` on a document, at the width of the test's screen.
fn stmd(args: &[&str], document: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_stmd"))
        .args(["--width", &COLUMNS.to_string()])
        .args(args)
        .env_remove("NO_COLOR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(document.as_bytes()).unwrap();
    let run = child.wait_with_output().unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    String::from_utf8(run.stdout).unwrap()
}

/// As for a terminal: colours, and formulas as images in cells of 9 x 18 pixels.
fn styled(document: &str) -> String {
    stmd(&["--color=always", "--images=always", "--cell-size", "9x18"], document)
}

/// A screen of `rows` rows that has been sent `output`.
fn screen_of(rows: usize, output: &str) -> Emulator {
    let size = GridSize { rows, cols: COLUMNS, cell_width_px: 9, cell_height_px: 18 };
    let mut emulator = Emulator::new(size, Box::new(std::io::sink()));
    // Between a program and its terminal the kernel turns a line feed into carriage return
    // and line feed; here nothing is in between.
    emulator.feed(output.replace('\n', "\r\n").as_bytes());
    emulator
}

fn screen(output: &str) -> Emulator {
    screen_of(ROWS, output)
}

/// The row that starts with this text.
fn row_starting(emulator: &Emulator, start: &str) -> usize {
    (0..ROWS)
        .find(|y| emulator.row_text(*y).starts_with(start))
        .unwrap_or_else(|| panic!("no row starts with {start:?}"))
}

/// The columns of a row that are covered by an image.
fn image_columns(emulator: &Emulator, y: usize) -> Vec<usize> {
    (0..COLUMNS).filter(|x| emulator.cell(*x, y).is_some_and(|cell| cell.images > 0)).collect()
}

const DOCUMENT: &str = "\
# The title of the document

A paragraph with *emphasis*, **strong text** and ***both at once*** that is long enough to be
wrapped, and then goes on for a little longer.

## Lists and quotes

- first item
- second item, with text that goes on for long enough to need a second line
  1. nested one
  2. nested two

> A quotation that also has to be wrapped because it is longer than a line.

- [x] done
- [ ] still to do

| Name | 値 | Note |
|:-----|---:|:----:|
| 日本語 | 12 | wide characters |
| b | 3 | a cell whose text is too long for the table to stay on one line each |

---

#### The end
";

#[test]
fn styled_text_stands_on_the_screen_where_the_plain_text_says() {
    let plain = stmd(&[], DOCUMENT);
    assert!(!plain.contains('\x1b'));
    let emulator = screen(&styled(DOCUMENT));
    // Row for row the same text: the escape sequences moved nothing, no line was wider than
    // the screen, and the emulator counts wide characters as the layout did.
    let lines: Vec<&str> = plain.lines().collect();
    assert!(lines.len() > 30 && lines.len() < ROWS, "{} lines", lines.len());
    for (y, line) in lines.iter().enumerate() {
        assert_eq!(emulator.row_text(y), *line, "row {y}");
    }
    assert_eq!(emulator.row_text(lines.len()), "");
    assert_eq!((emulator.cursor().x, emulator.cursor().y), (0, lines.len()));
    // A few of them, to show what is meant.
    assert_eq!(emulator.row_text(0), "The title of the document");
    assert_eq!(emulator.row_text(1), "═════════════════════════");
    assert_eq!(
        emulator.row_text(row_starting(&emulator, "• second")),
        "• second item, with text that goes on for long enough to"
    );
    assert_eq!(emulator.row_text(row_starting(&emulator, "• second") + 1), "  need a second line");
    assert_eq!(emulator.row_text(row_starting(&emulator, "[ ]")), "[ ] still to do");
    // Three wide characters: 57 characters fill the 60 columns, and the borders stay in line.
    let wide = format!("│ 日本語 │ 12 │{}wide characters{}│", " ".repeat(14), " ".repeat(15));
    assert_eq!(emulator.row_text(row_starting(&emulator, "│ 日本語")), wide);
    assert_eq!(
        emulator.cell(2, row_starting(&emulator, "│ 日本語")).map(|cell| (cell.text, cell.width)),
        Some(("日".into(), 2))
    );
    assert_eq!(emulator.row_text(row_starting(&emulator, "┌")).chars().count(), COLUMNS);
    assert_eq!(emulator.row_text(row_starting(&emulator, "#### The end") - 2), "─".repeat(COLUMNS));
}

#[test]
fn attributes_colours_and_hyperlinks_arrive_in_the_cells() {
    let document = "\
# The title

Plain *emphasis* **strong** ~~struck~~ [link to a site](https://example.com/page) end.

- first item

> A quotation

| Name |
|------|
| cell |

#### The end
";
    let emulator = screen(&styled(document));
    let frame = emulator.frame(0);
    // The cell that draws the first letter of `word` in the row that starts with `start`.
    let cell_of = |start: &str, word: &str| {
        let y = row_starting(&emulator, start);
        let text = emulator.row_text(y);
        let column =
            text[..text.find(word).unwrap_or_else(|| panic!("{word:?} is not in {text:?}"))].chars().count();
        let cell = frame.rows[y].cells.iter().find(|cell| cell.col == column).expect("a drawn cell").clone();
        (cell, emulator.cell(column, y).expect("a cell"))
    };

    // The heading: bold, in the colour of first-level headings.
    let (title, _) = cell_of("The title", "The");
    assert!(title.style.bold && !title.style.italic && !title.style.underline);
    assert_eq!(title.fg, Rgb(0x7d, 0xcf, 0xff));
    let (deep, _) = cell_of("#### The end", "The end");
    assert!(deep.style.bold);
    assert_eq!(deep.fg, Rgb(0x9c, 0xd0, 0x7a));

    // In the paragraph each word has its own attribute and the plain words have none.
    let (plain, _) = cell_of("Plain", "Plain");
    assert_eq!(plain.style, st_core::Style::default());
    assert_eq!(plain.fg, frame.default_fg);
    let (emphasis, _) = cell_of("Plain", "emphasis");
    assert!(emphasis.style.italic && !emphasis.style.bold);
    let (strong, _) = cell_of("Plain", "strong");
    assert!(strong.style.bold && !strong.style.italic);
    let (struck, _) = cell_of("Plain", "struck");
    assert!(struck.style.strikethrough);

    // The link: underlined, coloured, and every cell of its text carries the address, the
    // space inside it too; the cells around it carry none.
    let y = row_starting(&emulator, "Plain");
    let text = emulator.row_text(y);
    assert_eq!(text, "Plain emphasis strong struck link to a site end.");
    let start = text.find("link to a site").unwrap();
    for x in start..start + "link to a site".len() {
        assert_eq!(
            emulator.cell(x, y).unwrap().hyperlink.as_deref(),
            Some("https://example.com/page"),
            "column {x}"
        );
    }
    assert_eq!(emulator.cell(start - 1, y).unwrap().hyperlink, None);
    assert_eq!(emulator.cell(start + "link to a site".len() + 1, y).unwrap().hyperlink, None);
    let (link, _) = cell_of("Plain", "link");
    assert!(link.style.underline);
    assert_eq!(link.fg, Rgb(0x6c, 0xb6, 0xff));

    // Structure is muted: the bullet, the quote bar, the borders. The table header is bold.
    for (start, mark) in [("• first", "•"), ("│ A quotation", "│"), ("┌", "┌")] {
        assert_eq!(cell_of(start, mark).0.fg, Rgb(0x80, 0x88, 0x99), "{mark}");
    }
    assert!(cell_of("│ Name", "Name").0.style.bold);
    assert!(!cell_of("│ cell", "cell").0.style.bold);
    // Nothing is left switched on after the document.
    let mut emulator = emulator;
    emulator.feed(b"after");
    let last = emulator.cursor().y;
    let frame = emulator.frame(0);
    let cell = &frame.rows[last].cells[0];
    assert_eq!((cell.text.as_str(), cell.style, cell.fg), ("a", st_core::Style::default(), frame.default_fg));
    assert_eq!(emulator.cell(0, last).unwrap().hyperlink, None);
}

#[test]
fn inline_code_has_its_colours_in_the_cells() {
    let emulator = screen(&styled("Run `ls -l` now.\n\n```sh\nls -l\n```\n"));
    let frame = emulator.frame(0);
    assert_eq!(emulator.row_text(0), "Run ls -l now.");
    let cells = &frame.rows[0].cells;
    let code: Vec<_> = cells.iter().filter(|cell| cell.bg == Some(Rgb(0x2b, 0x2f, 0x3a))).collect();
    // Five cells of code, the space among them, on their background.
    assert_eq!(code.iter().map(|cell| cell.col).collect::<Vec<_>>(), [4, 5, 6, 7, 8]);
    assert!(code.iter().all(|cell| cell.fg == Rgb(0xe5, 0xb5, 0x6c)));
    // The block: its label, then the code four columns in, in the colour of code.
    assert_eq!((emulator.row_text(2), emulator.row_text(3)), ("  sh:".to_string(), "    ls -l".to_string()));
    assert_eq!(frame.rows[3].cells[0].col, 4);
    assert_eq!((frame.rows[3].cells[0].fg, frame.rows[3].cells[0].bg), (Rgb(0xe5, 0xb5, 0x6c), None));
}

#[test]
fn a_formula_covers_the_cells_it_was_counted_for_and_the_text_goes_on_after_it() {
    let emulator = screen(&styled("Since $E = mc^2$, done.\n\nNext paragraph.\n"));
    let covered = image_columns(&emulator, 0);
    // Right after "Since ", in one row, a handful of cells without a gap.
    assert!((5..=9).contains(&covered.len()), "{covered:?}");
    assert_eq!(covered, (6..6 + covered.len()).collect::<Vec<_>>());
    assert_eq!(emulator.row_text(0), format!("Since {}, done.", " ".repeat(covered.len())));
    assert!(image_columns(&emulator, 1).is_empty());
    assert_eq!(emulator.row_text(2), "Next paragraph.");
    // The picture is shown pixel for pixel: as many pixels as its cells have.
    let frame = emulator.frame(0);
    let [slice] = frame.rows[0].images.as_slice() else { panic!("one image in the row") };
    let pixels = slice.image.decode().expect("the PNG decodes");
    assert_eq!((pixels.width as usize, pixels.height), (covered.len() * 9, 18));
    assert_eq!((slice.left, slice.top, slice.right, slice.bottom), (0.0, 0.0, 1.0, 1.0));
}

#[test]
fn a_tall_formula_hangs_above_its_line_and_the_text_stays_in_one_row() {
    let emulator = screen(&styled("> So half is $\\frac{1}{2}$ of it,\n> as was said.\n"));
    // Two rows: the upper one has only the quote bar and the top of the picture.
    let covered = image_columns(&emulator, 0);
    assert!(!covered.is_empty() && covered[0] == 13, "{covered:?}");
    assert_eq!(image_columns(&emulator, 1), covered);
    assert_eq!(emulator.row_text(0), "│");
    assert_eq!(emulator.row_text(1), format!("│ So half is {} of it, as was said.", " ".repeat(covered.len())));
    assert_eq!(emulator.row_text(2), "");
    // One picture over both rows: the upper half above, the lower half below.
    let frame = emulator.frame(0);
    let (upper, lower) = (&frame.rows[0].images[0], &frame.rows[1].images[0]);
    assert_eq!(upper.image, lower.image);
    assert_eq!((upper.top, upper.bottom, lower.top, lower.bottom), (0.0, 0.5, 0.5, 1.0));
}

#[test]
fn a_formula_on_its_own_lines_and_one_in_a_table_keep_the_layout() {
    let document = "\
Before.

$$\\sum_{k=1}^{n} k^2 = \\frac{n(n+1)(2n+1)}{6}$$

After.

| n | half |
|---|------|
| 1 | $\\frac{1}{2}$ |
| 2 | one |
";
    let emulator = screen(&styled(document));
    assert_eq!((emulator.row_text(0), emulator.row_text(1)), ("Before.".to_string(), String::new()));
    // The formula: three rows or so, two columns in, the same columns in every row.
    let covered = image_columns(&emulator, 2);
    assert_eq!(covered[0], 2);
    let rows = (2..ROWS).take_while(|y| image_columns(&emulator, *y) == covered).count();
    assert!((2..=4).contains(&rows), "{rows} rows");
    assert_eq!(emulator.row_text(2 + rows), "");
    assert_eq!(emulator.row_text(3 + rows), "After.");

    // The table: borders in every row, also beside and above the picture.
    let top = row_starting(&emulator, "┌");
    let wide = image_columns(&emulator, top + 4).len();
    assert!(wide >= 1);
    let (bar, blank) = ("─".repeat(wide.max(4) + 2), " ".repeat(wide.max(4)));
    let expected = [
        format!("┌───┬{bar}┐"),
        format!("│ n │ half{} │", " ".repeat(wide.max(4) - 4)),
        format!("├───┼{bar}┤"),
        format!("│   │ {blank} │"),
        format!("│ 1 │ {blank} │"),
        format!("├───┼{bar}┤"),
        format!("│ 2 │ one{} │", " ".repeat(wide.max(4) - 3)),
        format!("└───┴{bar}┘"),
    ];
    for (offset, line) in expected.iter().enumerate() {
        assert_eq!(emulator.row_text(top + offset), *line, "row {offset} of the table");
    }
    assert_eq!(image_columns(&emulator, top + 3), image_columns(&emulator, top + 4));
    assert_eq!(image_columns(&emulator, top + 4)[0], 6);
}

#[test]
fn a_tall_formula_at_the_bottom_of_the_screen_scrolls_like_text() {
    // Five rows of screen and more lines than that: the last line has a two-row formula.
    let emulator = screen_of(5, &styled("one\n\ntwo\n\nthree\n\nfour $\\frac{1}{2}$ five\n\nsix\n"));
    let rows: Vec<String> = (0..5).map(|y| emulator.row_text(y)).collect();
    let covered = image_columns(&emulator, 1);
    assert!(!covered.is_empty() && covered[0] == 5, "{covered:?}");
    assert_eq!(rows, ["", format!("four {} five", " ".repeat(covered.len())).as_str(), "", "six", ""]);
    assert_eq!(image_columns(&emulator, 0), covered);
    assert!(image_columns(&emulator, 2).is_empty());
}

#[test]
fn hostile_text_changes_nothing_but_the_cells_it_is_shown_in() {
    let hostile =
        "Title \x1b]0;owned\x07 and \x1b[31mred\x1b[0m and \x1b[2J\x1b[H cleared \u{9b}1mbold.\n\nSecond line.\n";
    let emulator = screen(&styled(hostile));
    assert_eq!(emulator.title(), "");
    assert_eq!(
        emulator.row_text(0),
        "Title \u{fffd}]0;owned\u{fffd} and \u{fffd}[31mred\u{fffd}[0m and \u{fffd}[2J\u{fffd}[H cleared"
    );
    assert_eq!(emulator.row_text(1), "\u{fffd}1mbold.");
    assert_eq!(emulator.row_text(3), "Second line.");
    let frame = emulator.frame(0);
    assert!(
        frame.rows[..4]
            .iter()
            .flat_map(|row| &row.cells)
            .all(|cell| cell.fg == frame.default_fg && !cell.style.bold)
    );
}
