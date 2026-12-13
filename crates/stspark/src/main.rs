//! `stspark`: a sparkline, a chart the size of a word, inline in the terminal.
//!
//! The numbers come from the command line or standard input. The chart is drawn by `st-rich` and
//! printed as an inline image (iTerm2's protocol, as `stex` prints formulas), or with block
//! characters for a terminal without images. With `--follow` it reads numbers as they come and
//! redraws itself in place.

use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use st_rich::inline_image::{
    DEFAULT_CELL_HEIGHT, MAX_CELL_HEIGHT, encode_png, inline_image_sequence_in_cells,
};
use st_rich::sparkline::{self, DEFAULT_COLOR, MAX_VALUES, SparkOptions, Style};
use st_rich::tty::{CellSize, printable, query_cell_size};

const USAGE: &str = "\
stspark: show a sparkline, a chart the size of a word, inline in the terminal

Usage: stspark [OPTIONS] [NUMBER...]
       COMMAND | stspark [OPTIONS]
       COMMAND | stspark --follow [OPTIONS]

  NUMBER         the values, oldest first; read from standard input when none are given
                 (separated by blanks, commas or newlines)
  --bars         bars instead of a line
  --width COLS   width in columns (default: one column for every two values, 4 to 40;
                 with --text one for each value, up to 80)
  --rows N       height in rows of text (default 1)
  --min V        the value at the bottom (default: the smallest)
  --max V        the value at the top (default: the largest)
  --color RRGGBB colour of the chart (default 5aa9e6)
  --text         block characters (▁▂▃▄▅▆▇█) instead of an image, for any terminal or a file
  --png FILE     write a PNG file with a transparent background instead of printing
  -f, --follow   read numbers from standard input as they come and redraw the chart in place,
                 showing the last --points of them; words that are not numbers are skipped
  --points N     how many of the latest values --follow shows (default 60)
  -n             no newline after the chart (it stays in the line, for text after it)
  -h, --help     this text

The image is printed with the iTerm2 inline image protocol (OSC 1337), which smarterterm,
WezTerm and iTerm2 show. In a shell: echo \"load $(stspark -n 3 5 4 8 6 9)\".
";

const DEFAULT_POINTS: usize = 60;
const MAX_COLUMNS: u32 = 1000;
const MAX_ROWS: u32 = 50;
/// Cell width assumed when the terminal does not say, in pixels.
const DEFAULT_CELL_WIDTH: u32 = 9;

#[derive(Debug, Clone, PartialEq)]
struct Request {
    style: Style,
    columns: Option<u32>,
    rows: u32,
    min: Option<f64>,
    max: Option<f64>,
    color: [u8; 3],
    text: bool,
    png: Option<PathBuf>,
    follow: bool,
    points: usize,
    newline: bool,
    values: Vec<f64>,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            style: Style::Line,
            columns: None,
            rows: 1,
            min: None,
            max: None,
            color: DEFAULT_COLOR,
            text: false,
            png: None,
            follow: false,
            points: DEFAULT_POINTS,
            newline: true,
            values: Vec::new(),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Invocation {
    Help,
    Draw(Request),
}

fn parse_args(args: &[String]) -> Result<Invocation, String> {
    let mut request = Request::default();
    let mut numbers = String::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        i += 1;
        if arg == "--" {
            numbers.extend(args[i..].iter().map(|word| format!("{word} ")));
            break;
        }
        // Negative numbers start with a dash, so only words that look like options are options.
        let option = arg.starts_with("--") || matches!(arg, "-h" | "-f" | "-n");
        if !option {
            numbers.push_str(arg);
            numbers.push(' ');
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
        let number = |text: &str| -> Result<f64, String> {
            text.parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| format!("{name}: \"{text}\" is not a number"))
        };
        let count = |text: &str, most: u32| -> Result<u32, String> {
            text.parse::<u32>()
                .ok()
                .filter(|n| (1..=most).contains(n))
                .ok_or_else(|| format!("{name}: \"{text}\" is not a whole number from 1 to {most}"))
        };
        match name {
            "-h" | "--help" => return Ok(Invocation::Help),
            "--bars" => request.style = Style::Bars,
            "--line" => request.style = Style::Line,
            "--width" => request.columns = Some(count(take_value()?, MAX_COLUMNS)?),
            "--rows" => request.rows = count(take_value()?, MAX_ROWS)?,
            "--min" => request.min = Some(number(take_value()?)?),
            "--max" => request.max = Some(number(take_value()?)?),
            "--color" | "--colour" => request.color = parse_color(take_value()?)?,
            "--text" => request.text = true,
            "--png" => request.png = Some(PathBuf::from(take_value()?)),
            "-f" | "--follow" => request.follow = true,
            "--points" => request.points = count(take_value()?, MAX_VALUES as u32)? as usize,
            "-n" => request.newline = false,
            _ => {
                return Err(format!(
                    "unknown option {name} (stspark --help lists the options)"
                ));
            }
        }
        if value.is_some() {
            return Err(format!("{name} takes no value"));
        }
    }
    if let (Some(min), Some(max)) = (request.min, request.max)
        && min >= max
    {
        return Err(format!("--min ({min}) must be below --max ({max})"));
    }
    request.values = sparkline::parse_values(&numbers, false)?;
    if request.follow && !request.values.is_empty() {
        return Err(
            "--follow reads its numbers from standard input, not from the command line".to_string(),
        );
    }
    if request.follow && request.png.is_some() {
        return Err("--follow and --png do not go together".to_string());
    }
    Ok(Invocation::Draw(request))
}

