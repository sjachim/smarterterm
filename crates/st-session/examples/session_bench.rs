//! Measures what a session host costs: how long attaching to a session with a full history
//! takes and how large its snapshot is, and how fast program output gets through a host and
//! a client compared with an emulator fed directly.
//!
//! Run: `cargo run --release -p st-session --example session_bench` (add `quick` for a
//! tenth of the data). The host runs in this process, on threads of its own; the programs are
//! `cat` and `sh` on real PTYs. Files and the socket go to a directory under the temporary
//! directory that is removed at the end.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use st_core::{Emulator, GridSize};
use st_session::{Command, Event, Host, HostConfig, PtyGeometry, Session};

const ROWS: u16 = 50;
const COLS: u16 = 200;

fn emulator() -> Emulator {
    Emulator::new(GridSize::new(ROWS.into(), COLS.into()), Box::new(std::io::sink()))
}

/// The kinds of output `st-core`'s `throughput` example feeds, as files for `cat`. Lines end
/// in a line feed alone: the PTY adds the carriage return, as it does for any program.
fn patterns(total: usize) -> Vec<(&'static str, Vec<u8>)> {
    let fill = |unit: String| {
        let mut bytes = Vec::with_capacity(total + unit.len());
        while bytes.len() < total {
            bytes.extend_from_slice(unit.as_bytes());
        }
        bytes
    };
    vec![
        ("short ASCII lines", fill((0..2000).map(|i| format!("{i}\n")).collect())),
        ("long ASCII lines", fill(format!("{}\n", "the quick brown fox jumps over the lazy dog ".repeat(4)).repeat(200))),
        (
            "24-bit colour changes",
            fill(
                (0..2000)
                    .map(|i| format!("\x1b[38;2;{};{};{}mword{i}\x1b[0m \x1b[1;32mok\x1b[0m\n", i % 256, (i * 7) % 256, 90))
                    .collect(),
            ),
        ),
        ("Unicode text", fill("日本語のテキスト zażółć gęślą jaźń 👍🚀 Ελληνικά\n".repeat(500))),
    ]
}

/// What the program's output amounts to once the PTY has turned every LF into CR LF.
fn through_a_pty(file: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(file.len() + file.len() / 16);
    for &byte in file {
        if byte == b'\n' {
            out.push(b'\r');
        }
        out.push(byte);
    }
    out
}

struct Bench {
    dir: PathBuf,
    sessions: usize,
}

impl Bench {
    /// Start a host in this process that runs a shell script, with a fresh socket.
    fn host(&mut self, script: &str) -> PathBuf {
        self.sessions += 1;
        let socket = self.dir.join(format!("{}.sock", self.sessions));
        let mut command = Command::new("/bin/sh").args(["-c", script]);
        command.env.push(("HOME".into(), self.dir.to_str().unwrap().into()));
        let mut config = HostConfig::new(format!("bench{}", self.sessions), command);
        config.size = PtyGeometry::new(ROWS, COLS);
        config.linger = Duration::from_secs(60);
        let (ready, started) = std::sync::mpsc::channel();
        let at = socket.clone();
        std::thread::spawn(move || match Host::start_at(config, at) {
            Ok(host) => {
                ready.send(Ok(())).ok();
                host.run().ok();
            }
            Err(err) => {
                ready.send(Err(err)).ok();
            }
        });
        started.recv().unwrap().unwrap();
        socket
    }
}

fn megabytes_per_second(bytes: usize, time: Duration) -> f64 {
    bytes as f64 / 1e6 / time.as_secs_f64()
}

