//! Search in the terminal's text, history included: what Ctrl+Shift+F runs.
//!
//! The buffer is searched one line at a time, where a line is what the program wrote up to a
//! line break: rows the terminal had to wrap are joined first, so a match can start on one row
//! and end on the next. A match never continues past a real line break.

use std::collections::VecDeque;
use std::fmt;
use std::ops::Range;

use regex::{Regex, RegexBuilder};
use wezterm_term::Line;

use crate::{Emulator, Point};

/// The most matches one search returns.
///
/// A query like `e` matches hundreds of thousands of times in a full history. Nobody steps
/// through that many, and keeping and highlighting them would only cost memory and time. When
/// there are more, the ones nearest the end of the buffer are returned: the latest output is
/// what a search in a terminal is usually after. A result of exactly this length therefore
/// means "this many or more".
pub const SEARCH_MATCH_LIMIT: usize = 10_000;

/// What to look for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    /// The text to find; with `regex` set, a pattern in the syntax of the `regex` crate.
    pub text: String,
    /// When false, letters match in either case (Unicode case folding, so `ż` finds `Ż`).
    pub case_sensitive: bool,
    /// Read `text` as a regular expression instead of literal text.
    pub regex: bool,
}

impl SearchQuery {
    /// Literal text in either case: what a search box starts with.
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into(), case_sensitive: false, regex: false }
    }

    fn compile(&self) -> Result<Regex, SearchError> {
        let literal;
        let pattern = if self.regex {
            self.text.as_str()
        } else {
            literal = regex::escape(&self.text);
            literal.as_str()
        };
        RegexBuilder::new(pattern).case_insensitive(!self.case_sensitive).build().map_err(SearchError::from)
    }
}

/// One place where the query was found: its first and last cell, both included.
///
/// A character two columns wide is named by the column where it starts, as everywhere in this
/// crate, so the two points can be used as a selection or passed to
/// [`Emulator::text_between`]. Rows count from the start of the session: a match stays where it
/// is while new output scrolls the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub start: Point,
    pub end: Point,
}

/// Why a search could not run: the regular expression is malformed or too large.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchError {
    message: String,
}

impl SearchError {
    /// One line fit for showing next to the search box, such as
    /// `invalid regular expression: unclosed group`.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl From<regex::Error> for SearchError {
    fn from(error: regex::Error) -> Self {
        let message = match &error {
            // The engine's report is several lines that point into the pattern with a caret; the
            // last one says what is wrong.
            regex::Error::Syntax(report) => {
                let reason = report.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("syntax error");
                let reason = reason.trim().trim_start_matches("error: ");
                format!("invalid regular expression: {reason}")
            }
            regex::Error::CompiledTooBig(_) => "regular expression is too large".to_string(),
            other => format!("invalid regular expression: {other}"),
        };
        Self { message }
    }
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SearchError {}

/// Where one row of the line being searched starts in [`LineText::text`].
struct RowStart {
    byte: usize,
    /// This row's entries in [`LineText::cells`]. Empty for a row of plain one-byte, one-column
    /// characters, where the column is simply the distance from `byte`.
    cells: Range<usize>,
}

/// The text of one line (its wrapped rows joined) and the way back from a position in that
/// text to a cell. The buffers are reused from line to line, so a search allocates nothing per
/// cell, and per row only for the few rows the engine keeps unpacked (those on screen).
#[derive(Default)]
struct LineText {
    text: String,
    rows: Vec<RowStart>,
    /// (byte offset within the row, column) of each cell, only for rows where the two differ:
    /// rows with wide characters, accents or anything else outside ASCII.
    cells: Vec<(u32, u32)>,
}

impl LineText {
    fn clear(&mut self) {
        self.text.clear();
        self.rows.clear();
        self.cells.clear();
    }

