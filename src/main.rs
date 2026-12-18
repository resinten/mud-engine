mod pretty;
use std::io::{self, BufRead, Write};
fn main() -> io::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("--pretty") => return pretty::run(),
        Some("--help" | "-h") => {
            println!("Usage: mud [--pretty]\nDefault: one JSON response per command. --pretty: interactive terminal.");
            return Ok(());
        }
        Some(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "usage: mud [--pretty]",
            ))
        }
        None => {}
    }
    let mut engine = mud::Engine::default();
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        writeln!(out, "{}", engine.respond(&line?))?;
        out.flush()?;
    }
    Ok(())
}
