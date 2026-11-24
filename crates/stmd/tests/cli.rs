//! The `stmd` command as a user runs it: arguments in, bytes and an exit code out.
//!
//! Under `cargo test` standard output is a pipe, so these runs see what a pipe sees. None of
//! them asks the terminal for its cell size: where formulas are drawn the size is given with
//! `--cell-size`. So they behave the same in a terminal and without one.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// Run `stmd` with these arguments and this text on standard input.
fn stmd(args: &[&str], stdin: &[u8]) -> Output {
    stmd_in(args, stdin, &[])
}

/// The same, with these variables added to an environment that says nothing about colours.
fn stmd_in(args: &[&str], stdin: &[u8], environment: &[(&str, &str)]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_stmd"))
        .args(args)
        .env_remove("NO_COLOR")
        .env("TERM", "xterm-256color")
        .envs(environment.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A run that fails before it reads leaves nobody to write to; that is not the test's concern.
    let _ = child.stdin.take().unwrap().write_all(stdin);
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// What a successful run printed.
fn printed(args: &[&str], stdin: &str) -> String {
    let run = stmd(args, stdin.as_bytes());
    assert!(run.status.success(), "{}", text(&run.stderr));
    assert_eq!(text(&run.stderr), "");
    text(&run.stdout).to_string()
}

/// Exit code, standard output and standard error of a run.
fn outcome(args: &[&str]) -> (Option<i32>, String, String) {
    let run = stmd(args, b"");
    (run.status.code(), text(&run.stdout).to_string(), text(&run.stderr).to_string())
}

/// A file of this test's own in cargo's directory for test files.
fn scratch_file(name: &str, content: &[u8]) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("stmd-{}-{name}", std::process::id()));
    std::fs::write(&path, content).unwrap();
    path
}

const DOCUMENT: &str = "\
# Title

