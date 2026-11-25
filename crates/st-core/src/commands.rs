//! Prompts and commands, read from the shell-integration marks (OSC 133): what "jump to the
//! previous prompt", "select this command's output" and `capture-pane --last-prompt` need.
//!
//! The shell marks where a prompt starts, where typing starts and where a command's output
//! starts. The engine keeps the marks as the kind of every cell written after them (prompt,
//! input or output) and reports runs of cells of one kind as zones. Here the zones are grouped
//! into command blocks. Nothing is stored: every call reads the buffer as it is now.

use wezterm_term::SemanticType;

use crate::{Emulator, Point};

/// One command with its prompt: the prompt, the command line typed at it and what the command
/// printed, down to the row above the next prompt.
///
/// Blocks are worked out from the kind of each cell in the buffer (prompt, typed text or
/// output), which is what the shell's marks leave behind. What follows from that:
///
/// - **History.** A block exists while the row its prompt starts on is in the buffer. Output
///   left at the top of the history after its prompt has scrolled out belongs to no block, and
///   neither does text printed before the first prompt.
/// - **No marks.** A shell without integration gives no prompts and no blocks.
/// - **A prompt of several rows** is one prompt; the row reported is its first.
/// - **Enter on an empty line** leaves nothing between one prompt and the next, so a run of
///   such prompts cannot be told from one prompt of several rows and counts as one, starting at
///   the first of them.
/// - **A line given up with Ctrl+C** looks like a command that printed nothing: the marks that
///   would tell them apart leave no trace in the cells.
/// - **Typed text with no prompt before it** starts a block too. bash redraws the prompt after
///   Ctrl+L without marking it, so the redrawn prompt arrives as typed text; the command line
///   of such a block starts with the prompt's text.
/// - **A shell that does not mark where typing starts** gives blocks whose command line is
///   empty: the typed text cannot be told from the prompt.
/// - **A full-screen program** has its own screen with no prompts on it. While it is shown
///   there are no blocks; they are back when it exits.
/// - **Exit codes** are not in the cells. The terminal remembers the row in which each end of a
///   command was reported (the mark `D`) and gives the code to the block above that row. They
///   are forgotten when the width changes, because rows then hold other text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandBlock {
    /// Row where the prompt starts: the first row of the block.
    pub prompt_row: i64,
    /// Last row of the block: the row above the next prompt, or, when no prompt has followed
    /// yet, the last row the block has text on.
    pub last_row: i64,
    /// The command line as typed, without the prompt. A command typed over several lines has a
    /// line break between them, and the shell's continuation prompt (`> `) where it showed one.
    pub command: String,
    /// What the command printed. Rows the terminal wrapped are joined, blanks after the last
    /// character of a line and blank lines at the end are left out. Empty if it printed
    /// nothing.
    pub output: String,
    /// First and last cell of the output, for selecting it; `None` if the command printed
    /// nothing. The first cell is where the output starts, the last is its last character.
    pub output_span: Option<(Point, Point)>,
    /// Whether a later prompt has started, which means the command has ended. The newest block
    /// is never completed: it is the prompt being typed at, or a command still running.
    pub completed: bool,
    /// The exit code the shell reported for the command, when it reported one and the terminal
    /// still knows it. `None` until the next prompt has started.
    pub exit_code: Option<i32>,
}

/// A command that failed, by the rows of its block: see [`Emulator::failed_commands`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailedCommand {
    /// The row its prompt starts in.
    pub first_row: i64,
    /// The row above the next prompt.
    pub last_row: i64,
    /// What the shell reported; never 0.
    pub exit_code: i32,
}

/// A block as the zones give it, before any text is read.
struct RawBlock {
    prompt_row: i64,
    /// Where the command line ends: the last cell of the prompt or of what was typed after it.
    head_end: Point,
    input: Option<(Point, Point)>,
    output: Option<(Point, Point)>,
}

impl Emulator {
    /// Group the engine's zones into blocks, oldest first. [`CommandBlock`] describes the rules.
    fn raw_blocks(&mut self) -> Vec<RawBlock> {
        let mut blocks: Vec<RawBlock> = Vec::new();
        for zone in self.term.get_semantic_zones().unwrap_or_default() {
            let start = Point { row: zone.start_y as i64, col: zone.start_x };
            let end = Point { row: zone.end_y as i64, col: zone.end_x };
            match (zone.semantic_type, blocks.last_mut()) {
                // More prompt in the row where the command line is, such as a right-hand
                // prompt. Blank cells between the two parts were not output.
                (SemanticType::Prompt, Some(block)) if start.row == block.head_end.row => {
                    block.head_end = end;
                    block.output = None;
                }
                (SemanticType::Prompt, _) => {
                    blocks.push(RawBlock { prompt_row: start.row, head_end: end, input: None, output: None });
                }
                // Typed text belongs to the block as long as nothing was printed below its
                // command line. Cells an erase left in that row do not count as printed.
                (SemanticType::Input, Some(block))
                    if block.output.is_none_or(|(_, printed)| printed.row == block.head_end.row) =>
                {
                    block.input = Some((block.input.map_or(start, |(first, _)| first), end));
                    block.head_end = end;
                    block.output = None;
                }
                // Typed text with no prompt of its own: a prompt redrawn without its mark.
                (SemanticType::Input, _) => {
                    let input = Some((start, end));
                    blocks.push(RawBlock { prompt_row: start.row, head_end: end, input, output: None });
                }
                (SemanticType::Output, Some(block)) => {
                    block.output = Some((block.output.map_or(start, |(first, _)| first), end));
                }
                // Output above the first block: its prompt is no longer in the buffer, or it
                // was printed before the first prompt.
                (SemanticType::Output, None) => {}
            }
        }
        blocks
    }

