//! `sthost`: runs one program in a session that outlives the window showing it.
//!
//! The terminal starts one of these per pane (see `st_session::launch`); it can be run by hand
//! as well. The process stays in the foreground of whoever started it and ends when the
//! program does, with the program's exit code.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use st_session::{Command, Host, HostConfig};

const USAGE: &str = "\
usage: sthost [OPTIONS] [--] PROGRAM [ARGS...]   run PROGRAM in a new session
       sthost list                               show the sessions that are alive
       sthost kill ID                            end a session's program
       sthost on-host attach ID [--rows N] [--cols N] [--scrollback N]
       sthost on-host list | kill ID | version   (for smarterterm, at the end of ssh; below)

options:
  --id ID             the session's name (letters, digits, '-', '_'); default: p<process id>
  --rows N --cols N   size of the terminal until a client attaches (24 x 80)
  --pixels WxH        its size in pixels, for programs that draw images
  --scrollback N      rows of history kept, and sent to a client that attaches (10000)
  --linger-ms N       how long to stay after PROGRAM ended with nobody attached (10000)
  --cwd DIR           PROGRAM's working directory
  --sessions-dir DIR  where the session's socket goes, instead of the place below

The socket is $XDG_RUNTIME_DIR/smarterterm/sessions/ID.sock.

`sthost on-host` is what smarterterm runs on a machine it reaches over SSH. `attach` connects
its standard input and output to the session ID, which is started if it is not there (the
user's login shell, in the home directory): smarterterm speaks to the session through them.
These sessions have their sockets in ~/.local/state/smarterterm/sessions, which stays when the
connection goes.";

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
        Some("on-host") => on_host(&args[1..]),
        Some(_) => host(args),
    }
}

fn host(args: Vec<String>) -> Result<u8> {
    let mut config = HostConfig::new(format!("p{}", std::process::id()), Command::new(""));
    let mut sessions_dir = None;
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
            "--sessions-dir" => sessions_dir = Some(PathBuf::from(value()?)),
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

    let host = match sessions_dir {
        Some(dir) => {
            let socket = st_session::socket_in(&dir, &config.id)?;
            Host::start_at(config, socket)
        }
        None => Host::start(config),
    }
    .context("starting the session")?;
    host.stop_on_signals().context("handling signals")?;
    let code = host.run()?;
    // An exit status is one byte; anything larger is still a failure.
    Ok(u8::try_from(code).unwrap_or(1))
}

/// What tells one build of this program from another to whoever installs it on a host.
fn version() -> String {
    format!("sthost {} protocol {}", env!("CARGO_PKG_VERSION"), st_session::protocol::VERSION)
}

/// `sthost on-host ...`: the sessions of a machine reached over SSH.
fn on_host(args: &[String]) -> Result<u8> {
    let dir = st_session::on_host_dir().ok_or_else(|| anyhow!("HOME is not set, so there is no place for the sessions"))?;
    match args.first().map(String::as_str) {
        Some("version") if args.len() == 1 => {
            println!("{}", version());
            Ok(0)
        }
        Some("list") if args.len() == 1 => {
            // One line per session, for a program to read: the name, its size, whether a
            // window shows it, and what runs in it.
            for session in st_session::list_in(&dir)? {
                if session.exit_code.is_none() {
                    println!("{}\t{}x{}\t{}\t{}", session.id, session.cols, session.rows, if session.attached { "attached" } else { "detached" }, session.command);
                }
            }
            Ok(0)
        }
        Some("kill") if args.len() == 2 => {
            st_session::kill_at(&st_session::socket_in(&dir, &args[1])?)?;
            Ok(0)
        }
        Some("attach") if args.len() >= 2 => {
            let id = &args[1];
            let socket = st_session::socket_in(&dir, id)?;
            if st_session::info_at(&socket).is_err() {
                start_on_host(&dir, id, &socket, &args[2..])?;
            }
            let stream = UnixStream::connect(&socket).with_context(|| format!("no session host at {}", socket.display()))?;
            relay(stream)?;
            Ok(0)
        }
        _ => bail!("usage: sthost on-host attach ID [--rows N] [--cols N] [--scrollback N] | list | kill ID | version"),
    }
}

/// Start the session `id` on this machine: the user's login shell in the home directory,
/// under a host of its own that stays when whoever asked has gone.
fn start_on_host(dir: &Path, id: &str, socket: &Path, sizes: &[String]) -> Result<()> {
    let shell = std::env::var("SHELL").ok().filter(|shell| shell.starts_with('/')).unwrap_or_else(|| "/bin/sh".into());
    let mut host = std::process::Command::new(std::env::current_exe().context("finding this program")?);
    host.arg("--id").arg(id).arg("--sessions-dir").arg(dir);
    // The sizes are passed on as they came; the host checks them.
    for pair in sizes.chunks(2) {
        match pair {
            [option, value] if ["--rows", "--cols", "--scrollback"].contains(&option.as_str()) => {
                host.arg(option).arg(value);
            }
            _ => bail!("unknown option {}", pair[0]),
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        host.arg("--cwd").arg(home);
    }
    host.arg("--").arg(&shell).arg("-l");
    // Nothing of the connection this was asked over is kept: the host outlives it.
    host.current_dir("/").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    st_pty::inherit_only_stdio(&mut host);
    let mut child = host.spawn().context("starting the session's host")?;
    let started = Instant::now();
    loop {
        if st_session::info_at(socket).is_ok() {
            // The host is not waited for: it is its own from here on.
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            bail!("the session's host ended before the session was ready ({status})");
        }
        if started.elapsed() >= Duration::from_secs(10) {
            child.kill().ok();
            bail!("the session's host did not answer within 10 seconds");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Carry bytes between this program's standard input and output and a session's host until
/// either side closes. The session stays: to its host, the end of the input is a client that
/// went away.
fn relay(stream: UnixStream) -> Result<()> {
    let mut to_host = stream.try_clone()?;
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            match input.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if to_host.write_all(&buffer[..read]).is_err() {
                        break;
                    }
                }
            }
        }
        // Whoever was at the other end has gone: leave at once, the host notices the same.
        std::process::exit(0);
    });
    let mut from_host = stream;
    let mut output = std::io::stdout().lock();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        match from_host.read(&mut buffer) {
            Ok(0) | Err(_) => return Ok(()),
            Ok(read) => {
                output.write_all(&buffer[..read])?;
                output.flush()?;
            }
        }
    }
}

fn number<T: std::str::FromStr>(option: &str, value: &str) -> Result<T> {
    value.parse().map_err(|_| anyhow!("{option} wants a number, not {value:?}"))
}