/// A colour written as six hexadecimal digits, with or without a leading `#`.
fn parse_color(text: &str) -> Result<[u8; 3], String> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    let is_hex = digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_hexdigit());
    let value = u32::from_str_radix(digits, 16).ok().filter(|_| is_hex);
    let value = value.ok_or_else(|| format!("--color: \"{text}\" is not a colour like 5aa9e6"))?;
    Ok([(value >> 16) as u8, (value >> 8) as u8, value as u8])
}

/// The width in columns: as asked, or one column for every two values, between 4 and 40; as text,
/// one character for each value, up to 80.
fn columns_for(request: &Request, count: usize) -> u32 {
    let automatic = if request.text {
        (count as u32).clamp(1, 80)
    } else {
        (count.div_ceil(2) as u32).clamp(4, 40)
    };
    request.columns.unwrap_or(automatic)
}

/// A cell size the terminal gave, if believable, or the usual one.
fn believable(cell: Option<CellSize>) -> CellSize {
    let fits = |cell: &CellSize| {
        (1..=MAX_CELL_HEIGHT).contains(&cell.height) && (1..=MAX_CELL_HEIGHT).contains(&cell.width)
    };
    cell.filter(fits).unwrap_or(CellSize {
        width: DEFAULT_CELL_WIDTH,
        height: DEFAULT_CELL_HEIGHT,
    })
}

/// The chart for these values: the bytes to print (or, with `--png`, of the file). It ends with
/// no newline.
fn chart(
    request: &Request,
    values: &[f64],
    columns: u32,
    cell: CellSize,
) -> Result<Vec<u8>, String> {
    if request.text {
        return Ok(
            sparkline::text(values, columns as usize, request.min, request.max).into_bytes(),
        );
    }
    let options = SparkOptions {
        width: columns * cell.width,
        height: request.rows * cell.height,
        color: request.color,
        style: request.style,
        min: request.min,
        max: request.max,
    };
    let png = encode_png(&sparkline::render(values, &options))?;
    if request.png.is_some() {
        return Ok(png);
    }
    Ok(inline_image_sequence_in_cells(&png, columns, request.rows).into_bytes())
}

/// The values from standard input, all of it, at most [`MAX_VALUES`].
fn read_values(input: impl Read) -> Result<Vec<f64>, String> {
    let mut text = String::new();
    // Long enough for the most values with room for their digits, and no further.
    input
        .take(MAX_VALUES as u64 * 32)
        .read_to_string(&mut text)
        .map_err(|error| format!("could not read the numbers from standard input: {error}"))?;
    sparkline::parse_values(&text, false)
}

