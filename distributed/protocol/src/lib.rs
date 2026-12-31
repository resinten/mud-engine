//! Private, ordered protocol over an owned subprocess or SSH pipe.
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::io::{self, BufRead, Read, Write};

pub const VERSION: u32 = 3;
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
    write_frame(out, msg)?;
    out.flush()
}

/// A response group contains one ordinary reply per request, in order.
/// Buffer writes through the end of the group without combining large
/// partition results into a single, potentially oversized response frame.
pub fn write_frame(out: &mut impl Write, msg: &impl Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(msg)?;
    write_line(out, &mut bytes)
}

fn write_line(out: &mut impl Write, bytes: &mut Vec<u8>) -> io::Result<()> {
    if bytes.len() as u64 > MAX_FRAME {
        return Err(io::Error::other("worker message exceeds 64 MiB"));
    }
    bytes.push(b'\n');
    out.write_all(bytes)
}

/// Encode one worker's next group. Limit packing to 8 MiB, but always allow
/// one individually valid request. Repeated broadcasts of large rules must
/// not turn a valid transaction into an oversized worker frame.
pub fn send_group<'a>(
    out: &mut impl Write,
    requests: impl Iterator<Item = (usize, &'a Request)>,
) -> io::Result<usize> {
    let mut bytes = vec![b'['];
    let mut count = 0;
    for item in requests {
        let start = bytes.len();
        if count > 0 {
            bytes.push(b',');
        }
        serde_json::to_writer(&mut bytes, &item)?;
        if count > 0 && bytes.len() >= MAX_INPUT {
            bytes.truncate(start);
            break;
        }
        count += 1;
        if bytes.len() >= MAX_INPUT {
            break;
        }
    }
    if count != 0 {
        bytes.push(b']');
        write_line(out, &mut bytes)?;
        out.flush()?;
    }
    Ok(count)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_frame_preserves_partition_order_and_payloads() {
        let stage = Request::Stage(vec!["+T(9,1)".into()]);
        let mut bytes = Vec::new();
        let group = [(9, &stage), (2, &Request::Abort), (7, &Request::Tables)];
        assert_eq!(send_group(&mut bytes, group.into_iter()).unwrap(), 3);
        let mut input = bytes.as_slice();
        let requests = receive::<Vec<(usize, Request)>>(&mut input)
            .unwrap()
            .unwrap();
        assert!(input.is_empty());
        assert!(matches!(&requests[..],
            [(9, Request::Stage(changes)), (2, Request::Abort), (7, Request::Tables)]
            if changes == &["+T(9,1)"]));
    }

    #[test]
    fn large_broadcast_can_resume_at_first_unsent_partition() {
        let request = Request::Query("x".repeat(MAX_INPUT / 2));
        let mut bytes = Vec::new();
        let group = [(0, &request), (1, &request), (2, &Request::Commit)];
        let sent = send_group(&mut bytes, group.iter().copied()).unwrap();
        assert_eq!(sent, 1);
        assert_eq!(
            send_group(&mut bytes, group.into_iter().skip(sent)).unwrap(),
            2
        );
        let mut input = bytes.as_slice();
        let first = receive::<Vec<(usize, Request)>>(&mut input)
            .unwrap()
            .unwrap();
        let second = receive::<Vec<(usize, Request)>>(&mut input)
            .unwrap()
            .unwrap();
        assert!(matches!(first.as_slice(), [(0, Request::Query(_))]));
        assert!(matches!(
            second.as_slice(),
            [(1, Request::Query(_)), (2, Request::Commit)]
        ));
        assert!(input.is_empty());
    }
}
