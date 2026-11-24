//! `stex`: show a LaTeX formula inline in the terminal.
//!
//! The formula is rendered by `st-rich` and sent as an inline image in iTerm2's protocol
//! (OSC 1337), which smarterterm, WezTerm, iTerm2 and others display. The terminal itself needs
//! no change for this: to it, a formula is a small picture.

use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use st_rich::inline_image::{
    DEFAULT_CELL_HEIGHT, MAX_CELL_HEIGHT, encode_png, fit_to_rows, font_size_for_row, inline_image_sequence,
};
use st_rich::tty::{printable, query_cell_size};
use st_rich::{MAX_TEX_BYTES, MathError, MathOptions, render_math};

const USAGE: &str = "\
stex: show a LaTeX formula inline in the terminal

Usage: stex [--display] [--size PX] [--color RRGGBB] [--png FILE] ['TEX']

  TEX            the formula, without $…$ around it; read from standard input when not given.
                 Quote it for the shell: stex '\\frac{a}{b}'. Put -- before a formula that
                 starts with two dashes.
  --display      display style (large operators, limits above and below) and a line of its own;
                 without it the formula is set compactly, to sit inside a line of text
  --size PX      font size: the height of 1 em in pixels (default: fitted to the terminal's rows)
  --color RRGGBB colour of the formula (default: e6e6e6, light, for a dark terminal)
  --png FILE     write a PNG file with a transparent background instead of printing the image
  -h, --help     this text

The image is printed with the iTerm2 inline image protocol (OSC 1337).
";

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq)]
struct Request {
    display: bool,
    /// Font size in pixels per em; fitted to the terminal's rows when `None`.
    size: Option<f32>,
    color: [u8; 3],
    /// Write a PNG here instead of printing the image.
    png: Option<PathBuf>,
    /// The formula; read from standard input when `None`.
    tex: Option<String>,
}

#[derive(Debug, PartialEq)]
enum Invocation {
    Help,
    Render(Request),
}

fn parse_args(args: &[String]) -> Result<Invocation, String> {
    let mut request =
        Request { display: false, size: None, color: MathOptions::default().color, png: None, tex: None };
    let mut formulas: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        i += 1;
        if arg == "--" {
            // Everything after "--" is the formula, whatever it starts with.
            formulas.extend(args[i..].iter().map(String::as_str));
            break;
        }
        // Formulas often start with a minus sign (`-b \pm …`), so only words that look like
        // long options, and -h, are taken as options.
        let long_option = arg.strip_prefix("--").is_some_and(|name| name.starts_with(char::is_alphabetic));
        if !long_option && arg != "-h" {
            formulas.push(arg);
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
            "--display" => request.display = true,
            "--size" => {
                let text = take_value()?;
                let size: f32 =
                    text.parse().map_err(|_| format!("--size: \"{text}\" is not a number of pixels"))?;
                request.size = Some(size);
            }
            "--color" | "--colour" => request.color = parse_color(take_value()?)?,
            "--png" => request.png = Some(PathBuf::from(take_value()?)),
            _ => return Err(format!("unknown option {name} (stex --help lists the options)")),
        }
        if value.is_some() {
            return Err(format!("{name} takes no value"));
        }
    }
    match formulas.as_slice() {
        [] => {}
        [tex] => request.tex = Some(tex.to_string()),
        more => {
            return Err(format!(
                "expected one formula but got {} arguments; put the formula in single quotes",
                more.len()
            ));
        }
    }
    Ok(Invocation::Render(request))
}

/// A colour written as six hexadecimal digits, with or without a leading `#`.
fn parse_color(text: &str) -> Result<[u8; 3], String> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    // Checked by hand: the standard parser would also take a sign.
    let is_hex = digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_hexdigit());
    let value = u32::from_str_radix(digits, 16).ok().filter(|_| is_hex);
    let value = value.ok_or_else(|| format!("--color: \"{text}\" is not a colour like e6e6e6"))?;
    Ok([(value >> 16) as u8, (value >> 8) as u8, value as u8])
}

