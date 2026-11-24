//! `stex`: show a LaTeX formula inline in the terminal.
//!
//! The formula is rendered by `st-rich` and sent as an inline image in iTerm2's protocol
//! (OSC 1337), which smarterterm, WezTerm, iTerm2 and others display. The terminal itself needs
//! no change for this: to it, a formula is a small picture.

use std::fs::{File, OpenOptions};
use std::io::{IsTerminal, Read, Write};
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use base64::Engine;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::termios::{LocalFlags, SetArg, SpecialCharacterIndices, tcgetattr, tcsetattr};
use st_rich::{FONT_SIZE_RANGE, MAX_TEX_BYTES, MathError, MathOptions, RenderedMath, render_math};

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

/// Row height assumed when the terminal does not say, in pixels.
const DEFAULT_CELL_HEIGHT: u32 = 18;

/// The tallest row a terminal is believed to have, in pixels. An answer beyond this is taken
/// for a mistake: the image is padded to whole rows, and must not be padded to gigabytes.
const MAX_CELL_HEIGHT: u32 = 1024;

/// How long to wait for the terminal's answer about its cell size. A terminal on the same
/// machine answers within a few milliseconds; this is for the ones that never do.
const QUERY_TIMEOUT: Duration = Duration::from_millis(200);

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