    /// The text from `start` to `end`, both included, and its last cell that is not blank.
    /// Wrapped rows are joined; blanks after the last character of a line and everything after
    /// the last character of all are left out. `None` if there is nothing but blanks.
    fn inked_text(&self, start: Point, end: Point) -> Option<(String, Point)> {
        let screen = self.term.screen();
        let first = screen.stable_row_to_phys(start.row as isize)?;
        let last = screen.stable_row_to_phys(end.row as isize)?;
        let mut text = String::new();
        // Length of `text` after the last cell that was not blank, and that cell.
        let mut inked: Option<(usize, Point)> = None;
        // Where the line being read starts in `text`.
        let mut line_start = 0;
        screen.for_each_phys_line(|index, line| {
            if index < first || index > last {
                return;
            }
            let row = start.row + (index - first) as i64;
            let from = if index == first { start.col } else { 0 };
            let to = if index == last { end.col } else { usize::MAX };
            let mut wrapped = false;
            for cell in line.visible_cells() {
                wrapped = cell.attrs().wrapped();
                let col = cell.cell_index();
                if col < from || col > to {
                    continue;
                }
                text.push_str(cell.str());
                if !cell.str().trim().is_empty() {
                    inked = Some((text.len(), Point { row, col }));
                }
            }
            if !wrapped {
                text.truncate(inked.map_or(0, |(len, _)| len).max(line_start));
                text.push('\n');
                line_start = text.len();
            }
        });
        let (len, last_cell) = inked?;
        text.truncate(len);
        Some((text, last_cell))
    }

    /// Read the text of block `index` and work out where it ends.
    fn command_block(&self, blocks: &[RawBlock], index: usize) -> CommandBlock {
        let block = &blocks[index];
        let command = block
            .input
            .and_then(|(first, last)| self.inked_text(first, last))
            .map(|(text, _)| text.trim().to_string())
            .unwrap_or_default();

        let output = block.output.and_then(|(mut first, last)| {
            // Blank cells the output zone has in the command line's own row are what an erase
            // left there (a prompt with a background colour does that), not something printed.
            if first.row == block.head_end.row {
                let row_end = if last.row == first.row { last.col } else { usize::MAX };
                if self.inked_text(first, Point { row: first.row, col: row_end }).is_none() {
                    if last.row == first.row {
                        return None;
                    }
                    first = Point { row: first.row + 1, col: 0 };
                }
            }
            let (text, last_inked) = self.inked_text(first, last)?;
            Some((text, (first, last_inked)))
        });
        let (output, output_span) = match output {
            Some((text, span)) => (text, Some(span)),
            None => (String::new(), None),
        };

        let next_prompt = blocks.get(index + 1).map(|next| next.prompt_row);
        let last_row = match next_prompt {
            Some(next) => (next - 1).max(block.prompt_row),
            None => output_span.map_or(block.head_end.row, |(_, last)| last.row.max(block.head_end.row)),
        };
        let exit_code = self.exit_code(blocks, index);
        CommandBlock {
            prompt_row: block.prompt_row,
            last_row,
            command,
            output,
            output_span,
            completed: next_prompt.is_some(),
            exit_code,
        }
    }

    /// The exit code of block `index`, if the shell reported one and a later prompt has started.
    fn exit_code(&self, blocks: &[RawBlock], index: usize) -> Option<i32> {
        let prompt_row = blocks[index].prompt_row;
        let next = blocks.get(index + 1)?.prompt_row;
        // The end is reported below the block's first row and no lower than the next prompt;
        // the lowest such report is the command's (higher ones can be left from a screen that
        // was cleared without the shell saying so).
        let below = self.command_ends.partition_point(|(row, _)| *row <= next);
        self.command_ends[..below].last().filter(|(row, _)| *row > prompt_row).map(|(_, code)| *code)
    }

    /// The commands that ended with a non-zero exit code, oldest first: what the view marks
    /// beside them. Cheaper than reading every [`CommandBlock`], since no text is read.
    pub fn failed_commands(&mut self) -> Vec<FailedCommand> {
        let blocks = self.raw_blocks();
        (0..blocks.len().saturating_sub(1))
            .filter_map(|index| {
                let exit_code = self.exit_code(&blocks, index).filter(|code| *code != 0)?;
                let first_row = blocks[index].prompt_row;
                Some(FailedCommand { first_row, last_row: (blocks[index + 1].prompt_row - 1).max(first_row), exit_code })
            })
            .collect()
    }

