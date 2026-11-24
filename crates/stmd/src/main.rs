//! `stmd`: show a Markdown document in the terminal.
//!
//! The document is laid out by `st-rich` for the width of the terminal: headings, lists, tables
//! and code blocks as styled text, links as hyperlinks, formulas as inline images in iTerm2's
//! protocol (OSC 1337), which smarterterm displays. Into a pipe or a file it writes the same
//! layout as plain text.

use std::fs::File;
use std::io::{ErrorKind, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use st_rich::inline_image::MAX_CELL_HEIGHT;
use st_rich::tty::{CellSize, columns, printable, query_cell_size};
use st_rich::{MarkdownOptions, MarkdownTheme, Styling, contains_math, render_markdown};

const USAGE: &str = "\
stmd: show a Markdown document in the terminal

Usage: stmd [OPTIONS] [FILE]

  FILE             the document; standard input when not given, or when it is \"-\"
  --width N        wrap to N columns (default: the width of the terminal, 80 without one)
  --no-color       no colours; bold, underline and links stay. The same as --color=never,
                   and as setting NO_COLOR in the environment
  --color=WHEN     always, never or auto. \"always\" also styles the output when it does not
                   go to a terminal; by default a pipe or a file gets plain text
  --no-images      show formulas as their TeX source instead of pictures (--images=never)
  --images=WHEN    always, never or auto: by default pictures are sent only to a terminal
  --cell-size WxH  size of a character cell in pixels (as in 9x18), instead of asking the
                   terminal; it sets the size of the formulas
  --light          colours for a light background
  -h, --help       this text

Formulas are written $...$ in a line and $$...$$ on lines of their own, and are printed with
the iTerm2 inline image protocol (OSC 1337). Use --no-images in a terminal that lacks it.
";

/// Widest document that is read, in bytes. A Markdown file is a few kilobytes; this stops a
/// runaway pipe from filling the memory.
const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;

/// Columns assumed when the output is not a terminal and `--width` is not given.
const DEFAULT_WIDTH: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    Auto,
    Always,
    Never,
}

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Request {
    /// The document; standard input when `None`.
    file: Option<PathBuf>,
    width: Option<usize>,
    color: When,
    images: When,
    cell_size: Option<CellSize>,
    light: bool,
}

#[derive(Debug, PartialEq)]
enum Invocation {
    Help,
    Render(Request),
}

/// What the program finds around itself.
#[derive(Debug, Clone, Copy)]
struct Surroundings {
    /// Standard output is a terminal, and this many columns wide if it says.
    terminal: bool,
    columns: Option<usize>,
    /// `NO_COLOR` is set to something: the user wants no colours from any program.
    no_color: bool,
    /// `TERM` is `dumb`: the terminal understands no escape sequences.
    dumb: bool,
}

fn parse_args(args: &[String]) -> Result<Invocation, String> {
    let mut request =
        Request { file: None, width: None, color: When::Auto, images: When::Auto, cell_size: None, light: false };
    let mut files: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        i += 1;
        if arg == "--" {
            // Everything after "--" is a file name, whatever it starts with.
            files.extend(args[i..].iter().map(String::as_str));
            break;
        }
        if arg == "-" || !arg.starts_with('-') {
            files.push(arg);
            continue;
        }
        let (name, mut value) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg, None),
        };
        let mut take_value = || -> Result<&str, String> {
            if let Some(value) = value.take() {
                return Ok(value);
            }
            let next = args.get(i).ok_or_else(|| format!("{name} needs a value"))?;
            i += 1;
            Ok(next)
        };
        match name {
            "-h" | "--help" => return Ok(Invocation::Help),
            "--width" => {
                let text = take_value()?;
                let width = text.parse().ok().filter(|width| *width > 0);
                request.width =
                    Some(width.ok_or_else(|| format!("--width: \"{text}\" is not a number of columns"))?);
            }
            // A file name could follow these, so their value is only taken after "=".
            "--color" | "--colour" => request.color = parse_when(name, value.take())?,
            "--images" => request.images = parse_when(name, value.take())?,
            "--no-color" | "--no-colour" => request.color = When::Never,
            "--no-images" => request.images = When::Never,
            "--cell-size" => request.cell_size = Some(parse_cell_size(take_value()?)?),
            "--light" => request.light = true,
            _ => return Err(format!("unknown option {name} (stmd --help lists the options)")),
        }
        if value.is_some() {
            return Err(format!("{name} takes no value"));
        }
    }
    match files.as_slice() {
        [] | ["-"] => {}
        [file] => request.file = Some(PathBuf::from(file)),
        more => return Err(format!("expected one file but got {}", more.len())),
    }
    Ok(Invocation::Render(request))
}

