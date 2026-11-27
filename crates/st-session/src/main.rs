//! `sthost`: runs one program in a session that outlives the window showing it.
//!
//! The terminal starts one of these per pane (see `st_session::launch`); it can be run by hand
//! as well. The process stays in the foreground of whoever started it and ends when the
//! program does, with the program's exit code.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use st_session::{Command, Host, HostConfig};

const USAGE: &str = "\
usage: sthost [OPTIONS] [--] PROGRAM [ARGS...]   run PROGRAM in a new session
       sthost list                               show the sessions that are alive
       sthost kill ID                            end a session's program

options:
  --id ID             the session's name (letters, digits, '-', '_'); default: p<process id>
  --rows N --cols N   size of the terminal until a client attaches (24 x 80)
  --pixels WxH        its size in pixels, for programs that draw images
  --scrollback N      rows of history kept, and sent to a client that attaches (10000)
  --linger-ms N       how long to stay after PROGRAM ended with nobody attached (10000)
  --cwd DIR           PROGRAM's working directory

The socket is $XDG_RUNTIME_DIR/smarterterm/sessions/ID.sock.";

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            eprintln!("sthost: {err:#}");
            ExitCode::from(1)
        }
    }
}

fn run(args: Vec<String>) -> Result<u8> {
    match args.first().map(String::as_str) {
        None | Some("-h" | "--help") => {
            println!("{USAGE}");
            Ok(if args.is_empty() { 2 } else { 0 })
        }
        Some("list") if args.len() == 1 => {
            for session in st_session::list()? {
                let state = match (session.exit_code, session.attached) {
                    (Some(code), _) => format!("exited {code}"),
                    (None, true) => "attached".into(),
                    (None, false) => "detached".into(),
                };
                println!("{}\t{}x{}\t{state}\t{}", session.id, session.cols, session.rows, session.command);
            }
            Ok(0)
        }
        Some("kill") if args.len() == 2 => {
            st_session::kill(&args[1])?;
            Ok(0)
        }
        Some(_) => host(args),
    }
}

fn host(args: Vec<String>) -> Result<u8> {
    let mut config = HostConfig::new(format!("p{}", std::process::id()), Command::new(""));
    let mut args = args.into_iter();
    let program = loop {
        let Some(arg) = args.next() else { bail!("no program to run\n{USAGE}") };
        let mut value = || args.next().ok_or_else(|| anyhow!("{arg} needs a value"));
        match arg.as_str() {
            "--id" => config.id = value()?,
            "--rows" => config.size.rows = number(&arg, &value()?)?,
            "--cols" => config.size.cols = number(&arg, &value()?)?,
            "--pixels" => {
                let value = value()?;
                let (width, height) = value.split_once('x').ok_or_else(|| anyhow!("--pixels wants WIDTHxHEIGHT"))?;
                (config.size.pixel_width, config.size.pixel_height) = (number(&arg, width)?, number(&arg, height)?);
            }
            "--scrollback" => config.scrollback = number(&arg, &value()?)?,
            "--linger-ms" => config.linger = Duration::from_millis(number(&arg, &value()?)?),
            "--cwd" => config.command.cwd = Some(PathBuf::from(value()?)),
            "--" => break args.next().ok_or_else(|| anyhow!("no program to run\n{USAGE}"))?,
            option if option.starts_with('-') => bail!("unknown option {option}\n{USAGE}"),
            _ => break arg,
        }
    };
    config.command.program = program;
    config.command.args = args.collect();

    // A session of its own: the host must not get the hang-up meant for the terminal it was
    // started from when that terminal closes. This fails when the host already leads a process
    // group, as it does when a shell runs it as a job; then it stays in the shell's session.
    nix::unistd::setsid().ok();

    let host = Host::start(config).context("starting the session")?;
    host.stop_on_signals().context("handling signals")?;
    let code = host.run()?;
    // An exit status is one byte; anything larger is still a failure.
    Ok(u8::try_from(code).unwrap_or(1))
}

fn number<T: std::str::FromStr>(option: &str, value: &str) -> Result<T> {
    value.parse().map_err(|_| anyhow!("{option} wants a number, not {value:?}"))
}