    /// The rows where prompts start, oldest first, counted from the start of the session like
    /// [`Point::row`]: where "jump to the previous or next prompt" stops. Empty when the shell
    /// sends no marks. [`CommandBlock`] says what counts as one prompt.
    pub fn prompts(&mut self) -> Vec<i64> {
        self.raw_blocks().iter().map(|block| block.prompt_row).collect()
    }

    /// The most recent command that has ended, which is known by a later prompt having
    /// started: what `capture-pane --last-prompt` returns. A command still running is not it,
    /// nor is the prompt being typed at.
    ///
    /// `None` when there is no such command in the buffer: no marks, nothing run yet, or its
    /// prompt has scrolled out of the history (as after output longer than the history; a
    /// caller that wants text anyway can fall back to [`Emulator::tail_text`]).
    pub fn last_command(&mut self) -> Option<CommandBlock> {
        let blocks = self.raw_blocks();
        // The newest block is the one not completed. A block with neither a command line nor
        // output is a prompt nothing was run at.
        (0..blocks.len().saturating_sub(1))
            .rev()
            .map(|index| self.command_block(&blocks, index))
            .find(|block| !block.command.is_empty() || !block.output.is_empty())
    }

    /// The nearest command that printed something, seen from row `row`: going back, the newest
    /// one whose output starts above that row; going forward, the oldest whose output starts
    /// below it. For "select the previous (next) command's output".
    pub fn output_from(&mut self, row: i64, forward: bool) -> Option<CommandBlock> {
        let blocks = self.raw_blocks();
        let wanted = |index: &usize| blocks[*index].output.is_some_and(|(first, _)| if forward { first.row > row } else { first.row < row });
        let found = |index: usize| {
            let block = self.command_block(&blocks, index);
            // What the zones call output may turn out to be blank, or start a row lower.
            block.output_span.is_some_and(|(first, _)| if forward { first.row > row } else { first.row < row }).then_some(block)
        };
        if forward { (0..blocks.len()).filter(wanted).find_map(found) } else { (0..blocks.len()).rev().filter(wanted).find_map(found) }
    }

    /// The block that row `row` belongs to, from its prompt down to the row above the next
    /// prompt: for "select this command's output" at the pointer. `None` for a row outside
    /// every block: above the first prompt in the buffer, or below the text of the newest one.
    pub fn command_at(&mut self, row: i64) -> Option<CommandBlock> {
        let blocks = self.raw_blocks();
        let index = blocks.partition_point(|block| block.prompt_row <= row).checked_sub(1)?;
        let block = self.command_block(&blocks, index);
        (row <= block.last_row).then_some(block)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GridSize, Options};

    // The sequences below are what bash 5.2 sends with smarterterm's integration script
    // (crates/st-app/shell-integration/bash.sh), captured from a real interactive bash in a
    // pty. Around every prompt it also switches bracketed paste on and off (CSI ? 2004).

    /// Before each prompt: the working directory, then the prompt-start mark. After the
    /// prompt's own text ("$ " here), from the end of PS1: the input-start mark.
    const PROMPT: &str = "\x1b]7;file://box/home/user\x07\x1b]133;A\x07\x1b[?2004h$ \x1b]133;B\x07";

    /// After Enter: the line ends, bracketed paste goes off, and PS0 marks the output start.
    const ENTER: &str = "\r\n\x1b[?2004l\r\x1b]133;C\x07";

    fn emu(rows: usize, cols: usize) -> Emulator {
        Emulator::new(GridSize::new(rows, cols), Box::new(std::io::sink()))
    }

    /// A terminal showing bash's first prompt.
    fn shell(rows: usize, cols: usize) -> Emulator {
        let mut e = emu(rows, cols);
        e.feed(PROMPT.as_bytes());
        e
    }

    /// Type a command at the prompt and let it print `output`, without ending it.
    fn start(e: &mut Emulator, command: &str, output: &str) {
        e.feed(format!("{command}{ENTER}{output}").as_bytes());
    }

    /// The command ends with `status` and bash shows the next prompt.
    fn finish(e: &mut Emulator, status: u8) {
        e.feed(format!("\x1b]133;D;{status}\x07{PROMPT}").as_bytes());
    }

    fn run(e: &mut Emulator, command: &str, output: &str, status: u8) {
        start(e, command, output);
        finish(e, status);
    }

    fn p(row: i64, col: usize) -> Point {
        Point { row, col }
    }