    /// Append a row; returns whether the terminal wrapped it, so the next row continues the line.
    fn push_row(&mut self, line: &Line) -> bool {
        let byte = self.text.len();
        let first_cell = self.cells.len();
        // `as_str` is the cells' text one after another, so an offset into it is an offset
        // into the cells.
        let text = line.as_str();
        // Walking the cells is the costly part of a search, so the common row is recognised
        // without it: when the text is ASCII and has as many bytes as the row has columns,
        // every cell is one byte in one column (an ASCII character is never wider or longer).
        let plain = text.is_ascii() && text.len() == line.len();
        debug_assert!(
            !plain || line.visible_cells().enumerate().all(|(i, c)| c.str().len() == 1 && c.cell_index() == i),
            "an ASCII row with one byte per column has a cell that is not one byte in one column: {text:?}"
        );
        self.text.push_str(&text);
        if !plain {
            let mut offset = 0;
            for cell in line.visible_cells() {
                self.cells.push((offset, cell.cell_index() as u32));
                offset += cell.str().len() as u32;
            }
        }
        self.rows.push(RowStart { byte, cells: first_cell..self.cells.len() });
        line.last_cell_was_wrapped()
    }

    /// The column of the cell that holds the byte at `byte`, and how many rows below the line's
    /// first row it is. A cluster of several code points is one cell, so any byte of it gives
    /// that cell.
    fn locate(&self, byte: usize) -> (usize, usize) {
        let below = self.rows.partition_point(|row| row.byte <= byte) - 1;
        let row = &self.rows[below];
        let offset = byte - row.byte;
        if row.cells.is_empty() {
            return (below, offset);
        }
        let cells = &self.cells[row.cells.clone()];
        let cell = cells.partition_point(|&(start, _)| start as usize <= offset) - 1;
        (below, cells[cell].1 as usize)
    }
}

impl Emulator {
    /// Find every place where `query` occurs in the buffer, history included, in the order the
    /// text appears (top to bottom, left to right).
    ///
    /// - A match may run over rows the terminal wrapped, but not over a real line break. In a
    ///   regular expression `^` and `$` are the start and end of such a line, and blanks after
    ///   the last character of a line are not part of it.
    /// - Matches do not overlap, and a regular expression that matches nothing (`x*` where
    ///   there is no `x`) finds nothing there.
    /// - At most [`SEARCH_MATCH_LIMIT`] matches come back: the last ones in the buffer.
    /// - An empty query finds nothing.
    /// - While a full-screen program shows its own screen, that screen is what is searched.
    ///
    /// The only error is a regular expression that does not compile. Matching takes time
    /// proportional to the size of the buffer whatever the pattern is.
    pub fn search(&self, query: &SearchQuery) -> Result<Vec<Match>, SearchError> {
        if query.text.is_empty() {
            return Ok(Vec::new());
        }
        let regex = query.compile()?;
        let screen = self.term.screen();
        let top = screen.phys_to_stable_row_index(0) as i64;

        let mut found: VecDeque<Match> = VecDeque::new();
        let mut line = LineText::default();
        // Session-wide row where the line being collected starts.
        let mut line_row = top;
        let mut search_line = |line: &LineText, line_row: i64| {
            for hit in regex.find_iter(line.text.trim_end()) {
                if hit.is_empty() {
                    continue;
                }
                let (start_below, start_col) = line.locate(hit.start());
                let (end_below, end_col) = line.locate(hit.end() - 1);
                if found.len() == SEARCH_MATCH_LIMIT {
                    found.pop_front();
                }
                found.push_back(Match {
                    start: Point { row: line_row + start_below as i64, col: start_col },
                    end: Point { row: line_row + end_below as i64, col: end_col },
                });
            }
        };
        screen.for_each_phys_line(|index, row| {
            if line.rows.is_empty() {
                line_row = top + index as i64;
            }
            if !line.push_row(row) {
                search_line(&line, line_row);
                line.clear();
            }
        });
        // The last row can claim to be wrapped with nothing after it yet.
        search_line(&line, line_row);
        Ok(found.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GridSize, Options};

    fn emu(rows: usize, cols: usize) -> Emulator {
        Emulator::new(GridSize::new(rows, cols), Box::new(std::io::sink()))
    }

    fn plain(text: &str) -> SearchQuery {
        SearchQuery { text: text.into(), case_sensitive: true, regex: false }
    }

    fn regex(text: &str) -> SearchQuery {
        SearchQuery { text: text.into(), case_sensitive: true, regex: true }
    }

    fn at(row: i64, first_col: usize, last_col: usize) -> Match {
        Match { start: Point { row, col: first_col }, end: Point { row, col: last_col } }
    }

    /// The matched texts, read back from the buffer through the points of each match.
    fn texts(e: &Emulator, query: &SearchQuery) -> Vec<String> {
        e.search(query).unwrap().iter().map(|m| e.text_between(m.start, m.end)).collect()
    }

    #[test]
    fn plain_text_is_found_in_buffer_order() {
        let mut e = emu(24, 80);
        e.feed(b"error: one\r\nok\r\nan error and another error\r\n");
        let found = e.search(&plain("error")).unwrap();
        assert_eq!(found, [at(0, 0, 4), at(2, 3, 7), at(2, 21, 25)]);
        assert!(e.search(&plain("Error")).unwrap().is_empty(), "case matters when asked");
    }

    #[test]
    fn plain_text_is_not_read_as_a_pattern() {
        let mut e = emu(24, 80);
        e.feed(b"a.c abc a+c (x) [y] \\d $1\r\n");
        assert_eq!(e.search(&plain("a.c")).unwrap(), [at(0, 0, 2)]);
        assert_eq!(texts(&e, &plain("(x) [y] \\d $1")), ["(x) [y] \\d $1"]);
    }

    #[test]
    fn case_can_be_ignored() {
        let mut e = emu(24, 80);
        e.feed("Error ERROR error\r\nZa\u{17c}\u{f3}\u{142}\u{107} G\u{118}\u{15a}L\u{104}\r\n".as_bytes());
        assert_eq!(e.search(&SearchQuery::new("error")).unwrap(), [at(0, 0, 4), at(0, 6, 10), at(0, 12, 16)]);
        // Folding is not limited to ASCII.
        assert_eq!(texts(&e, &SearchQuery::new("g\u{119}\u{15b}l\u{105}")), ["G\u{118}\u{15a}L\u{104}"]);
        let insensitive_pattern = SearchQuery { text: "e(r+)or".into(), case_sensitive: false, regex: true };
        assert_eq!(e.search(&insensitive_pattern).unwrap().len(), 3);
    }

    #[test]
    fn regular_expressions() {
        let mut e = emu(24, 80);
        e.feed(b"src/main.rs:42:7 warning\r\nsrc/lib.rs:1280:1 error\r\n   indented\r\n");
        assert_eq!(texts(&e, &regex(r"\w+\.rs:\d+")), ["main.rs:42", "lib.rs:1280"]);
        assert_eq!(e.search(&regex(r"\d+")).unwrap()[2], at(1, 11, 14));
        // ^ and $ are the ends of a line; the blanks the terminal keeps after it do not count.
        assert_eq!(texts(&e, &regex(r"^src\S+")), ["src/main.rs:42:7", "src/lib.rs:1280:1"]);
        assert_eq!(texts(&e, &regex(r"(warning|error)$")), ["warning", "error"]);
        assert_eq!(e.search(&regex(r"^\s+")).unwrap(), [at(2, 0, 2)]);
    }

    #[test]
    fn a_pattern_that_can_match_nothing_finds_only_real_text() {
        let mut e = emu(24, 80);
        e.feed(b"axxb\r\n\r\nb\r\n");
        assert_eq!(e.search(&regex("x*")).unwrap(), [at(0, 1, 2)]);
    }

    #[test]
    fn a_match_can_span_a_wrapped_line() {
        let mut e = emu(5, 10);
        e.feed(b"0123456789abcdefghijKLM\r\nnext");
        let found = e.search(&plain("89ab")).unwrap();
        assert_eq!(found, [Match { start: Point { row: 0, col: 8 }, end: Point { row: 1, col: 1 } }]);
        assert_eq!(e.text_between(found[0].start, found[0].end), "89ab");
        // Over more than one wrap, and ending exactly at the edge.
        let found = e.search(&regex("9a.*jK")).unwrap();
        assert_eq!(found, [Match { start: Point { row: 0, col: 9 }, end: Point { row: 2, col: 0 } }]);
        assert_eq!(e.search(&plain("abcdefghij")).unwrap(), [at(1, 0, 9)]);
    }

    #[test]
    fn a_match_does_not_cross_a_line_break() {
        let mut e = emu(5, 10);
        e.feed(b"abc\r\ndef\r\n0123456789\r\nxyz");
        assert!(e.search(&plain("abcdef")).unwrap().is_empty());
        assert!(e.search(&regex(r"abc\s*def")).unwrap().is_empty());
        // A row that is full but ended with a line break is not joined to the next one.
        assert!(e.search(&plain("9x")).unwrap().is_empty());
        assert_eq!(e.search(&regex("9$")).unwrap(), [at(2, 9, 9)]);
    }

    #[test]
    fn history_is_searched_and_rows_count_from_the_session_start() {
        let mut e = emu(24, 80);
        for i in 1..=100 {
            e.feed(format!("line {i}\r\n").as_bytes());
        }
        assert_eq!(e.frame(0).top_row, 77, "most of the output has scrolled away");
        // "line 7" itself, then "line 70" to "line 79".
        let mut expected = vec![at(6, 0, 5)];
        expected.extend((69..=78).map(|row| at(row, 0, 5)));
        assert_eq!(e.search(&plain("line 7")).unwrap(), expected);
        assert_eq!(e.search(&regex(r"line 7\b")).unwrap(), [at(6, 0, 5)]);
        assert_eq!(e.search(&regex("line 100$")).unwrap(), [at(99, 0, 7)]);
    }

    #[test]
    fn matches_stay_put_while_output_scrolls() {
        let mut e = emu(24, 80);
        e.feed(b"needle\r\n");
        let before = e.search(&plain("needle")).unwrap();
        for i in 0..200 {
            e.feed(format!("hay {i}\r\n").as_bytes());
        }
        assert_eq!(e.search(&plain("needle")).unwrap(), before);
        assert_eq!(e.text_between(before[0].start, before[0].end), "needle");
    }

    #[test]
    fn rows_dropped_from_a_full_history_are_not_found_and_do_not_shift_the_rest() {
        let options = Options { scrollback: 5, ..Options::default() };
        let mut e = Emulator::with_options(GridSize::new(3, 20), Box::new(std::io::sink()), options);
        for i in 0..20 {
            e.feed(format!("row {i}\r\n").as_bytes());
        }
        // Eight rows are kept: five of history and the screen. "row 3" is long gone.
        assert!(e.search(&regex(r"row 3$")).unwrap().is_empty());
        assert_eq!(e.search(&regex(r"row 19$")).unwrap(), [at(19, 0, 5)]);
        assert_eq!(e.search(&plain("row")).unwrap().first(), Some(&at(13, 0, 2)));
    }

    #[test]
    fn wide_characters_are_named_by_the_column_where_they_start() {
        let mut e = emu(24, 80);
        // Columns: 日 0-1, 本 2-3, 語 4-5, blank 6, x 7.
        e.feed("日本語 x\r\n".as_bytes());
        assert_eq!(e.search(&plain("本語")).unwrap(), [at(0, 2, 4)]);
        assert_eq!(e.search(&plain("x")).unwrap(), [at(0, 7, 7)]);
        assert_eq!(texts(&e, &regex("本.+x")), ["本語 x"]);
    }

    #[test]
    fn wide_characters_wrapped_to_the_next_row_keep_their_columns() {
        let mut e = emu(5, 10);
        // Five wide characters fill the row; the sixth and "ab" continue on the next one.
        e.feed("一二三四五六ab".as_bytes());
        let found = e.search(&plain("五六a")).unwrap();
        assert_eq!(found, [Match { start: Point { row: 0, col: 8 }, end: Point { row: 1, col: 2 } }]);
        assert_eq!(e.search(&plain("b")).unwrap(), [at(1, 3, 3)]);
    }

    #[test]
    fn combining_characters_and_emoji_clusters_are_one_cell() {
        let mut e = emu(24, 80);
        let family = "👨\u{200d}👩\u{200d}👧";
        // Columns: e+acute 0, x 1, the family 2-3, | 4.
        e.feed(format!("e\u{301}x{family}|\r\n").as_bytes());
        assert_eq!(e.search(&plain("e\u{301}x")).unwrap(), [at(0, 0, 1)]);
        assert_eq!(e.search(&plain("|")).unwrap(), [at(0, 4, 4)]);
        assert_eq!(e.search(&plain(family)).unwrap(), [at(0, 2, 2)]);
        // A match on part of a cluster selects the whole cell it is in.
        assert_eq!(e.search(&plain("👩")).unwrap(), [at(0, 2, 2)]);
        assert_eq!(e.search(&regex("[a-z]")).unwrap(), [at(0, 0, 0), at(0, 1, 1)]);
    }

    #[test]
    fn an_invalid_regular_expression_is_an_error_with_a_one_line_message() {
        let e = emu(24, 80);
        let error = e.search(&regex("(unclosed")).unwrap_err();
        assert_eq!(error.message(), "invalid regular expression: unclosed group");
        assert_eq!(error.to_string(), error.message());
        for bad in ["[a-", "a{2,1}", "*", r"\p{NoSuchClass}", "(?P<n>a)(?P<n>b)"] {
            let message = e.search(&regex(bad)).unwrap_err().to_string();
            assert!(message.starts_with("invalid regular expression: ") && !message.contains('\n'), "{message:?}");
        }
        // The same text is fine when it is not meant as a pattern.
        assert!(e.search(&plain("(unclosed")).unwrap().is_empty());
    }

    #[test]
    fn a_huge_regular_expression_is_refused() {
        let e = emu(24, 80);
        let error = e.search(&regex(r"\w{1000}{1000}")).unwrap_err();
        assert_eq!(error.message(), "regular expression is too large");
    }

    #[test]
    fn an_empty_query_finds_nothing() {
        let mut e = emu(24, 80);
        e.feed(b"some text\r\n");
        assert_eq!(e.search(&plain("")).unwrap(), []);
        assert_eq!(e.search(&regex("")).unwrap(), []);
        assert_eq!(e.search(&SearchQuery::new("")).unwrap(), []);
    }

    #[test]
    fn an_empty_buffer_has_no_matches() {
        let e = emu(24, 80);
        assert_eq!(e.search(&plain("x")).unwrap(), []);
        assert_eq!(e.search(&regex(".")).unwrap(), []);
    }

    #[test]
    fn the_number_of_matches_is_capped_keeping_the_latest() {
        let mut e = emu(24, 80);
        let row = "a".repeat(80);
        for _ in 0..150 {
            e.feed(format!("{row}\r\n").as_bytes());
        }
        // 12,000 cells match; the first 2,000 (25 rows) are left out.
        let found = e.search(&plain("a")).unwrap();
        assert_eq!(found.len(), SEARCH_MATCH_LIMIT);
        assert_eq!(found.first(), Some(&at(25, 0, 0)));
        assert_eq!(found.last(), Some(&at(149, 79, 79)));
        assert!(found.windows(2).all(|pair| pair[0].start < pair[1].start), "still in buffer order");
    }

    #[test]
    fn the_alternate_screen_is_searched_while_it_is_shown() {
        let mut e = emu(24, 80);
        e.feed(b"shell text\r\n\x1b[?1049h\x1b[Hpager text");
        assert_eq!(e.search(&plain("pager")).unwrap(), [at(0, 0, 4)]);
        assert!(e.search(&plain("shell")).unwrap().is_empty());
        e.feed(b"\x1b[?1049l");
        assert_eq!(e.search(&plain("shell")).unwrap(), [at(0, 0, 4)]);
    }
}