/// Everything a run prints or writes: the bytes of the PNG file when one was asked for,
/// otherwise the bytes to print on the terminal.
///
/// `cell_height` asks the terminal for the height of a text row in pixels. It is called at most
/// once, only when the answer is needed, and only after the formula is known to be valid: a
/// mistake in the TeX leaves the terminal untouched.
fn produce(request: &Request, tex: &str, cell_height: impl FnOnce() -> Option<u32>) -> Result<Vec<u8>, String> {
    let describe = |error: MathError| describe_error(&error, tex);
    let mut options = MathOptions {
        display: request.display,
        color: request.color,
        font_size: request.size.unwrap_or(font_size_for_row(DEFAULT_CELL_HEIGHT)),
        ..MathOptions::default()
    };
    let mut image = render_math(tex, &options).map_err(describe)?;
    if request.png.is_some() {
        // A file is the same on every terminal, so the terminal is not asked.
        return encode_png(&image);
    }

    // The row height sets the default font size, and where an inline formula sits in its row.
    if request.size.is_none() || !request.display {
        let believable = |height: &u32| (1..=MAX_CELL_HEIGHT).contains(height);
        let cell_height = cell_height().filter(believable).unwrap_or(DEFAULT_CELL_HEIGHT);
        if request.size.is_none() && font_size_for_row(cell_height) != options.font_size {
            options.font_size = font_size_for_row(cell_height);
            image = render_math(tex, &options).map_err(describe)?;
        }
        if !request.display {
            image = fit_to_rows(&image, cell_height);
        }
    }
    let mut output = inline_image_sequence(&encode_png(&image)?, image.width, image.height).into_bytes();
    if request.display {
        output.push(b'\n');
    }
    Ok(output)
}

/// The message for a failed formula. For a mistake in the TeX it shows the line with a marker
/// under the place where the engine noticed it.
fn describe_error(error: &MathError, tex: &str) -> String {
    let mut message = error.to_string();
    if let MathError::Parse { offset: Some(offset), .. } = error
        && let Some(before) = tex.get(..*offset)
    {
        let line_start = before.rfind('\n').map_or(0, |newline| newline + 1);
        let line = tex[line_start..].lines().next().unwrap_or("");
        let column = tex[line_start..*offset].chars().count();
        // A marker under a line that wraps would point at nothing.
        if line.chars().count() <= 100 {
            message.push_str(&format!("\n  {line}\n  {}^", " ".repeat(column)));
        }
    }
    message
}