    #[test]
    fn prompts_and_blocks_of_a_shell_session() {
        let mut e = emu(24, 80);
        e.feed(b"Welcome to box\r\n\r\n");
        e.feed(PROMPT.as_bytes());
        run(&mut e, "echo hello", "hello\r\n", 0);
        run(&mut e, "ls /nope", "ls: cannot access '/nope': No such file or directory\r\n", 2);

        assert_eq!(e.prompts(), [2, 4, 6]);
        let ls = CommandBlock {
            prompt_row: 4,
            last_row: 5,
            command: "ls /nope".into(),
            output: "ls: cannot access '/nope': No such file or directory".into(),
            output_span: Some((p(5, 0), p(5, 51))),
            completed: true,
            exit_code: Some(2),
        };
        assert_eq!(e.last_command(), Some(ls.clone()));
        assert_eq!(e.command_at(4), Some(ls.clone()), "the prompt row is part of the block");
        assert_eq!(e.command_at(5), Some(ls));

        let echo = e.command_at(3).unwrap();
        assert_eq!((echo.prompt_row, echo.last_row), (2, 3));
        assert_eq!((echo.command.as_str(), echo.output.as_str()), ("echo hello", "hello"));

        assert_eq!(e.command_at(0), None, "text before the first prompt is no command's");
        let waiting = e.command_at(6).unwrap();
        assert_eq!(waiting, CommandBlock {
            prompt_row: 6,
            last_row: 6,
            command: String::new(),
            output: String::new(),
            output_span: None,
            completed: false,
            exit_code: None,
        });
        assert_eq!(e.command_at(7), None, "nothing below the prompt being typed at");
        // The marks still reach whoever listens for them.
        assert_eq!(e.take_shell_marks(), ["A", "B", "C", "D;0", "A", "B", "C", "D;2", "A", "B"]);
    }

    #[test]
    fn output_of_several_lines_keeps_inner_blank_lines_and_drops_the_last_ones() {
        let mut e = shell(24, 80);
        run(&mut e, r"printf 'a\n\n  b  \n\n\n'", "a\r\n\r\n  b  \r\n\r\n\r\n", 0);
        let block = e.last_command().unwrap();
        assert_eq!(block.command, r"printf 'a\n\n  b  \n\n\n'");
        assert_eq!(block.output, "a\n\n  b");
        assert_eq!(block.output_span, Some((p(1, 0), p(3, 2))), "the span ends at the last character");
        // The blank rows it printed are still its rows.
        assert_eq!((block.prompt_row, block.last_row), (0, 5));
        assert_eq!(e.command_at(5).unwrap().prompt_row, 0);
        assert_eq!(e.prompts(), [0, 6]);
    }

    #[test]
    fn the_output_span_selects_the_output() {
        let mut e = shell(24, 80);
        run(&mut e, "cat notes", "first\r\n  second line\r\nthird\r\n", 0);
        let block = e.last_command().unwrap();
        let (first, last) = block.output_span.unwrap();
        assert_eq!(e.text_between(first, last), block.output);
        assert_eq!(block.output, "first\n  second line\nthird");
    }

    #[test]
    fn a_command_that_prints_nothing_has_no_output() {
        let mut e = shell(24, 80);
        run(&mut e, "true", "", 0);
        run(&mut e, "false", "", 1);
        assert_eq!(e.prompts(), [0, 1, 2]);
        assert_eq!(e.last_command(), Some(CommandBlock {
            prompt_row: 1,
            last_row: 1,
            command: "false".into(),
            output: String::new(),
            output_span: None,
            completed: true,
            exit_code: Some(1),
        }));
        assert_eq!(e.command_at(0).unwrap().command, "true");
        assert_eq!(e.command_at(0).unwrap().exit_code, Some(0));
    }

    #[test]
    fn output_without_a_final_line_break_is_followed_by_the_prompt_on_a_new_row() {
        let mut e = shell(24, 80);
        run(&mut e, "printf 'no newline'", "no newline", 0);
        let block = e.last_command().unwrap();
        assert_eq!((block.output.as_str(), block.last_row), ("no newline", 1));
        assert_eq!(e.prompts(), [0, 2]);
    }

    #[test]
    fn a_running_command_is_not_the_last_command() {
        let mut e = shell(24, 80);
        assert_eq!(e.last_command(), None, "nothing has been run yet");
        run(&mut e, "echo done", "done\r\n", 0);
        start(&mut e, "make", "cc -c a.c\r\ncc -c b.c\r\n");

        assert_eq!(e.last_command().unwrap().command, "echo done");
        let running = e.command_at(3).unwrap();
        assert_eq!(running, CommandBlock {
            prompt_row: 2,
            last_row: 4,
            command: "make".into(),
            output: "cc -c a.c\ncc -c b.c".into(),
            output_span: Some((p(3, 0), p(4, 8))),
            completed: false,
            exit_code: None,
        });
        assert_eq!(e.command_at(5), None, "the row the cursor waits on has no text yet");

        // More output arrives, then the command ends: now it is the last command.
        e.feed(b"cc -o a.out\r\n");
        finish(&mut e, 0);
        let done = e.last_command().unwrap();
        assert_eq!((done.command.as_str(), done.completed, done.last_row), ("make", true, 5));
        assert_eq!(done.output, "cc -c a.c\ncc -c b.c\ncc -o a.out");
    }