/// Attach and take the snapshot that comes first.
fn attach(socket: &Path) -> (Session, st_session::Snapshot) {
    let mut session = st_session::attach_at(socket, None).unwrap();
    match session.next_event().unwrap() {
        Some(Event::Snapshot(snapshot)) => (session, snapshot),
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

/// Read events until the program has ended; the bytes of output that came, each passed to `sink`.
fn drain(session: &mut Session, mut sink: impl FnMut(&[u8])) -> usize {
    let mut bytes = 0;
    loop {
        match session.next_event().unwrap() {
            Some(Event::Output(output)) => {
                bytes += output.len();
                sink(&output);
            }
            Some(Event::Exited(_)) | None => return bytes,
            Some(_) => {}
        }
    }
}

fn throughput(bench: &mut Bench, total: usize) {
    println!("## Throughput: `cat` of {} MB, terminal {ROWS} x {COLS}\n", total / 1_000_000);
    println!("MB/s of program output (after the PTY made every LF a CR LF).\n");
    println!("| output | emulator alone | PTY + emulator | host, detached | host + client that only reads | host + client with an emulator |");
    println!("|---|---|---|---|---|---|");
    for (name, content) in patterns(total) {
        let file = bench.dir.join("data");
        std::fs::write(&file, &content).unwrap();
        let printed = through_a_pty(&content);
        drop(content);
        let script = format!("read line; cat '{}'", file.display());

        // 1. The emulator fed from memory: what `st-core`'s example measures.
        let mut alone = emulator();
        let started = Instant::now();
        for chunk in printed.chunks(64 * 1024) {
            alone.feed(chunk);
        }
        let alone = megabytes_per_second(printed.len(), started.elapsed());

        // 2. As the terminal runs a program today: its PTY read into an emulator in-process.
        let st_pty::Spawned { mut pty, mut output, mut input } =
            st_pty::spawn(&Command::new("/bin/sh").args(["-c", &script]), PtyGeometry::new(ROWS, COLS)).unwrap();
        let mut direct = emulator();
        let mut buf = vec![0u8; 64 * 1024];
        input.write_all(b"\n").unwrap();
        let started = Instant::now();
        let mut read = 0;
        while let Ok(n) = output.read(&mut buf) {
            if n == 0 {
                break;
            }
            read += n;
            direct.feed(&buf[..n]);
        }
        let direct = megabytes_per_second(read, started.elapsed());
        pty.wait().unwrap();

        // 3. Through a host with nobody attached: the host's emulator is the only reader.
        let socket = bench.host(&script);
        let (session, _) = attach(&socket);
        session.input(b"\n").unwrap();
        let started = Instant::now();
        session.detach().unwrap();
        while st_session::info_at(&socket).unwrap().exit_code.is_none() {
            std::thread::sleep(Duration::from_millis(2));
        }
        let detached = megabytes_per_second(printed.len(), started.elapsed());
        // Let the host go: it is only waiting for someone to tell the exit code to.
        drain(&mut attach(&socket).0, |_| {});

        // 4. Through a host to a client that reads and throws away: the host's share.
        let socket = bench.host(&script);
        let (mut session, _) = attach(&socket);
        session.input(b"\n").unwrap();
        let started = Instant::now();
        let bytes = drain(&mut session, |_| {});
        let reading = megabytes_per_second(bytes, started.elapsed());

        // 5. Through a host to a client that feeds an emulator of its own: the real thing.
        let socket = bench.host(&script);
        let (mut session, snapshot) = attach(&socket);
        let mut clients = emulator();
        clients.feed(&snapshot.bytes);
        session.input(b"\n").unwrap();
        let started = Instant::now();
        let bytes = drain(&mut session, |output| clients.feed(output));
        let attached = megabytes_per_second(bytes, started.elapsed());

        println!("| {name} | {alone:.1} | {direct:.1} | {detached:.1} | {reading:.1} | {attached:.1} |");
    }
    println!();
}

fn attaching(bench: &mut Bench) {
    println!("## Attaching to a session with 10,000 rows of history, terminal {ROWS} x {COLS}\n");
    println!("Median of 7 attaches. \"Snapshot arrives\" is from connecting to the last byte of the snapshot");
    println!("(the host writes it out and sends it); \"replayed\" is the client's emulator reading it.\n");
    println!("| history | snapshot | snapshot arrives | replayed | attach in all | `Emulator::snapshot` alone |");
    println!("|---|---|---|---|---|---|");
    let histories: [(&str, String); 4] = [
        ("short lines (`seq`)", (1..=12_000).map(|i| format!("{i}\n")).collect()),
        (
            "a build log: 100 columns, a few colours a line",
            (1..=12_000)
                .map(|i| {
                    format!(
                        "\x1b[1;32m   Compiling\x1b[0m crate-{i} v0.{}.{} \x1b[2m(/home/user/src/project/crates/crate-{i})\x1b[0m \x1b[33mwarning\x1b[0m: unused\n",
                        i % 10,
                        i % 7
                    )
                })
                .collect(),
        ),
        (
            "lines that fill the width and wrap",
            (1..=6_000).map(|i| format!("{i} {}\n", "the quick brown fox jumps over the lazy dog ".repeat(6))).collect(),
        ),
        (
            "every word its own 24-bit colour, full width",
            (1..=12_000)
                .map(|i| {
                    let mut line = String::new();
                    for word in 0..39 {
                        line.push_str(&format!("\x1b[38;2;{};{};{}mword ", (i + word) % 256, (i * 7) % 256, (word * 6) % 256));
                    }
                    line.push_str("\x1b[0m\n");
                    line
                })
                .collect(),
        ),
    ];
    for (name, content) in histories {
        let file = bench.dir.join("history");
        std::fs::write(&file, &content).unwrap();
        let socket = bench.host(&format!("cat '{}'; printf 'the-end'; sleep 120", file.display()));
        // Follow the output to its end, to know the history is complete.
        let (mut session, _) = attach(&socket);
        let mut seen = emulator();
        while !seen.row_text(seen.cursor().y).contains("the-end") {
            if let Some(Event::Output(bytes)) = session.next_event().unwrap() {
                seen.feed(&bytes);
            }
        }
        session.detach().unwrap();

        let median = |mut times: Vec<Duration>| {
            times.sort();
            times[times.len() / 2].as_secs_f64() * 1e3
        };
        let (mut arrive, mut replay, mut all) = (Vec::new(), Vec::new(), Vec::new());
        let (mut size, mut history) = (0, 0);
        for _ in 0..7 {
            let started = Instant::now();
            let (session, snapshot) = attach(&socket);
            let arrived = started.elapsed();
            let mut rebuilt = emulator();
            rebuilt.feed(&snapshot.bytes);
            all.push(started.elapsed());
            arrive.push(arrived);
            replay.push(started.elapsed() - arrived);
            (size, history) = (snapshot.bytes.len(), snapshot.history_rows);
            assert_eq!(rebuilt.tail_text(100_000), seen.tail_text(100_000), "the snapshot rebuilds the same text");
            session.detach().unwrap();
        }
        // The serialising by itself, on an emulator in this thread holding the same.
        let mut times = Vec::new();
        for _ in 0..7 {
            let started = Instant::now();
            std::hint::black_box(seen.snapshot(10_000));
            times.push(started.elapsed());
        }
        println!(
            "| {name} ({history} rows) | {:.0} KB | {:.1} ms | {:.1} ms | {:.1} ms | {:.1} ms |",
            size as f64 / 1e3,
            median(arrive),
            median(replay),
            median(all),
            median(times),
        );
        st_session::kill_at(&socket).unwrap();
    }
    println!();
}

fn main() {
    let quick = std::env::args().any(|arg| arg == "quick");
    // A socket's path has to be short; a temporary directory's may not be.
    let base = Some(std::env::temp_dir()).filter(|dir| dir.as_os_str().len() <= 24).unwrap_or("/tmp".into());
    let dir = base.join(format!("stb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut bench = Bench { dir: dir.clone(), sessions: 0 };

    attaching(&mut bench);
    throughput(&mut bench, if quick { 6_400_000 } else { 64_000_000 });

    std::fs::remove_dir_all(&dir).ok();
}
