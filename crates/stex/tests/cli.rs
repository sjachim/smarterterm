//! The `stex` command as a user runs it: arguments in, bytes and an exit code out.
//!
//! None of these runs asks the terminal for its cell size (a display formula of a given size, a
//! PNG file and a failed formula do not need it), so they behave the same under `cargo test` in
//! a terminal and without one.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// Run `stex` with these arguments and this text on standard input.
fn stex(args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_stex"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// A file name of this test's own in cargo's directory for test files.
fn scratch_file(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("stex-{}-{name}", std::process::id()))
}

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

#[test]
fn a_formula_is_printed_as_an_inline_image_and_display_style_ends_the_line() {
    let run = stex(&["--display", "--size", "20", r"\frac{a}{b}"], "");
    assert!(run.status.success(), "{}", text(&run.stderr));
    assert_eq!(text(&run.stderr), "");
    let printed = text(&run.stdout);
    assert!(printed.starts_with("\x1b]1337;File=inline=1;width="), "{printed:?}");
    assert!(printed.ends_with("\x07\n"), "{printed:?}");
}

#[test]
fn the_formula_is_read_from_standard_input_when_not_given() {
    let from_stdin = stex(&["--display", "--size", "20"], "\\frac{a}{b}\n");
    let from_argument = stex(&["--display", "--size", "20", r"\frac{a}{b}"], "");
    assert!(from_stdin.status.success(), "{}", text(&from_stdin.stderr));
    assert_eq!(from_stdin.stdout, from_argument.stdout);
}

#[test]
fn a_mistake_in_the_tex_goes_to_stderr_with_exit_code_1_and_prints_nothing() {
    let run = stex(&[r"\frac{a}{b"], "");
    assert_eq!(run.status.code(), Some(1));
    assert_eq!(text(&run.stdout), "");
    assert_eq!(
        text(&run.stderr),
        "stex: TeX error at position 10: Unexpected end of input in a macro argument\n  \\frac{a}{b\n            ^\n"
    );

    let outcome = |run: &Output| (run.status.code(), text(&run.stdout).to_string(), text(&run.stderr).to_string());
    assert_eq!(outcome(&stex(&[], "")), (Some(1), String::new(), "stex: the formula is empty\n".into()));
    assert_eq!(outcome(&stex(&["--size"], "")), (Some(1), String::new(), "stex: --size needs a value\n".into()));
}

#[test]
fn png_option_writes_a_png_file_and_prints_nothing() {
    let file = scratch_file("formula.png");
    let run = stex(&["--png", file.to_str().unwrap(), "--color", "000000", "E = mc^2"], "");
    assert!(run.status.success(), "{}", text(&run.stderr));
    assert_eq!((text(&run.stdout), text(&run.stderr)), ("", ""));
    let written = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    assert!(written.starts_with(PNG_SIGNATURE) && written.len() > 200, "{} bytes", written.len());

    // A file that cannot be written is an error, and a failed formula leaves no file behind.
    let nowhere = stex(&["--png", "/nonexistent-directory/f.png", "x"], "");
    assert_eq!(nowhere.status.code(), Some(1));
    assert!(text(&nowhere.stderr).starts_with("stex: could not write /nonexistent-directory/f.png: "));
    let failed = stex(&["--png", file.to_str().unwrap(), r"\oops"], "");
    assert_eq!(failed.status.code(), Some(1));
    assert!(!file.exists());
}

#[test]
fn help_describes_the_options() {
    let run = stex(&["--help"], "");
    assert!(run.status.success());
    for word in ["Usage: stex", "--display", "--size PX", "--color RRGGBB", "--png FILE", "standard input"] {
        assert!(text(&run.stdout).contains(word), "{word}");
    }
}