    #[test]
    fn a_command_running_with_no_output_yet() {
        let mut e = shell(24, 80);
        start(&mut e, "sleep 60", "");
        assert_eq!(e.last_command(), None);
        let running = e.command_at(0).unwrap();
        assert_eq!((running.command.as_str(), running.output_span, running.completed), ("sleep 60", None, false));
    }

    #[test]
    fn wrapped_output_and_a_wrapped_command_line_are_rejoined() {
        let mut e = shell(10, 20);
        // "$ " and 30 characters: the command line fills row 0 and goes on in row 1.
        run(&mut e, "echo 0123456789abcdefghijklmno", "0123456789abcdefghijklmno\r\nshort\r\n", 0);
        let block = e.last_command().unwrap();
        assert_eq!(block.command, "echo 0123456789abcdefghijklmno");
        assert_eq!(block.output, "0123456789abcdefghijklmno\nshort");
        assert_eq!(block.output_span, Some((p(2, 0), p(4, 4))));
        assert_eq!((block.prompt_row, block.last_row), (0, 4));
        assert_eq!(e.prompts(), [0, 5]);
    }

    #[test]
    fn a_buffer_with_no_marks_has_no_prompts_and_no_commands() {
        let mut e = emu(24, 80);
        assert_eq!(e.prompts(), Vec::<i64>::new());
        assert_eq!(e.last_command(), None);
        assert_eq!(e.command_at(0), None);

        e.feed(b"$ echo hello\r\nhello\r\n$ ls\r\nfile\r\n$ ");
        assert_eq!(e.prompts(), Vec::<i64>::new());
        assert_eq!(e.last_command(), None);
        assert_eq!(e.command_at(1), None);
        assert_eq!(e.command_at(-1), None);
        assert_eq!(e.command_at(1_000), None);
    }

    #[test]
    fn blocks_keep_their_rows_when_they_scroll_into_history() {
        let mut e = shell(5, 40);
        for i in 0..20 {
            run(&mut e, &format!("echo {i}"), &format!("{i}\r\n"), 0);
        }
        assert_eq!(e.frame(0).top_row, 36, "all but the last commands are in the history");
        assert_eq!(e.prompts(), (0..=20).map(|i| i * 2).collect::<Vec<i64>>());
        let old = e.command_at(7).unwrap();
        assert_eq!((old.prompt_row, old.command.as_str(), old.output.as_str()), (6, "echo 3", "3"));
        assert_eq!(e.last_command().unwrap().command, "echo 19");
    }

    #[test]
    fn blocks_whose_prompt_left_the_history_are_gone() {
        let options = Options { scrollback: 4, ..Options::default() };
        let mut e = Emulator::with_options(GridSize::new(4, 40), Box::new(std::io::sink()), options);
        e.feed(PROMPT.as_bytes());
        run(&mut e, "seq 3", "1\r\n2\r\n3\r\n", 0);
        run(&mut e, "seq 4", "1\r\n2\r\n3\r\n4\r\n", 0);
        run(&mut e, "echo last", "last\r\n", 0);
        // Rows 4..=11 are kept. "seq 3" is gone; of "seq 4" (rows 4..=8) all is still there.
        assert_eq!(e.prompts(), [4, 9, 11]);
        assert_eq!(e.command_at(3), None);
        assert_eq!(e.command_at(4).unwrap().output, "1\n2\n3\n4");

        run(&mut e, "true", "", 0);
        // Now row 4 with the prompt of "seq 4" is gone and its output is nobody's.
        assert_eq!(e.prompts(), [9, 11, 12]);
        assert_eq!(e.command_at(8), None);
        assert_eq!(e.command_at(5), None);
        assert_eq!(e.last_command().unwrap().command, "true");
    }

    #[test]
    fn output_longer_than_the_history_leaves_no_last_command() {
        let options = Options { scrollback: 4, ..Options::default() };
        let mut e = Emulator::with_options(GridSize::new(4, 40), Box::new(std::io::sink()), options);
        e.feed(PROMPT.as_bytes());
        let lines: String = (1..=50).map(|i| format!("{i}\r\n")).collect();
        run(&mut e, "seq 50", &lines, 0);
        assert_eq!(e.prompts(), [51], "only the new prompt is left");
        assert_eq!(e.last_command(), None);
        assert_eq!(e.command_at(50), None);
        // The text itself is still there for whoever wants the tail of it.
        assert!(e.tail_text(3).starts_with("49\n50\n$"));
    }

    #[test]
    fn a_prompt_of_two_rows_is_one_prompt_starting_at_its_first_row() {
        let mut e = emu(24, 80);
        let prompt = "\x1b]7;file://box/home/user\x07\x1b]133;A\x07\x1b[?2004huser@box ~/src\r\n$ \x1b]133;B\x07";
        e.feed(prompt.as_bytes());
        e.feed(format!("git status{ENTER}clean\r\n\x1b]133;D;0\x07{prompt}").as_bytes());
        assert_eq!(e.prompts(), [0, 3]);
        let block = e.last_command().unwrap();
        assert_eq!((block.prompt_row, block.last_row), (0, 2));
        assert_eq!((block.command.as_str(), block.output.as_str()), ("git status", "clean"));
        assert_eq!(e.command_at(1).unwrap().prompt_row, 0);
    }