/// The font size that makes a plain formula about as tall as the text of a row. The spike that
/// chose the engine measured it: at 0.78 of the row height, formulas such as `E = mc^2` are 12
/// to 15 pixels tall in an 18-pixel row.
fn font_size_for_row(cell_height: u32) -> f32 {
    (cell_height as f32 * 0.78).round().clamp(*FONT_SIZE_RANGE.start(), *FONT_SIZE_RANGE.end())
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

/// Pad an inline formula to whole rows so that it sits on the baseline of the text around it.
///
/// A terminal places an image with its top edge at the top of the cursor's row and leaves the
/// cursor on the image's last row. A formula 13 pixels tall would hang from the top of an
/// 18-pixel row, above the line of the text. So the image is made as tall as the rows it
/// occupies anyway, and the formula is moved down inside it until its baseline is as close as it
/// can get to the text baseline of the last row. Where a terminal's text baseline is, it does
/// not say; four fifths of the way down the row is right for the usual monospace fonts.
///
/// Rows are never added: a formula that fits in one row stays in one row.
fn fit_to_rows(image: &RenderedMath, cell_height: u32) -> RenderedMath {
    let cell_height = cell_height.max(1);
    let rows = image.height.div_ceil(cell_height).max(1);
    let Some(free) = (rows * cell_height).checked_sub(image.height).filter(|free| *free > 0) else {
        return image.clone();
    };
    let text_baseline = ((rows - 1) * cell_height) as f32 + cell_height as f32 * 0.8;
    let top = (text_baseline - image.baseline).round().clamp(0.0, free as f32) as u32;

    let row_bytes = image.width as usize * 4;
    let mut rgba = vec![0u8; row_bytes * (rows * cell_height) as usize];
    let start = row_bytes * top as usize;
    rgba[start..start + image.rgba.len()].copy_from_slice(&image.rgba);
    RenderedMath { width: image.width, height: rows * cell_height, rgba, baseline: image.baseline + top as f32 }
}

fn encode_png(image: &RenderedMath) -> Result<Vec<u8>, String> {
    let failed = |error: png::EncodingError| format!("could not encode the image: {error}");
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(failed)?;
    writer.write_image_data(&image.rgba).map_err(failed)?;
    writer.finish().map_err(failed)?;
    Ok(bytes)
}

/// The escape sequence that shows a PNG at the cursor: iTerm2's inline image protocol.
///
/// The size is given in pixels, and is the size of the PNG, so that the terminal shows the image
/// as rendered. `preserveAspectRatio=0` says to take both numbers as they are: by default a
/// terminal works the height out again from the width and the aspect ratio, and wezterm-term
/// (smarterterm's emulator) does that in single precision and rounds down, which for some sizes
/// (55 x 27, for one) gives a pixel less and a formula blurred by rescaling.
fn inline_image_sequence(png: &[u8], width: u32, height: u32) -> String {
    let payload = base64::engine::general_purpose::STANDARD.encode(png);
    format!("\x1b]1337;File=inline=1;width={width}px;height={height}px;preserveAspectRatio=0:{payload}\x07")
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

/// Text that is safe to print on a terminal: the formula may come from anywhere, and parts of
/// it are quoted in error messages. Control characters other than the line break are replaced.
fn printable(text: &str) -> String {
    text.chars().map(|c| if c.is_control() && c != '\n' { '\u{fffd}' } else { c }).collect()
}

/// Ask the terminal we are running in for the height of a text row in pixels.
///
/// Sends `CSI 16 t` (report the cell size) followed by `CSI c` (report device attributes). Every
/// terminal answers the second, so a terminal that does not know the first is recognised by its
/// second answer arriving alone, without waiting for the timeout. Both answers are read here so
/// that they do not end up as typed input in the shell.
fn query_cell_height() -> Option<u32> {
    let tty = OpenOptions::new().read(true).write(true).open("/dev/tty").ok()?;
    // A background job that reads from or reconfigures the terminal is stopped by the kernel.
    if nix::unistd::tcgetpgrp(&tty).ok()? != nix::unistd::getpgrp() {
        return None;
    }
    // The answer is not a line and must not be echoed: switch line editing and echo off for
    // the moment of the exchange.
    let saved = tcgetattr(&tty).ok()?;
    let mut quiet = saved.clone();
    quiet.local_flags.remove(LocalFlags::ICANON | LocalFlags::ECHO);
    quiet.control_chars[SpecialCharacterIndices::VMIN as usize] = 0;
    quiet.control_chars[SpecialCharacterIndices::VTIME as usize] = 0;
    tcsetattr(&tty, SetArg::TCSANOW, &quiet).ok()?;
    let reply = exchange(&tty, b"\x1b[16t\x1b[c", QUERY_TIMEOUT);
    let _ = tcsetattr(&tty, SetArg::TCSANOW, &saved);
    cell_height_from_reply(&reply)
}

/// Write `query` to the terminal and collect what comes back until the device attributes
/// report has arrived or the time is up.
fn exchange(mut tty: &File, query: &[u8], timeout: Duration) -> Vec<u8> {
    let mut reply = Vec::new();
    if tty.write_all(query).is_err() {
        return reply;
    }
    let deadline = Instant::now() + timeout;
    let mut chunk = [0u8; 64];
    while !has_device_attributes(&reply) {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(left) = PollTimeout::try_from(left) else { break };
        let mut fds = [PollFd::new(tty.as_fd(), PollFlags::POLLIN)];
        match poll(&mut fds, left) {
            Ok(ready) if ready > 0 => match tty.read(&mut chunk) {
                Ok(count) if count > 0 => reply.extend_from_slice(&chunk[..count]),
                _ => break,
            },
            // A signal (the window was resized, say) cut the wait short: wait for the rest.
            Err(nix::errno::Errno::EINTR) => continue,
            // Nothing within the time, or the wait failed: go on without an answer.
            _ => break,
        }
    }
    reply
}

/// Whether the terminal's device attributes report (`CSI ? … c`) is in `reply`.
fn has_device_attributes(reply: &[u8]) -> bool {
    let start = reply.windows(3).position(|window| window == b"\x1b[?");
    start.is_some_and(|start| reply[start..].contains(&b'c'))
}

/// The cell height out of the terminal's answer to `CSI 16 t`, which is `CSI 6 ; height ; width t`.
/// `None` if the answer is not there or the terminal reports a height of zero (it does not know).
fn cell_height_from_reply(reply: &[u8]) -> Option<u32> {
    let start = reply.windows(4).position(|window| window == b"\x1b[6;")? + 4;
    let report = &reply[start..];
    let end = report.iter().position(|byte| *byte == b't')?;
    let mut fields = std::str::from_utf8(&report[..end]).ok()?.split(';');
    let height: u32 = fields.next()?.parse().ok()?;
    let _width: u32 = fields.next()?.parse().ok()?;
    (fields.next().is_none() && height > 0).then_some(height)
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
    let output = produce(&request, tex.trim(), query_cell_height)?;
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

    #[test]
    fn an_inline_formula_is_put_on_the_text_baseline_of_its_row() {
        // 10 pixels tall with the baseline 8 from the top, in an 18-pixel row whose text
        // baseline is at 14.4: moved down by 6.
        let small = RenderedMath { width: 2, height: 10, rgba: vec![7; 2 * 10 * 4], baseline: 8.0 };
        let fitted = fit_to_rows(&small, 18);
        assert_eq!((fitted.width, fitted.height, fitted.baseline), (2, 18, 14.0));
        let row = 2 * 4;
        assert!(fitted.rgba[..6 * row].iter().all(|byte| *byte == 0), "transparent above");
        assert!(fitted.rgba[6 * row..16 * row].iter().all(|byte| *byte == 7), "the formula");
        assert!(fitted.rgba[16 * row..].iter().all(|byte| *byte == 0), "transparent below");

        // No room to go down far enough: as far as it goes, and never a second row.
        let deep = RenderedMath { width: 1, height: 16, rgba: vec![7; 16 * 4], baseline: 8.0 };
        assert_eq!((fit_to_rows(&deep, 18).height, fit_to_rows(&deep, 18).baseline), (18, 10.0));
        // Higher than the row above its baseline: it stays at the top.
        let high = RenderedMath { width: 1, height: 17, rgba: vec![7; 17 * 4], baseline: 16.0 };
        assert_eq!((fit_to_rows(&high, 18).height, fit_to_rows(&high, 18).baseline), (18, 16.0));
        // Exactly a row: nothing to do.
        let exact = RenderedMath { width: 1, height: 18, rgba: vec![7; 18 * 4], baseline: 12.0 };
        assert_eq!(fit_to_rows(&exact, 18), exact);
        // Taller than a row: whole rows, with the baseline in the last one, where the cursor
        // is left and the text goes on.
        let tall = RenderedMath { width: 1, height: 40, rgba: vec![7; 40 * 4], baseline: 30.0 };
        let fitted = fit_to_rows(&tall, 18);
        assert_eq!((fitted.height, fitted.baseline), (54, 44.0));
        assert_eq!(fitted.rgba.len(), 54 * 4);

        // And with a real formula: the letters of "x" stand within a pixel of the text baseline.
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
    fn control_characters_in_a_message_do_not_reach_the_terminal() {
        assert_eq!(
            printable("got '\x1b[31m\x07\0' here\n  x\n  ^"),
            "got '\u{fffd}[31m\u{fffd}\u{fffd}' here\n  x\n  ^"
        );
        assert_eq!(printable("zażółć \\frac{a}{b} 你好"), "zażółć \\frac{a}{b} 你好");
    }

    #[test]
    fn cell_height_is_read_from_the_terminals_answer() {
        // The answer to CSI 16 t is CSI 6 ; height ; width t, here followed by the device attributes.
        assert_eq!(cell_height_from_reply(b"\x1b[6;18;9t\x1b[?65;4;6;18;22c"), Some(18));
        assert_eq!(cell_height_from_reply(b"\x1b[6;40;20t"), Some(40));
        // Typed-ahead keys may arrive around it.
        assert_eq!(cell_height_from_reply(b"ls\r\x1b[6;21;10t\x1b[?62c"), Some(21));
        // A terminal that does not know the question answers only the second one.
        assert_eq!(cell_height_from_reply(b"\x1b[?1;2c"), None);
        assert_eq!(cell_height_from_reply(b""), None);
        // Half an answer, a height of zero, something else entirely.
        let unusable: [&[u8]; 9] = [
            b"\x1b[6;18",
            b"\x1b[6;18;9",
            b"\x1b[6;0;0t",
            b"\x1b[6;;t",
            b"\x1b[6;18t",
            b"\x1b[6;1;2;3t",
            b"\x1b[4;600;800t",
            b"\x1b[6;-18;9t",
            b"\x1b[6;99999999999;9t",
        ];
        for reply in unusable {
            assert_eq!(cell_height_from_reply(reply), None, "{:?}", String::from_utf8_lossy(reply));
        }
    }

    #[test]
    fn reading_stops_when_the_device_attributes_have_arrived() {
        assert!(has_device_attributes(b"\x1b[6;18;9t\x1b[?65;4c"));
        assert!(has_device_attributes(b"\x1b[?1;2c"));
        // Not yet complete, or only the first answer.
        assert!(!has_device_attributes(b"\x1b[6;18;9t\x1b[?65;4"));
        assert!(!has_device_attributes(b"\x1b[6;18;9t"));
        assert!(!has_device_attributes(b"c"));
        assert!(!has_device_attributes(b""));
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