/// Draw again and again as numbers come, each chart over the one before.
///
/// The image is put in cells that are first cleared (ECH): a terminal may keep the pictures of
/// several images in a cell, and a chart with a transparent background would show through the
/// old one. The rows the chart needs are made first, so that the screen does not scroll under a
/// saved cursor position.
fn follow(
    request: &Request,
    input: impl BufRead,
    output: &mut impl Write,
    cell: CellSize,
) -> Result<(), String> {
    let columns = request.columns.unwrap_or(30);
    let failed = |error: std::io::Error| format!("could not print the chart: {error}");
    let mut values: std::collections::VecDeque<f64> = std::collections::VecDeque::new();
    let rows = request.rows;
    let mut started = false;
    for line in input.lines() {
        let line = line.map_err(|error| format!("could not read standard input: {error}"))?;
        let new = sparkline::parse_values(&line, true)?;
        if new.is_empty() {
            continue;
        }
        values.extend(new);
        while values.len() > request.points {
            values.pop_front();
        }
        let mut out = Vec::new();
        if !started {
            if rows > 1 {
                out.extend("\n".repeat(rows as usize - 1).into_bytes());
                out.extend(format!("\x1b[{}A", rows - 1).into_bytes());
            }
            // Save the cursor where the chart starts.
            out.extend(b"\x1b7");
            started = true;
        }
        out.extend(b"\x1b8");
        for row in 0..rows {
            if row > 0 {
                out.extend(b"\x1b[B");
            }
            out.extend(format!("\x1b[{columns}X").into_bytes());
        }
        out.extend(b"\x1b8");
        let values: Vec<f64> = values.iter().copied().collect();
        out.extend(chart(request, &values, columns, cell)?);
        output
            .write_all(&out)
            .and_then(|()| output.flush())
            .map_err(failed)?;
    }
    if started && request.newline {
        output
            .write_all(b"\n")
            .and_then(|()| output.flush())
            .map_err(failed)?;
    }
    Ok(())
}

fn run(args: &[String]) -> Result<(), String> {
    let request = match parse_args(args)? {
        Invocation::Help => {
            print!("{USAGE}");
            return Ok(());
        }
        Invocation::Draw(request) => request,
    };
    // The terminal is asked for its cell size only when a picture is drawn for it.
    let cell = || {
        if request.text || request.png.is_some() {
            believable(None)
        } else {
            believable(query_cell_size())
        }
    };
    if request.follow {
        let stdin = std::io::stdin();
        if stdin.is_terminal() {
            eprintln!("stspark: type numbers, Ctrl-D to end (stspark --help for the options)");
        }
        return follow(
            &request,
            stdin.lock(),
            &mut std::io::stdout().lock(),
            cell(),
        );
    }
    let values = if request.values.is_empty() {
        let stdin = std::io::stdin();
        if stdin.is_terminal() {
            eprintln!(
                "stspark: type the numbers, then Ctrl-D on a line of its own (stspark --help for the options)"
            );
        }
        read_values(stdin.lock())?
    } else {
        request.values.clone()
    };
    if values.is_empty() {
        return Err("no numbers to draw".to_string());
    }
    let mut output = chart(
        &request,
        &values,
        columns_for(&request, values.len()),
        cell(),
    )?;
    match &request.png {
        Some(path) => std::fs::write(path, output)
            .map_err(|error| format!("could not write {}: {error}", path.display())),
        None => {
            if request.newline {
                output.push(b'\n');
            }
            let mut stdout = std::io::stdout().lock();
            stdout
                .write_all(&output)
                .and_then(|()| stdout.flush())
                .map_err(|error| format!("could not print the chart: {error}"))
        }
    }
}

