//! Measures how fast the emulator consumes program output, without any rendering.
//!
//! Run: `cargo run --release -p st-core --example throughput`

use std::time::Instant;

use st_core::{Emulator, GridSize};

fn measure(name: &str, chunk: &[u8], total_bytes: usize) {
    let mut emulator = Emulator::new(GridSize::new(50, 200), Box::new(std::io::sink()));
    let started = Instant::now();
    let mut fed = 0;
    while fed < total_bytes {
        emulator.feed(chunk);
        fed += chunk.len();
    }
    let secs = started.elapsed().as_secs_f64();
    println!("{name:<28} {:>7.1} MB/s", fed as f64 / 1e6 / secs);
}

fn main() {
    let total = 64 * 1024 * 1024;

    // What `seq` or a build log looks like: short ASCII lines.
    let plain: String = (0..2000).map(|i| format!("{i}\r\n")).collect();
    measure("short ASCII lines", plain.as_bytes(), total);

    // What `cat` of a text file looks like: lines that fill the width.
    let wide = format!("{}\r\n", "the quick brown fox jumps over the lazy dog ".repeat(4)).repeat(200);
    measure("long ASCII lines", wide.as_bytes(), total);

    // A colourful build or `ls --color`: an SGR sequence every few characters.
    let coloured: String = (0..2000)
        .map(|i| format!("\x1b[38;2;{};{};{}mword{i}\x1b[0m \x1b[1;32mok\x1b[0m\r\n", i % 256, (i * 7) % 256, 90))
        .collect();
    measure("24-bit colour changes", coloured.as_bytes(), total);

    // Non-ASCII text: wide characters and multi-byte clusters.
    let unicode = "日本語のテキスト zażółć gęślą jaźń 👍🚀 Ελληνικά\r\n".repeat(500);
    measure("Unicode text", unicode.as_bytes(), total);
}