    #[test]
    fn a_right_hand_prompt_in_the_same_row_is_part_of_the_same_prompt() {
        let mut e = emu(24, 80);
        // "$ " on the left, the time at column 60, then back to where typing starts.
        let prompt = "\x1b]133;A\x07$ \x1b[60G12:00\x1b[3G\x1b]133;B\x07";
        e.feed(prompt.as_bytes());
        assert_eq!(e.prompts(), [0], "one prompt, though its two parts are apart");
        e.feed(format!("ls{ENTER}file\r\n\x1b]133;D;0\x07{prompt}").as_bytes());
        assert_eq!(e.prompts(), [0, 2]);
        let block = e.last_command().unwrap();
        assert_eq!((block.command.as_str(), block.output.as_str()), ("ls", "file"));
        assert_eq!(block.output_span, Some((p(1, 0), p(1, 3))));
    }

    #[test]
    fn enter_on_empty_lines_gives_one_prompt_for_the_run() {
        let mut e = shell(24, 80);
        run(&mut e, "echo a", "a\r\n", 0);
        // bash sends no output-start or exit-code mark when nothing was typed.
        for _ in 0..2 {
            e.feed(format!("\r\n\x1b[?2004l\r{PROMPT}").as_bytes());
        }
        run(&mut e, "echo b", "b\r\n", 0);
        // Rows 2, 3 and 4 each show a prompt; "echo b" was typed at the one in row 4.
        assert_eq!(e.prompts(), [0, 2, 6]);
        let block = e.last_command().unwrap();
        assert_eq!((block.prompt_row, block.last_row), (2, 5));
        assert_eq!((block.command.as_str(), block.output.as_str()), ("echo b", "b"));
    }

    #[test]
    fn a_line_given_up_with_ctrl_c_looks_like_a_command_without_output() {
        let mut e = shell(24, 80);
        run(&mut e, "echo a", "a\r\n", 0);
        // What bash sends when Ctrl+C is pressed at the prompt after typing "sl".
        e.feed(format!("sl^C\x1b[?2004l\r\x1b[?2004h\x1b[?2004l\r\r\n{PROMPT}").as_bytes());
        let block = e.last_command().unwrap();
        assert_eq!((block.command.as_str(), block.output.as_str(), block.prompt_row), ("sl^C", "", 2));
    }

    #[test]
    fn a_command_typed_over_two_lines_keeps_the_line_break() {
        let mut e = shell(24, 80);
        // The continuation prompt "> " is not marked, so it arrives as typed text.
        e.feed(format!("echo 'two\r\n\x1b[?2004l\r\x1b[?2004h> lines'{ENTER}two\r\nlines\r\n").as_bytes());
        finish(&mut e, 0);
        let block = e.last_command().unwrap();
        assert_eq!(block.command, "echo 'two\n> lines'");
        assert_eq!(block.output, "two\nlines");
        assert_eq!((block.prompt_row, block.last_row), (0, 3));
    }

    #[test]
    fn a_prompt_redrawn_after_ctrl_l_still_starts_a_block() {
        let mut e = shell(24, 80);
        run(&mut e, "echo a", "a\r\n", 0);
        // Ctrl+L: bash clears the screen and draws the prompt again, with the input-start mark
        // from the end of PS1 but without the prompt-start mark.
        e.feed(b"\x1b[H\x1b[2J$ \x1b]133;B\x07");
        assert_eq!(e.prompts(), [0], "the redrawn prompt is in the first row again");
        run(&mut e, "echo b", "b\r\n", 0);
        assert_eq!(e.prompts(), [0, 2]);
        let block = e.last_command().unwrap();
        assert_eq!(block.command, "$ echo b", "the prompt could not be told from the typed text");
        assert_eq!((block.output.as_str(), block.prompt_row, block.last_row), ("b", 0, 1));
    }

    #[test]
    fn typed_text_after_real_output_does_not_join_the_block_above() {
        let options = Options { scrollback: 100, ..Options::default() };
        let mut e = Emulator::with_options(GridSize::new(4, 40), Box::new(std::io::sink()), options);
        e.feed(PROMPT.as_bytes());
        run(&mut e, "seq 6", "1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n", 0);
        // "seq 6" is in the history when the screen is cleared and the prompt redrawn.
        e.feed(b"\x1b[H\x1b[2J$ \x1b]133;B\x07");
        run(&mut e, "echo b", "b\r\n", 0);
        let prompts = e.prompts();
        assert_eq!(prompts.len(), 3);
        let seq = e.command_at(prompts[0]).unwrap();
        assert_eq!((seq.command.as_str(), seq.completed), ("seq 6", true));
        assert!(seq.output.starts_with("1\n2\n3") && !seq.output.contains('b'), "{:?}", seq.output);
        assert_eq!(e.last_command().unwrap().output, "b");
    }

