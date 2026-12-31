//! Private, ordered protocol over an owned subprocess or SSH pipe.
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::io::{self, BufRead, Read, Write};

pub const VERSION: u32 = 2;
pub const MAX_INPUT: usize = 8 * 1024 * 1024;
const MAX_FRAME: u64 = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub enum Request {
    Hello(u32),
    Create,
    Release,
    Stage(Vec<String>),
    Commit,
    Abort,
    Query(String),
    Tables,
    Rules,
    Subscribe(Option<Vec<String>>),
    // Snapshot data follows the corresponding length on the same stream.
    Export,
    Import(u64),
}

// Application errors allow rollback. A broken stream invalidates the whole session.
pub type Reply = Result<Value, String>;

pub fn send(out: &mut impl Write, msg: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(msg)?;
    if bytes.len() as u64 > MAX_FRAME {
        return Err(io::Error::other("worker message exceeds 64 MiB"));
    }
    out.write_all(&bytes)?;
    out.write_all(b"\n")?;
    out.flush()
}

pub fn receive<T: DeserializeOwned>(input: &mut impl BufRead) -> io::Result<Option<T>> {
    let mut bytes = Vec::new();
    if input.take(MAX_FRAME + 1).read_until(b'\n', &mut bytes)? == 0 {
        return Ok(None);
    }
    if bytes.last() != Some(&b'\n') {
        return Err(io::Error::other("incomplete or oversized worker frame"));
    }
    Ok(Some(serde_json::from_slice(&bytes)?))
}

pub fn transfer(input: &mut impl Read, out: &mut impl Write, len: u64) -> io::Result<()> {
    if io::copy(&mut input.take(len), out)? != len {
        return Err(io::Error::other("incomplete worker checkpoint"));
    }
    out.flush()
}