An *emphasis* and `code`, a [link](https://example.com/) and a formula $E = mc^2$.

- one
- two
";

#[test]
fn into_a_pipe_the_document_is_plain_text_wrapped_to_80_columns() {
    let output = printed(&[], DOCUMENT);
    assert_eq!(
        output,
        "\
Title
═════

An emphasis and `code`, a link (https://example.com/) and a formula $E = mc^2$.

• one
• two
"
    );
    let long = "word ".repeat(100);
    let output = printed(&[], &long);
    assert_eq!(output.lines().count(), 7);
    assert!(output.lines().all(|line| line.len() <= 80));
    assert!(!output.contains('\x1b'));
}

#[test]
fn width_option_sets_the_columns() {
    assert_eq!(
        printed(&["--width", "20"], "one two three four five six seven"),
        "one two three four\nfive six seven\n"
    );
    assert_eq!(printed(&["--width=12"], "---"), "────────────\n");
    // A width no layout can use is taken as the nearest one that it can.
    assert_eq!(printed(&["--width", "1"], "---"), "──────────\n");
}

#[test]
fn the_document_comes_from_a_file_or_from_standard_input() {
    let file = scratch_file("document.md", DOCUMENT.as_bytes());
    let from_file = printed(&[file.to_str().unwrap()], "ignored");
    std::fs::remove_file(&file).unwrap();
    assert_eq!(from_file, printed(&[], DOCUMENT));
    assert_eq!(from_file, printed(&["-"], DOCUMENT));
    assert_eq!(printed(&[], ""), "");
    // Bytes that are not UTF-8 are shown as such and the rest is still read.
    let run = stmd(&[], b"caf\xe9 *au lait*\n");
    assert!(run.status.success());
    assert_eq!(text(&run.stdout), "caf\u{fffd} au lait\n");
}

#[test]
fn color_always_styles_the_output_into_a_pipe_but_sends_no_images() {
    let output = printed(&["--color=always"], "# T\n\nSome *emphasis* and a [link](https://example.com/), $x$.\n");
    assert_eq!(
        output,
        "\x1b[1;38;2;125;207;255mT\x1b[0m\n\x1b[38;2;125;207;255m═══\x1b[0m\n\n\
         Some \x1b[3memphasis\x1b[0m and a \x1b]8;;https://example.com/\x1b\\\x1b[4;38;2;108;182;255mlink\x1b]8;;\x1b\\\x1b[0m, \
         \x1b[38;2;229;181;108;48;2;43;47;58m$x$\x1b[0m.\n"
    );
    // --light changes the colours. The command line outranks NO_COLOR and a dumb terminal.
    let light = "\x1b[1;38;2;0;92;168mT\x1b[0m\n\x1b[38;2;0;92;168m═══\x1b[0m\n";
    assert_eq!(printed(&["--color=always", "--light"], "# T"), light);
    let run = stmd_in(&["--color=always", "--light"], b"# T", &[("NO_COLOR", "1"), ("TERM", "dumb")]);
    assert_eq!(text(&run.stdout), light);
    // Colours switched off again: into a pipe that is plain text.
    assert_eq!(printed(&["--color=always", "--no-color"], "# T"), "T\n═══\n");
}

#[test]
fn formulas_are_inline_images_when_images_are_asked_for() {
    let args = ["--color=always", "--images=always", "--cell-size", "9x18"];
    let output = printed(&args, "Since $E = mc^2$.\n");
    let (before, rest) = output.split_once("\x1b]1337;File=inline=1;width=").expect("an inline image");
    assert_eq!(before, "Since ");
    let (image, after) = rest.split_once('\x07').expect("the image ends with BEL");
    assert!(image.contains(";height=1;preserveAspectRatio=0:iVBOR"), "{}", &image[..60]);
    assert_eq!(after, ".\n");
    // A larger cell makes a larger picture.
    let large = printed(&["--color=always", "--images=always", "--cell-size=18x36"], "Since $E = mc^2$.\n");
    assert!(large.len() > output.len() + 200, "{} and {}", output.len(), large.len());
    // Switched off, the source is shown; --no-images says the same.
    let source = "Since \x1b[38;2;229;181;108;48;2;43;47;58m$E = mc^2$\x1b[0m.\n";
    assert_eq!(printed(&["--color=always", "--images=always", "--no-images"], "Since $E = mc^2$.\n"), source);
    assert_eq!(printed(&["--color=always", "--images=never"], "Since $E = mc^2$.\n"), source);
    // Without escape sequences there is nothing to send an image with.
    assert_eq!(printed(&["--images=always"], "Since $E = mc^2$.\n"), "Since $E = mc^2$.\n");
}

#[test]
fn a_file_that_cannot_be_read_goes_to_stderr_with_exit_code_1() {
    assert_eq!(
        outcome(&["/nonexistent-directory/x.md"]),
        (
            Some(1),
            String::new(),
            "stmd: could not read /nonexistent-directory/x.md: No such file or directory (os error 2)\n".into()
        )
    );
    let (code, stdout, stderr) = outcome(&[env!("CARGO_TARGET_TMPDIR")]);
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(stderr.starts_with("stmd: could not read ") && stderr.contains("directory"), "{stderr}");
    // A name with control characters in it does not get them onto the terminal.
    let (code, _, stderr) = outcome(&["/nonexistent/\x1b[31mred\x07.md"]);
    assert_eq!(code, Some(1));
    assert!(stderr.starts_with("stmd: could not read /nonexistent/\u{fffd}[31mred\u{fffd}.md: "), "{stderr:?}");
}

#[test]
fn a_mistake_on_the_command_line_goes_to_stderr_with_exit_code_1() {
    let message = |text: &str| (Some(1), String::new(), format!("stmd: {text}\n"));
    assert_eq!(outcome(&["--bogus"]), message("unknown option --bogus (stmd --help lists the options)"));
    assert_eq!(outcome(&["--width"]), message("--width needs a value"));
    assert_eq!(outcome(&["--width", "wide"]), message("--width: \"wide\" is not a number of columns"));
    assert_eq!(outcome(&["--color=blue"]), message("--color: \"blue\" is not always, never or auto"));
    assert_eq!(outcome(&["--cell-size", "9"]), message("--cell-size: \"9\" is not a size in pixels like 9x18"));
    assert_eq!(outcome(&["a.md", "b.md"]), message("expected one file but got 2"));
}

#[test]
fn a_reader_that_stops_early_is_not_an_error() {
    // Far more than a pipe holds, to a reader that goes away at once (`stmd big.md | head`).
    let file = scratch_file("long.md", "A paragraph of some words.\n\n".repeat(40_000).as_bytes());
    let mut child = Command::new(env!("CARGO_BIN_EXE_stmd"))
        .arg(&file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let run = child.wait_with_output().unwrap();
    std::fs::remove_file(&file).unwrap();
    assert_eq!((run.status.code(), text(&run.stderr)), (Some(0), ""));
}

#[test]
fn help_describes_the_options() {
    let help = printed(&["--help"], "");
    for word in [
        "Usage: stmd",
        "FILE",
        "--width N",
        "--no-color",
        "--color=WHEN",
        "--no-images",
        "--cell-size WxH",
        "standard input",
    ] {
        assert!(help.contains(word), "{word}");
    }
    assert_eq!(printed(&["-h"], ""), help);
}