    #[test]
    fn cells_an_erase_left_in_the_command_line_are_not_output() {
        let mut e = emu(24, 80);
        // A prompt with a background colour; the shell then erases to the end of the row in
        // that colour, which leaves coloured blank cells after the typed text.
        let prompt = "\x1b]133;A\x07\x1b[44m$ \x1b]133;B\x07";
        e.feed(prompt.as_bytes());
        e.feed(format!("ls\x1b[K\x1b[0m{ENTER}file\r\n\x1b]133;D;0\x07{prompt}").as_bytes());
        e.feed(format!("true\x1b[K\x1b[0m{ENTER}\x1b]133;D;0\x07{prompt}").as_bytes());
        let ls = e.command_at(0).unwrap();
        assert_eq!((ls.command.as_str(), ls.output.as_str()), ("ls", "file"));
        assert_eq!(ls.output_span, Some((p(1, 0), p(1, 3))));
        let silent = e.last_command().unwrap();
        assert_eq!((silent.command.as_str(), silent.output_span), ("true", None));
    }

    #[test]
    fn rows_blanked_by_clearing_the_screen_are_not_output() {
        let mut e = shell(6, 40);
        run(&mut e, "echo a", "a\r\n", 0);
        // `clear`: home, erase the screen and the history. The erased rows keep blank cells.
        run(&mut e, "clear", "\x1b[H\x1b[2J\x1b[3J", 0);
        let prompts = e.prompts();
        assert_eq!(prompts.len(), 1, "only the prompt after the clear is left");
        let waiting = e.command_at(prompts[0]).unwrap();
        assert_eq!((waiting.output_span, waiting.last_row, waiting.completed), (None, prompts[0], false));
        assert_eq!(e.command_at(prompts[0] + 1), None);
        assert_eq!(e.last_command(), None);
    }

    #[test]
    fn a_shell_that_does_not_mark_typed_text_gives_blocks_without_a_command_line() {
        let mut e = emu(24, 80);
        // Only prompt start, output start and exit code: the prompt and what was typed after
        // it are one zone.
        e.feed(b"\x1b]133;A\x07$ make\r\n\x1b]133;C\x07built\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ");
        assert_eq!(e.prompts(), [0, 2]);
        let block = e.last_command().unwrap();
        assert_eq!((block.command.as_str(), block.output.as_str()), ("", "built"));
    }

    #[test]
    fn a_full_screen_program_hides_the_blocks_until_it_exits() {
        let mut e = shell(24, 80);
        run(&mut e, "echo a", "a\r\n", 0);
        start(&mut e, "vim", "\x1b[?1049h\x1b[Htext being edited");
        assert_eq!(e.prompts(), Vec::<i64>::new());
        assert_eq!(e.last_command(), None);
        e.feed(b"\x1b[?1049l");
        finish(&mut e, 0);
        assert_eq!(e.prompts(), [0, 2, 3]);
        assert_eq!(e.last_command().unwrap().command, "vim");
    }

    #[test]
    fn wide_characters_in_a_command_and_its_output() {
        let mut e = shell(24, 80);
        run(&mut e, "echo 日本語", "日本語 ok\r\n", 0);
        let block = e.last_command().unwrap();
        assert_eq!((block.command.as_str(), block.output.as_str()), ("echo 日本語", "日本語 ok"));
        // "k" is in column 8: three wide characters, a blank, "o".
        assert_eq!(block.output_span, Some((p(1, 0), p(1, 8))));
    }

    #[test]
    fn a_block_knows_how_its_command_ended() {
        let mut e = shell(24, 80);
        run(&mut e, "false", "", 1);
        run(&mut e, "printf 'no newline'", "no newline", 0);
        run(&mut e, "ls /nope", "ls: cannot access '/nope'\r\n", 2);
        // Enter on an empty line reports nothing, and a running command has not ended.
        e.feed(format!("\r\n{PROMPT}").as_bytes());
        start(&mut e, "sleep 9", "");
        let codes: Vec<_> = e.prompts().into_iter().map(|row| e.command_at(row).unwrap()).map(|block| (block.command, block.exit_code)).collect();
        let expected = [("false", Some(1)), ("printf 'no newline'", Some(0)), ("ls /nope", Some(2)), ("sleep 9", None)];
        assert_eq!(codes, expected.map(|(command, code)| (command.to_string(), code)));
        assert_eq!(e.last_command().unwrap().exit_code, Some(2));
    }