fn parse_when(name: &str, value: Option<&str>) -> Result<When, String> {
    match value {
        None | Some("always") => Ok(When::Always),
        Some("never") => Ok(When::Never),
        Some("auto") => Ok(When::Auto),
        Some(other) => Err(format!("{name}: \"{other}\" is not always, never or auto")),
    }
}

/// A cell size written as width, an `x`, height, in pixels.
fn parse_cell_size(text: &str) -> Result<CellSize, String> {
    let pixels = |number: &str| number.parse().ok().filter(|pixels| (1..=MAX_CELL_HEIGHT).contains(pixels));
    text.split_once(['x', 'X'])
        .and_then(|(width, height)| Some(CellSize { width: pixels(width)?, height: pixels(height)? }))
        .ok_or_else(|| format!("--cell-size: \"{text}\" is not a size in pixels like 9x18"))
}

/// How to lay the document out, from what was asked for and where the output goes. The cell
/// size is left at its default: the terminal is asked for it later, and only if it matters.
fn layout_options(request: &Request, surroundings: &Surroundings) -> MarkdownOptions {
    // Escape sequences go to a terminal that understands them, or wherever the user insists.
    let escapes = request.color == When::Always || (surroundings.terminal && !surroundings.dumb);
    let colors = match request.color {
        When::Always => true,
        When::Never => false,
        When::Auto => !surroundings.no_color,
    };
    let styling = match (escapes, colors) {
        (false, _) => Styling::Plain,
        (true, false) => Styling::Attributes,
        (true, true) => Styling::Colors,
    };
    let images = match request.images {
        When::Always => true,
        When::Never => false,
        // Not into a pager or a file, even with --color=always: only a terminal shows them.
        When::Auto => surroundings.terminal,
    };
    MarkdownOptions {
        width: request.width.or(surroundings.columns).unwrap_or(DEFAULT_WIDTH),
        styling,
        images: images && escapes,
        theme: if request.light { MarkdownTheme::light() } else { MarkdownTheme::dark() },
        ..MarkdownOptions::default()
    }
}

/// The document as text. Reads one byte more than the largest document allowed and no
/// further. Bytes that are not UTF-8 are shown as `\u{fffd}`: a viewer that refuses a file
/// over one stray byte is of little use.
fn read_document(input: impl Read, name: &str) -> Result<String, String> {
    let mut bytes = Vec::new();
    input
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read {name}: {error}"))?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!("{name} is larger than {} MiB", MAX_INPUT_BYTES / (1024 * 1024)));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn run(args: &[String]) -> Result<(), String> {
    let request = match parse_args(args)? {
        Invocation::Help => {
            print!("{USAGE}");
            return Ok(());
        }
        Invocation::Render(request) => request,
    };
    let text = match &request.file {
        Some(path) => {
            let name = path.display().to_string();
            let file = File::open(path).map_err(|error| format!("could not read {name}: {error}"))?;
            read_document(file, &name)?
        }
        None => {
            let stdin = std::io::stdin();
            if stdin.is_terminal() {
                // Otherwise a bare `stmd` looks as if it hangs.
                eprintln!(
                    "stmd: type the document, then Ctrl-D on a line of its own (stmd --help for the options)"
                );
            }
            read_document(stdin.lock(), "standard input")?
        }
    };

    let stdout = std::io::stdout();
    let environment = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let surroundings = Surroundings {
        terminal: stdout.is_terminal(),
        columns: columns(&stdout),
        no_color: environment("NO_COLOR").is_some(),
        dumb: environment("TERM").is_some_and(|term| term == "dumb"),
    };
    let mut options = layout_options(&request, &surroundings);
    // The terminal is asked for its cell size only when there is a formula to draw.
    let cell_size = match request.cell_size {
        Some(cell_size) => Some(cell_size),
        None if options.images && contains_math(&text) => query_cell_size(),
        None => None,
    };
    if let Some(cell_size) = cell_size {
        (options.cell_width, options.cell_height) = (cell_size.width, cell_size.height);
    }

    let rendered = render_markdown(&text, &options);
    let mut stdout = stdout.lock();
    match stdout.write_all(rendered.as_bytes()).and_then(|()| stdout.flush()) {
        // The reader (`head`, a pager that was quit) has seen enough.
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
        result => result.map_err(|error| format!("could not print the document: {error}")),
    }
}

