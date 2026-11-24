//! Measures search and command-block lookup over a full history, without any rendering.
//!
//! Run: `cargo run --release -p st-core --example search`

use std::time::Instant;

use st_core::{Emulator, GridSize, Options, SearchQuery};

/// Rows of history to fill: the default size of the scrollback.
const HISTORY: usize = 10_000;

/// Run `work` a few times and report the fastest run, which is the one least disturbed by
/// whatever else the machine was doing.
fn measure<T>(name: &str, mut work: impl FnMut() -> T, describe: impl Fn(&T) -> String) {
    let mut best = f64::MAX;
    let mut result = None;
    for _ in 0..7 {
        let started = Instant::now();
        let value = work();
        best = best.min(started.elapsed().as_secs_f64());
        result = Some(value);
    }
    let result = result.expect("the loop ran");
    println!("{name:<44} {:>8.2} ms   {}", best * 1e3, describe(&result));
}

fn search(emulator: &Emulator, name: &str, text: &str, case_sensitive: bool, regex: bool) {
    let query = SearchQuery { text: text.into(), case_sensitive, regex };
    measure(
        name,
        || emulator.search(&query).expect("the query is valid"),
        |found| format!("{} matches", found.len()),
    );
}

fn main() {
    let options = Options { scrollback: HISTORY, ..Options::default() };

    // A long build log: mostly ASCII, some lines that wrap, some non-ASCII text.
    let mut log = Emulator::with_options(GridSize::new(50, 120), Box::new(std::io::sink()), options.clone());
    let mut line = 0;
    while log.scrollback_len() < HISTORY {
        let text = match line % 10 {
            3 => format!("warning: unused variable `value{line}` in src/module{}/file.rs:{line}:9", line % 37),
            6 => format!("   Compiling zażółć-gęślą v0.{line}.0 (日本語のテキスト) {}", "long ".repeat(25)),
            _ => format!("   Compiling crate-{line} v1.{}.{} (/home/user/src/project/crates/c{line})", line % 7, line % 13),
        };
        log.feed(text.as_bytes());
        log.feed(b"\r\n");
        line += 1;
    }
    log.feed(b"error[E0308]: mismatched types\r\n");
    println!("build log: {} rows of history, {line} lines written", log.scrollback_len());
    search(&log, "plain text, one match", "mismatched types", true, false);
    search(&log, "plain text, no match", "no such text anywhere", true, false);
    search(&log, "plain text ignoring case, many matches", "WARNING", false, false);
    search(&log, "plain non-ASCII text ignoring case", "ZAŻÓŁĆ", false, false);
    search(&log, "regex: file and line", r"src/\w+/file\.rs:\d+", true, true);
    search(&log, "regex ignoring case with alternation", r"(error|warning)(\[E\d+\])?:", false, true);
    search(&log, "regex: every word (hits the cap)", r"\w+", true, true);
    search(&log, "one letter (hits the cap)", "e", true, false);

    // A shell session: many short commands, each with a prompt, a command line and output.
    let mut shell = Emulator::with_options(GridSize::new(50, 120), Box::new(std::io::sink()), options);
    let prompt = "\x1b]7;file://box/home/user\x07\x1b]133;A\x07\x1b[?2004h$ \x1b]133;B\x07";
    shell.feed(prompt.as_bytes());
    let mut command = 0;
    while shell.scrollback_len() < HISTORY {
        shell.feed(format!("echo {command}\r\n\x1b[?2004l\r\x1b]133;C\x07").as_bytes());
        for row in 0..(command % 8) {
            shell.feed(format!("output row {row} of command {command}\r\n").as_bytes());
        }
        shell.feed(format!("\x1b]133;D;0\x07{prompt}").as_bytes());
        command += 1;
    }
    println!("shell session: {} rows of history, {command} commands", shell.scrollback_len());
    let started = Instant::now();
    let first = shell.prompts().len();
    println!("{:<44} {:>8.2} ms   {first} prompts", "prompts, first call", started.elapsed().as_secs_f64() * 1e3);
    measure("prompts, later calls", || shell.prompts(), |rows| format!("{} prompts", rows.len()));
    measure(
        "last_command",
        || shell.last_command().expect("commands have completed"),
        |block| format!("{:?}", block.command),
    );
    let middle = shell.prompts()[first / 2];
    measure(
        "command_at, middle of the history",
        || shell.command_at(middle).expect("the row is a prompt"),
        |block| format!("{:?}", block.command),
    );

    // One command with output as long as the history, as `capture-pane --last-prompt` may meet.
    let mut big = Emulator::with_options(
        GridSize::new(50, 120),
        Box::new(std::io::sink()),
        Options { scrollback: HISTORY, ..Options::default() },
    );
    big.feed(prompt.as_bytes());
    big.feed(b"seq 9900\r\n\x1b[?2004l\r\x1b]133;C\x07");
    for row in 1..=9_900 {
        big.feed(format!("{row}\r\n").as_bytes());
    }
    big.feed(format!("\x1b]133;D;0\x07{prompt}").as_bytes());
    measure(
        "last_command with 9,900 rows of output",
        || big.last_command().expect("the command has completed"),
        |block| format!("{} bytes of output", block.output.len()),
    );
}