fn main() -> ExitCode {
    let args: Result<Vec<String>, _> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string())
        .collect();
    let result = match args {
        Ok(args) => run(&args),
        Err(_) => Err("the arguments must be valid UTF-8".to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("stspark: {}", printable(&message));
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine;

    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    fn request(words: &[&str]) -> Request {
        match parse_args(&args(words)) {
            Ok(Invocation::Draw(request)) => request,
            other => panic!("{words:?} did not parse: {other:?}"),
        }
    }

    const CELL: CellSize = CellSize {
        width: 9,
        height: 18,
    };

    /// Columns, rows and the PNG's pixel size of a printed inline image.
    fn image_in(output: &[u8]) -> (u32, u32, u32, u32) {
        let text = std::str::from_utf8(output).unwrap();
        let body = text
            .split("\x1b]1337;File=")
            .nth(1)
            .expect("an inline image");
        let (arguments, payload) = body.split_once(':').unwrap();
        let payload = payload.split('\x07').next().unwrap();
        let field = |name: &str| -> u32 {
            arguments
                .split(';')
                .find_map(|a| a.strip_prefix(name))
                .and_then(|n| n.parse().ok())
                .unwrap()
        };
        let png = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .unwrap();
        let reader = png::Decoder::new(&png[..]).read_info().unwrap();
        let info = reader.info();
        (field("width="), field("height="), info.width, info.height)
    }

    #[test]
    fn numbers_and_options_are_read_and_negative_numbers_are_numbers() {
        let r = request(&[
            "3", "-1", "4,1", "--bars", "--width", "12", "--rows=2", "--min", "-5", "-n",
        ]);
        assert_eq!(r.values, vec![3.0, -1.0, 4.0, 1.0]);
        assert_eq!(
            (r.style, r.columns, r.rows, r.min, r.newline),
            (Style::Bars, Some(12), 2, Some(-5.0), false)
        );
        assert_eq!(request(&["--color", "#ff8800"]).color, [0xff, 0x88, 0x00]);
        assert_eq!(
            request(&["--", "-5"]).values,
            vec![-5.0],
            "after -- every word is a number"
        );
    }

    #[test]
    fn mistakes_are_said() {
        let error = |words: &[&str]| parse_args(&args(words)).unwrap_err();
        assert_eq!(error(&["1", "x"]), "\"x\" is not a number");
        assert_eq!(
            error(&["--width", "0"]),
            "--width: \"0\" is not a whole number from 1 to 1000"
        );
        assert_eq!(
            error(&["--min", "3", "--max", "2"]),
            "--min (3) must be below --max (2)"
        );
        assert_eq!(
            error(&["-f", "1"]),
            "--follow reads its numbers from standard input, not from the command line"
        );
        assert_eq!(
            error(&["--frobnicate"]),
            "unknown option --frobnicate (stspark --help lists the options)"
        );
        assert_eq!(error(&["--bars=yes"]), "--bars takes no value");
    }

    #[test]
    fn the_width_follows_the_number_of_values_unless_given() {
        assert_eq!(columns_for(&Request::default(), 3), 4);
        assert_eq!(columns_for(&Request::default(), 21), 11);
        assert_eq!(columns_for(&Request::default(), 500), 40);
        assert_eq!(
            columns_for(
                &Request {
                    columns: Some(7),
                    ..Request::default()
                },
                500
            ),
            7
        );
        let text = Request {
            text: true,
            ..Request::default()
        };
        assert_eq!((columns_for(&text, 6), columns_for(&text, 500)), (6, 80), "a character for each value");
    }

    #[test]
    fn the_image_covers_whole_cells_of_the_terminal() {
        let r = Request {
            rows: 2,
            ..Request::default()
        };
        let output = chart(&r, &[1.0, 5.0, 2.0], 6, CELL).unwrap();
        assert_eq!(image_in(&output), (6, 2, 54, 36));
        assert!(!output.ends_with(b"\n"));
    }

    #[test]
    fn text_needs_no_terminal_and_png_is_a_file() {
        let text = Request {
            text: true,
            ..Request::default()
        };
        assert_eq!(
            chart(&text, &[1.0, 2.0, 3.0], 3, CELL).unwrap(),
            "▁▅█".as_bytes()
        );
        let png = Request {
            png: Some("x.png".into()),
            ..Request::default()
        };
        assert!(
            chart(&png, &[1.0, 2.0], 4, CELL)
                .unwrap()
                .starts_with(b"\x89PNG")
        );
    }

    #[test]
    fn follow_redraws_over_cleared_cells_and_keeps_the_latest_points() {
        let r = Request {
            follow: true,
            text: true,
            points: 3,
            columns: Some(5),
            ..Request::default()
        };
        let mut output = Vec::new();
        follow(&r, &b"cpu us\n1\n2 3\n\n9\n"[..], &mut output, CELL).unwrap();
        let output = String::from_utf8(output).unwrap();
        let draws: Vec<&str> = output.split("\x1b8\x1b[5X\x1b8").skip(1).collect();
        assert_eq!(draws, vec!["▅", "▁▅█", "▁▂█\n"], "{output:?}");
        assert!(output.starts_with("\x1b7"), "the place is saved first");
        let tall = Request { rows: 3, ..r };
        let mut output = Vec::new();
        follow(&tall, &b"1\n"[..], &mut output, CELL).unwrap();
        assert!(
            String::from_utf8(output)
                .unwrap()
                .starts_with("\n\n\x1b[2A\x1b7"),
            "room is made first"
        );
    }
}