    #[test]
    fn failed_commands_are_listed_by_their_rows() {
        let mut e = shell(10, 40);
        let run = |e: &mut Emulator, command: &str, output: &str, status: i32| {
            e.feed(format!("{command}{ENTER}{output}\x1b]133;D;{status}\x07{PROMPT}").as_bytes());
        };
        run(&mut e, "true", "", 0);
        run(&mut e, "ls /nope", "no such file\r\nor folder\r\n", 2);
        run(&mut e, "echo hi", "hi\r\n", 0);
        run(&mut e, "false", "", 1);
        assert_eq!(
            e.failed_commands(),
            [FailedCommand { first_row: 1, last_row: 3, exit_code: 2 }, FailedCommand { first_row: 6, last_row: 6, exit_code: 1 }]
        );
        // The prompt being typed at is no command yet, whatever came before it.
        assert!(e.failed_commands().iter().all(|failed| failed.first_row < 7));
    }

    #[test]
    fn an_exit_code_arrives_whole_however_the_bytes_are_cut() {
        let session = format!("{PROMPT}make{ENTER}cc a.c\r\n\x1b]133;D;42\x07{PROMPT}");
        for cut in 1..session.len() {
            let mut e = emu(24, 80);
            e.feed(&session.as_bytes()[..cut]);
            e.feed(&session.as_bytes()[cut..]);
            assert_eq!(e.last_command().unwrap().exit_code, Some(42), "cut at byte {cut}");
        }
    }

    #[test]
    fn exit_codes_do_not_outlive_the_rows_they_were_reported_in() {
        let mut e = shell(24, 80);
        run(&mut e, "false", "", 1);
        // `clear` empties the screen and ends at its top: rows 0 and 1 hold other text now.
        run(&mut e, "clear", "\x1b[H\x1b[2J", 0);
        run(&mut e, "cat", "one\r\n", 7);
        assert_eq!(e.last_command().map(|block| (block.command, block.exit_code)), Some(("cat".to_string(), Some(7))));
        assert_eq!(e.prompts(), [0, 2], "the screen starts again at the top");

        // A new width wraps the text again; which row a code belonged to is no longer known.
        e.resize(GridSize::new(24, 30));
        assert_eq!(e.last_command().map(|block| (block.command, block.exit_code)), Some(("cat".to_string(), None)));
    }

    #[test]
    fn a_screen_redrawn_by_the_shell_does_not_lend_old_exit_codes() {
        let mut e = shell(24, 80);
        for _ in 0..4 {
            run(&mut e, "false", "", 1);
        }
        // Ctrl+L: bash clears the screen and draws its prompt again, without any mark.
        e.feed(b"\x1b[H\x1b[2J$ ");
        // A command that prints two rows ends in row 3, where `false` once ended too.
        run(&mut e, "seq 2", "1\r\n2\r\n", 0);
        // Then Enter on an empty line, and a command that prints nothing.
        e.feed(format!("\r\n{PROMPT}").as_bytes());
        run(&mut e, "true", "", 0);
        let codes: Vec<_> = e.prompts().into_iter().map(|row| e.command_at(row).unwrap().exit_code).collect();
        assert_eq!(codes, [Some(0), Some(0), None], "seq, then the run of prompts ending in true, then the prompt waiting");
    }

    #[test]
    fn a_prompt_drawn_again_at_every_key_keeps_the_exit_code_above_it() {
        // nushell 0.117, as captured: for each key it goes to the prompt's row, clears from
        // there and marks and draws the prompt again, then what has been typed so far.
        let prompt = |row: usize, typed: &str| format!("\x1b[{row};2H\x1b[J\x1b[{row};1H\x1b]133;A;k=i;click_events=1\x1b\\> \x1b]133;B\x1b\\{typed}");
        let mut e = emu(24, 80);
        for typed in ["", "l", "ls", "ls /nope"] {
            e.feed(prompt(1, typed).as_bytes());
        }
        e.feed(b"\x1b[J\r\n\x1b]133;C\x1b\\no such file\r\n\x1b]133;D;1\x1b\\");
        for typed in ["", "e", "ec", "echo"] {
            e.feed(prompt(3, typed).as_bytes());
        }
        assert_eq!(e.last_command().map(|block| (block.command, block.exit_code)), Some(("ls /nope".to_string(), Some(1))));
        assert_eq!(e.prompts(), [0, 2]);
    }

    #[test]
    fn the_nearest_output_above_or_below_a_row() {
        let mut e = shell(24, 80);
        run(&mut e, "echo one", "one\r\n", 0); // prompt 0, output 1
        run(&mut e, "true", "", 0); // prompt 2, nothing printed
        run(&mut e, "echo two", "two\r\nlines\r\n", 0); // prompt 3, output 4-5
        let output = |e: &mut Emulator, row, forward| e.output_from(row, forward).map(|block| block.output);
        assert_eq!(output(&mut e, i64::MAX, false).as_deref(), Some("two\nlines"), "the newest output of all");
        assert_eq!(output(&mut e, 4, false).as_deref(), Some("one"), "above the output that starts in row 4");
        assert_eq!(output(&mut e, 1, false), None);
        assert_eq!(output(&mut e, 1, true).as_deref(), Some("two\nlines"), "the command that printed nothing is passed over");
        assert_eq!(output(&mut e, 4, true), None);
    }
}
