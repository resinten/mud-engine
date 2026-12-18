use std::io::{self, BufRead, Write};
fn main() -> io::Result<()> {
    let mut engine = mud::Engine::default();
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        writeln!(out, "{}", engine.respond(&line?))?;
        out.flush()?;
    }
    Ok(())
}