fn main() -> ExitCode {
    // `std::env::args` panics on an argument that is not Unicode; say what is wrong instead.
    let args: Result<Vec<String>, _> = std::env::args_os().skip(1).map(|arg| arg.into_string()).collect();
    let result = match args {
        Ok(args) => run(&args),
        Err(_) => Err("the arguments must be valid UTF-8".to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("stmd: {}", printable(&message));
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    fn request(words: &[&str]) -> Request {
        match parse_args(&args(words)) {
            Ok(Invocation::Render(request)) => request,
            other => panic!("{words:?} did not parse as a document to show: {other:?}"),
        }
    }

    fn usage_error(words: &[&str]) -> String {
        parse_args(&args(words)).unwrap_err()
    }

    const TERMINAL: Surroundings =
        Surroundings { terminal: true, columns: Some(120), no_color: false, dumb: false };
    const PIPE: Surroundings = Surroundings { terminal: false, columns: None, no_color: false, dumb: false };

    /// Styling, images and width that a command line leads to.
    fn layout(words: &[&str], surroundings: Surroundings) -> (Styling, bool, usize) {
        let options = layout_options(&request(words), &surroundings);
        (options.styling, options.images, options.width)
    }

    #[test]
    fn options_and_file_are_read_from_the_arguments() {
        let plain = Request {
            file: None,
            width: None,
            color: When::Auto,
            images: When::Auto,
            cell_size: None,
            light: false,
        };
        assert_eq!(request(&[]), plain);
        assert_eq!(request(&["-"]), plain);
        assert_eq!(request(&["README.md"]), Request { file: Some("README.md".into()), ..plain.clone() });
        let all = Request {
            file: Some("notes.md".into()),
            width: Some(72),
            color: When::Never,
            images: When::Never,
            cell_size: Some(CellSize { width: 10, height: 21 }),
            light: true,
        };
        assert_eq!(
            request(&["--width", "72", "--no-color", "--no-images", "--cell-size", "10x21", "--light", "notes.md"]),
            all
        );
        // In any order, with = and with British spelling.
        assert_eq!(
            request(&[
                "notes.md",
                "--light",
                "--cell-size=10x21",
                "--images=never",
                "--colour=never",
                "--width=72"
            ]),
            all
        );
        assert_eq!(request(&["--color=always", "--images=always"]).color, When::Always);
        assert_eq!(request(&["--color", "--images"]).images, When::Always);
        assert_eq!(request(&["--no-color", "--color=auto"]).color, When::Auto);
        // After "--" nothing is an option.
        assert_eq!(request(&["--", "--width"]).file, Some("--width".into()));
        assert_eq!(parse_args(&args(&["x.md", "--help"])), Ok(Invocation::Help));
        assert_eq!(parse_args(&args(&["-h"])), Ok(Invocation::Help));
    }

    #[test]
    fn mistakes_on_the_command_line_are_explained() {
        assert_eq!(usage_error(&["--bogus"]), "unknown option --bogus (stmd --help lists the options)");
        assert_eq!(usage_error(&["-x"]), "unknown option -x (stmd --help lists the options)");
        assert_eq!(usage_error(&["--width"]), "--width needs a value");
        for width in ["wide", "0", "-3", "1.5", ""] {
            assert_eq!(
                usage_error(&["--width", width]),
                format!("--width: \"{width}\" is not a number of columns")
            );
        }
        assert_eq!(usage_error(&["--color=blue"]), "--color: \"blue\" is not always, never or auto");
        assert_eq!(usage_error(&["--images=maybe"]), "--images: \"maybe\" is not always, never or auto");
        assert_eq!(usage_error(&["--light=yes"]), "--light takes no value");
        assert_eq!(usage_error(&["--no-color=never"]), "--no-color takes no value");
        assert_eq!(usage_error(&["a.md", "b.md"]), "expected one file but got 2");
        for size in ["18", "9x", "x18", "0x18", "9x0", "9x99999", "9x18x2", "axb"] {
            assert_eq!(
                usage_error(&["--cell-size", size]),
                format!("--cell-size: \"{size}\" is not a size in pixels like 9x18")
            );
        }
    }

    #[test]
    fn a_terminal_gets_colours_and_images_at_its_own_width() {
        assert_eq!(layout(&[], TERMINAL), (Styling::Colors, true, 120));
        assert_eq!(layout(&["--width", "60"], TERMINAL), (Styling::Colors, true, 60));
        assert_eq!(layout(&["--no-images"], TERMINAL), (Styling::Colors, false, 120));
        // A terminal that does not say how wide it is.
        assert_eq!(layout(&[], Surroundings { columns: None, ..TERMINAL }), (Styling::Colors, true, 80));
        let light = layout_options(&request(&["--light"]), &TERMINAL);
        assert_eq!(
            (light.theme, MarkdownOptions::default().theme),
            (MarkdownTheme::light(), MarkdownTheme::dark())
        );
    }

    #[test]
    fn no_color_takes_the_colours_and_leaves_the_rest() {
        assert_eq!(layout(&["--no-color"], TERMINAL), (Styling::Attributes, true, 120));
        assert_eq!(layout(&["--color=never"], TERMINAL), (Styling::Attributes, true, 120));
        // NO_COLOR in the environment does the same, unless the command line says otherwise.
        let no_color = Surroundings { no_color: true, ..TERMINAL };
        assert_eq!(layout(&[], no_color), (Styling::Attributes, true, 120));
        assert_eq!(layout(&["--color=always"], no_color), (Styling::Colors, true, 120));
    }

    #[test]
    fn a_pipe_gets_plain_text_unless_colour_is_forced() {
        assert_eq!(layout(&[], PIPE), (Styling::Plain, false, 80));
        assert_eq!(layout(&["--width", "100", "--no-color"], PIPE), (Styling::Plain, false, 100));
        // Forced: styled, but still no pictures, which a pager would show as garbage.
        assert_eq!(layout(&["--color=always"], PIPE), (Styling::Colors, false, 80));
        assert_eq!(layout(&["--color=always", "--images=always"], PIPE), (Styling::Colors, true, 80));
        // Pictures are escape sequences: without those there are none.
        assert_eq!(layout(&["--images=always"], PIPE), (Styling::Plain, false, 80));
        // A terminal that understands no escape sequences is treated like a pipe.
        let dumb = Surroundings { dumb: true, ..TERMINAL };
        assert_eq!(layout(&[], dumb), (Styling::Plain, false, 120));
        assert_eq!(layout(&["--color=always"], dumb), (Styling::Colors, true, 120));
    }

    #[test]
    fn the_document_is_text_of_bounded_length() {
        assert_eq!(read_document(&b"# Title\n"[..], "x.md"), Ok("# Title\n".to_string()));
        assert_eq!(read_document("zażółć".as_bytes(), "x.md"), Ok("zażółć".to_string()));
        // Not UTF-8: shown with replacement characters instead of being refused.
        assert_eq!(read_document(&b"caf\xe9 au lait"[..], "x.md"), Ok("caf\u{fffd} au lait".to_string()));
        // An endless input is given up on after one byte too many.
        assert_eq!(
            read_document(std::io::repeat(b'x'), "standard input"),
            Err("standard input is larger than 16 MiB".into())
        );
    }
}