/// The formula from standard input. Reads one byte more than the longest formula allowed and no
/// further: enough to know that it is too long, and a runaway pipe cannot fill the memory.
fn read_formula(input: impl Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    input
        .take(MAX_TEX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read the formula from standard input: {error}"))?;
    if bytes.len() > MAX_TEX_BYTES {
        return Err(format!("the formula on standard input is longer than {MAX_TEX_BYTES} bytes"));
    }
    String::from_utf8(bytes).map_err(|_| "the formula on standard input is not valid UTF-8".to_string())
}

fn run(args: &[String]) -> Result<(), String> {
    let request = match parse_args(args)? {
        Invocation::Help => {
            print!("{USAGE}");
            return Ok(());
        }
        Invocation::Render(request) => request,
    };
    let tex = match &request.tex {
        Some(tex) => tex.clone(),
        None => {
            let stdin = std::io::stdin();
            if stdin.is_terminal() {
                // Otherwise a bare `stex` looks as if it hangs.
                eprintln!("stex: type the formula, then Ctrl-D on a line of its own (stex --help for the options)");
            }
            read_formula(stdin.lock())?
        }
    };
    let output = produce(&request, tex.trim(), || query_cell_size().map(|cell| cell.height))?;
    match &request.png {
        Some(path) => {
            std::fs::write(path, output).map_err(|error| format!("could not write {}: {error}", path.display()))
        }
        None => {
            let mut stdout = std::io::stdout().lock();
            stdout
                .write_all(&output)
                .and_then(|()| stdout.flush())
                .map_err(|error| format!("could not print the image: {error}"))
        }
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
            eprintln!("stex: {}", printable(&message));
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use base64::Engine;
    use st_rich::RenderedMath;

    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    fn request(words: &[&str]) -> Request {
        match parse_args(&args(words)) {
            Ok(Invocation::Render(request)) => request,
            other => panic!("{words:?} did not parse as a formula to render: {other:?}"),
        }
    }

    fn usage_error(words: &[&str]) -> String {
        parse_args(&args(words)).unwrap_err()
    }

    /// What `stex` printed, taken apart.
    struct Printed {
        /// Size the escape sequence tells the terminal, in pixels.
        width: u32,
        height: u32,
        /// The PNG file carried in the sequence.
        png: Vec<u8>,
        /// Whatever follows the sequence.
        rest: String,
    }

    fn printed(output: &[u8]) -> Printed {
        let text = std::str::from_utf8(output).expect("the output is text");
        let body = text.strip_prefix("\x1b]1337;File=").expect("starts with OSC 1337 ; File=");
        let (body, rest) = body.split_once('\x07').expect("ends with BEL");
        let (arguments, payload) = body.split_once(':').expect("arguments, a colon, then the file");
        let arguments: Vec<&str> = arguments.split(';').collect();
        let pixels = |argument: &str, name: &str| -> u32 {
            let number = argument.strip_prefix(name).and_then(|rest| rest.strip_suffix("px"));
            number.and_then(|number| number.parse().ok()).unwrap_or_else(|| panic!("{argument} is not {name}<n>px"))
        };
        assert_eq!((arguments.len(), arguments[0], arguments[3]), (4, "inline=1", "preserveAspectRatio=0"));
        assert!(payload.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte)));
        Printed {
            width: pixels(arguments[1], "width="),
            height: pixels(arguments[2], "height="),
            png: base64::engine::general_purpose::STANDARD.decode(payload).expect("base64"),
            rest: rest.to_string(),
        }
    }

    /// Width, height and RGBA pixels of a PNG file.
    fn decode_png(png: &[u8]) -> (u32, u32, Vec<u8>) {
        let mut reader = png::Decoder::new(png).read_info().expect("a PNG file");
        let mut pixels = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((frame.color_type, frame.bit_depth), (png::ColorType::Rgba, png::BitDepth::Eight));
        pixels.truncate(frame.buffer_size());
        (frame.width, frame.height, pixels)
    }

    /// The first and the last row of a picture that have something in them.
    fn inked_rows(width: u32, pixels: &[u8]) -> (u32, u32) {
        let rows: Vec<u32> = pixels
            .chunks_exact(width as usize * 4)
            .enumerate()
            .filter(|(_, row)| row.as_chunks::<4>().0.iter().any(|px| px[3] >= 128))
            .map(|(y, _)| y as u32)
            .collect();
        (*rows.first().expect("the picture has ink"), *rows.last().unwrap())
    }

    /// How many pixels of a picture are exactly this red, green, blue, alpha.
    fn count_pixels(pixels: &[u8], wanted: [u8; 4]) -> usize {
        pixels.as_chunks::<4>().0.iter().filter(|px| **px == wanted).count()
    }

    #[test]
    fn options_and_formula_are_read_from_the_arguments() {
        assert_eq!(
            request(&["E = mc^2"]),
            Request { display: false, size: None, color: [0xe6, 0xe6, 0xe6], png: None, tex: Some("E = mc^2".into()) }
        );
        let all = Request {
            display: true,
            size: Some(21.5),
            color: [0x10, 0xa0, 0xff],
            png: Some("out/f.png".into()),
            tex: Some(r"\frac{a}{b}".into()),
        };
        assert_eq!(
            request(&["--display", "--size", "21.5", "--color", "10a0ff", "--png", "out/f.png", r"\frac{a}{b}"]),
            all
        );
        // In any order, with = and with British spelling.
        assert_eq!(request(&[r"\frac{a}{b}", "--png=out/f.png", "--colour=#10A0FF", "--size=21.5", "--display"]), all);
        // Without a formula it comes from standard input.
        assert_eq!(request(&["--display"]).tex, None);
        assert_eq!(parse_args(&args(&["x", "--help"])), Ok(Invocation::Help));
        assert_eq!(parse_args(&args(&["-h"])), Ok(Invocation::Help));
    }

    #[test]
    fn a_formula_may_start_with_a_minus_sign() {
        assert_eq!(request(&[r"-b \pm \sqrt{b^2 - 4ac}"]).tex.as_deref(), Some(r"-b \pm \sqrt{b^2 - 4ac}"));
        assert_eq!(request(&["--display", "-1"]).tex.as_deref(), Some("-1"));
        assert_eq!(request(&["--1"]).tex.as_deref(), Some("--1"));
        // After "--" nothing is an option.
        let after = request(&["--display", "--", "--size"]);
        assert_eq!((after.display, after.size, after.tex.as_deref()), (true, None, Some("--size")));
    }

    #[test]
    fn mistakes_on_the_command_line_are_explained() {
        assert_eq!(usage_error(&["--bogus", "x"]), "unknown option --bogus (stex --help lists the options)");
        assert_eq!(usage_error(&["x", "--size"]), "--size needs a value");
        assert_eq!(usage_error(&["--size", "big", "x"]), "--size: \"big\" is not a number of pixels");
        assert_eq!(usage_error(&["--display=yes", "x"]), "--display takes no value");
        assert_eq!(
            usage_error(&["a", "+", "b"]),
            "expected one formula but got 3 arguments; put the formula in single quotes"
        );
        for color in ["red", "fff", "e6e6e6e6", "gggggg", "+12345", "ąąą", ""] {
            assert_eq!(
                usage_error(&["--color", color, "x"]),
                format!("--color: \"{color}\" is not a colour like e6e6e6")
            );
        }
        // A size the renderer cannot use is its to refuse, in the same words for every caller.
        let too_big = produce(&request(&["--size", "9999", "x"]), "x", || None).unwrap_err();
        assert_eq!(too_big, "the font size must be between 4 and 512 pixels, not 9999");
    }

    #[test]
    fn the_output_is_an_inline_image_sequence_carrying_a_png_of_the_stated_size() {
        let output = produce(&request(&["E = mc^2"]), "E = mc^2", || Some(18)).unwrap();
        let printed = printed(&output);
        let (width, height, pixels) = decode_png(&printed.png);
        assert_eq!((printed.width, printed.height), (width, height));
        // One row of text tall, a few letters wide, light ink on nothing.
        assert_eq!(height, 18);
        assert!((40..80).contains(&width), "{width}");
        assert!(count_pixels(&pixels, [0xe6, 0xe6, 0xe6, 0xff]) > 0);
        assert!(count_pixels(&pixels, [0, 0, 0, 0]) > (width * height / 2) as usize);
        // An inline formula is followed by nothing: the text of the line goes on after it.
        assert_eq!(printed.rest, "");
    }

    #[test]
    fn display_style_gets_a_line_of_its_own() {
        let tex = r"\sum_{k=1}^{n} k^2";
        let display = printed(&produce(&request(&["--display", tex]), tex, || Some(18)).unwrap());
        let inline = printed(&produce(&request(&[tex]), tex, || Some(18)).unwrap());
        assert_eq!(display.rest, "\n");
        assert_eq!(decode_png(&display.png).1, display.height);
        // Limits above and below the sign: taller than the inline form, and not padded to rows.
        assert!(display.height > 36 && !display.height.is_multiple_of(18), "{}", display.height);
        assert!(inline.height == 18 || inline.height == 36, "{}", inline.height);
    }

    #[test]
    fn colour_and_size_options_reach_the_picture() {
        let tex = "E = mc^2";
        let plain = printed(&produce(&request(&["--display", tex]), tex, || Some(18)).unwrap());
        let words = ["--display", "--size", "28", "--color", "ff8000", tex];
        let styled = printed(&produce(&request(&words), tex, || Some(18)).unwrap());
        // The default is 14 pixels per em in an 18-pixel row; 28 is twice that.
        assert!(styled.width.abs_diff(2 * plain.width) <= 4, "{} and {}", plain.width, styled.width);
        let (_, _, pixels) = decode_png(&styled.png);
        assert!(count_pixels(&pixels, [0xff, 0x80, 0x00, 0xff]) > 20);
        assert_eq!(count_pixels(&pixels, [0xe6, 0xe6, 0xe6, 0xff]), 0);
    }

    #[test]
    fn the_formula_is_sized_to_the_terminals_rows() {
        let tex = "E = mc^2";
        let small = printed(&produce(&request(&[tex]), tex, || Some(18)).unwrap());
        let large = printed(&produce(&request(&[tex]), tex, || Some(36)).unwrap());
        assert_eq!((small.height, large.height), (18, 36));
        assert!(large.width.abs_diff(2 * small.width) <= 4, "{} and {}", small.width, large.width);
        assert_eq!((font_size_for_row(18), font_size_for_row(36), font_size_for_row(20)), (14.0, 28.0, 16.0));
        // Rows too small or too large for any font still give a size the renderer accepts.
        assert_eq!((font_size_for_row(1), font_size_for_row(100_000)), (4.0, 512.0));
    }

    #[test]
    fn rows_are_taken_as_18_pixels_when_the_terminal_does_not_say() {
        let tex = "E = mc^2";
        let assumed = produce(&request(&[tex]), tex, || Some(18)).unwrap();
        assert_eq!(produce(&request(&[tex]), tex, || None).unwrap(), assumed);
        assert_eq!(produce(&request(&[tex]), tex, || Some(0)).unwrap(), assumed);
        // An answer that cannot be true is no answer; it must not size the image.
        assert_eq!(produce(&request(&[tex]), tex, || Some(u32::MAX)).unwrap(), assumed);
        assert_eq!(printed(&produce(&request(&[tex]), tex, || Some(1024)).unwrap()).height, 1024);
    }

    #[test]
    fn a_mistake_in_the_tex_is_reported_before_the_terminal_is_touched() {
        let asked = Cell::new(false);
        let tex = r"\frac{a}{b";
        let error = produce(&request(&[tex]), tex, || {
            asked.set(true);
            Some(18)
        })
        .unwrap_err();
        assert_eq!(
            error,
            "TeX error at position 10: Unexpected end of input in a macro argument\n  \\frac{a}{b\n            ^"
        );
        assert!(!asked.get());
        assert_eq!(produce(&request(&["   "]), "", || unreachable!()).unwrap_err(), "the formula is empty");
    }

    #[test]
    fn the_terminal_is_asked_only_when_its_answer_matters() {
        let never = || -> Option<u32> { panic!("the terminal was asked") };
        // A file is the same everywhere; a display formula of a given size needs no row height.
        produce(&request(&["--png", "f.png", "x"]), "x", never).unwrap();
        produce(&request(&["--display", "--size", "20", "x"]), "x", never).unwrap();

        // An inline formula of a given size is still placed in its row.
        let asked = Cell::new(0);
        let count = || {
            asked.set(asked.get() + 1);
            Some(24)
        };
        let output = produce(&request(&["--size", "10", "x"]), "x", count).unwrap();
        assert_eq!((asked.get(), printed(&output).height), (1, 24));
    }

    #[test]
    fn png_option_gives_the_bare_formula_as_a_png_file() {
        let tex = r"\frac{a}{b}";
        let file = produce(&request(&["--png", "f.png", "--display", "--size", "20", tex]), tex, || None).unwrap();
        let (width, height, pixels) = decode_png(&file);
        let options = MathOptions { display: true, font_size: 20.0, ..MathOptions::default() };
        let direct = render_math(tex, &options).unwrap();
        assert_eq!((width, height, pixels), (direct.width, direct.height, direct.rgba));
        // Not padded to rows, even for an inline formula.
        let inline = produce(&request(&["--png", "f.png", "x"]), "x", || None).unwrap();
        assert!(decode_png(&inline).1 < 18);
    }

    /// Where a formula goes inside its rows is for `st_rich::inline_image::fit_to_rows` to decide
    /// and to test; this is the whole way, from the TeX to the picture that is printed.
    #[test]
    fn an_inline_formula_is_put_on_the_text_baseline_of_its_row() {
        // Taller than a row: whole rows, so that the text goes on in the last one.
        let tall = RenderedMath { width: 1, height: 40, rgba: vec![7; 40 * 4], baseline: 30.0 };
        assert_eq!((fit_to_rows(&tall, 18).height, fit_to_rows(&tall, 18).baseline), (54, 44.0));

        // With a real formula: the letters of "x" stand within a pixel of the text baseline.
        let output = printed(&produce(&request(&["x"]), "x", || Some(18)).unwrap());
        let (width, _, pixels) = decode_png(&output.png);
        let (_, bottom) = inked_rows(width, &pixels);
        assert!((bottom as f32 + 1.0 - 14.4).abs() <= 1.0, "ink ends in row {bottom}");
    }

    #[test]
    fn a_tex_error_shows_the_line_and_marks_the_place() {
        let parse = |offset| MathError::Parse { message: "Oops".into(), offset };
        assert_eq!(
            describe_error(&parse(Some(4)), r"a + \oops"),
            "TeX error at position 4: Oops\n  a + \\oops\n      ^"
        );
        // In the middle of several lines: only the line concerned.
        let lines = "a &= b \\\\\nc &= \\oops \\\\\ne &= f";
        assert_eq!(
            describe_error(&parse(Some(15)), lines),
            "TeX error at position 15: Oops\n  c &= \\oops \\\\\n       ^"
        );
        // Letters of more than one byte still count as one column.
        assert_eq!(
            describe_error(&parse(Some(8)), "żółw \\x"),
            "TeX error at position 8: Oops\n  żółw \\x\n       ^"
        );
        // No position, a position that is not in the text or inside a letter, a line too long to
        // mark: the message alone.
        assert_eq!(describe_error(&parse(None), "x"), "TeX error: Oops");
        assert_eq!(describe_error(&parse(Some(99)), "x"), "TeX error at position 99: Oops");
        assert_eq!(describe_error(&parse(Some(1)), "ż"), "TeX error at position 1: Oops");
        assert_eq!(describe_error(&parse(Some(150)), &"x".repeat(200)), "TeX error at position 150: Oops");
        assert_eq!(describe_error(&MathError::Empty, "x"), "the formula is empty");
    }

    #[test]
    fn formula_from_standard_input_is_text_of_bounded_length() {
        assert_eq!(read_formula(&b"x^2\n"[..]), Ok("x^2\n".to_string()));
        assert_eq!(read_formula("zażółć".as_bytes()), Ok("zażółć".to_string()));
        assert_eq!(read_formula(&b""[..]), Ok(String::new()));
        assert_eq!(read_formula(&b"\xff\xfe"[..]), Err("the formula on standard input is not valid UTF-8".into()));
        assert!(read_formula(&vec![b'x'; MAX_TEX_BYTES][..]).is_ok());
        // An endless input is given up on after one byte too many.
        assert_eq!(
            read_formula(std::io::repeat(b'x')),
            Err("the formula on standard input is longer than 16384 bytes".into())
        );
    }
}
