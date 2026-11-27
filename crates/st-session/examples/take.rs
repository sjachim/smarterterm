//! Attach to a session as a second window would, taking it over from whoever shows it, and
//! report what arrives for a few seconds. For trying a window's side of a takeover by hand.
//!
//! usage: cargo run -p st-session --example take -- ID [SECONDS]
//! (the session's socket is looked for under `$XDG_RUNTIME_DIR`, as `sthost` puts it)

use std::time::{Duration, Instant};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let id = args.next().ok_or_else(|| anyhow::anyhow!("usage: take ID [SECONDS]"))?;
    let seconds: u64 = args.next().map(|s| s.parse()).transpose()?.unwrap_or(3);
    let mut session = st_session::attach(&id, None)?;
    let until = Instant::now() + Duration::from_secs(seconds);
    // The host keeps sending while the program prints; the reading below ends with the time.
    std::thread::spawn(move || {
        while let Ok(Some(event)) = session.next_event() {
            let what = match event {
                st_session::Event::Snapshot(snapshot) => format!("snapshot {}x{}", snapshot.cols, snapshot.rows),
                st_session::Event::Output(bytes) => format!("output, {} bytes", bytes.len()),
                st_session::Event::Exited(code) => format!("exited {code}"),
                st_session::Event::Detached(reason) => format!("detached: {reason:?}"),
            };
            println!("{what}");
        }
    });
    std::thread::sleep(until.saturating_duration_since(Instant::now()));
    Ok(())
}
