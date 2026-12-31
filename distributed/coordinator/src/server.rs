//! Authenticated, newline-framed application sessions. Socket I/O never holds
//! the coordinator while waiting for a client to consume a normal response.
use super::{read_command, write_reply, Event, Session};
use serde_json::json;
use std::io::{self, BufReader, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

const MAX_CLIENTS: usize = 64;

pub struct Server {
    listener: TcpListener,
    write: [u8; 32],
    read: Option<[u8; 32]>,
}

fn token(name: &str) -> io::Result<[u8; 32]> {
    let value = std::env::var(name).unwrap_or_default();
    if value.len() != 32 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::other(format!(
            "set {name} to 32 random hexadecimal digits"
        )));
    }
    Ok(value.as_bytes().try_into().unwrap())
}

impl Server {
    pub fn bind(addr: SocketAddr) -> io::Result<Self> {
        let write = token("MUD_CLUSTER_TOKEN")?;
        let read = std::env::var_os("MUD_CLUSTER_READ_TOKEN")
            .map(|_| token("MUD_CLUSTER_READ_TOKEN"))
            .transpose()?;
        if read == Some(write) {
            return Err(io::Error::other("read and write tokens must differ"));
        }
        Ok(Self {
            listener: TcpListener::bind(addr)?,
            write,
            read,
        })
    }

    pub fn listen(self, events: SyncSender<Event>) -> io::Result<()> {
        let address = self.listener.local_addr()?;
        thread::Builder::new().spawn(move || {
            let mut active: Vec<thread::JoinHandle<()>> = Vec::new();
            for connection in self.listener.incoming() {
                let stream = match connection {
                    Ok(stream) => stream,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::Interrupted
                                | io::ErrorKind::ConnectionAborted
                                | io::ErrorKind::ConnectionReset
                        ) =>
                    {
                        continue
                    }
                    Err(e) => {
                        let _ = events.send(Event::Input(Err(e)));
                        return;
                    }
                };
                active.retain(|handle| !handle.is_finished());
                if active.len() >= MAX_CLIENTS {
                    continue;
                }
                let tx = events.clone();
                let (write, read) = (self.write, self.read);
                if let Ok(handle) = thread::Builder::new().spawn(move || {
                    let _ = client(stream, &write, read.as_ref(), tx);
                }) {
                    active.push(handle);
                }
            }
        })?;
        eprintln!(
            "{}",
            json!({"listening":address, "port":address.port(), "max_clients":MAX_CLIENTS})
        );
        Ok(())
    }
}

// Same one-line login as the existing mud --connect client. Use an absolute
// deadline so partial credentials cannot keep a connection slot forever.
pub fn login(socket: &mut TcpStream) -> io::Result<[u8; 32]> {
    socket.set_nodelay(true)?;
    socket.set_write_timeout(Some(Duration::from_secs(10)))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut login = [0u8; 33];
    let mut filled = 0;
    while filled < login.len() {
        socket.set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))?;
        let count = socket.read(&mut login[filled..])?;
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        filled += count;
    }
    if login[32] != b'\n' {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    socket.set_read_timeout(None)?;
    Ok(login[..32].try_into().unwrap())
}

pub fn inspection(line: &str) -> bool {
    let verb = line.split_whitespace().next().unwrap_or("");
    line.starts_with('?') || line == "status" || matches!(verb, "tables" | "rules")
}

fn client(
    mut socket: TcpStream,
    write: &[u8; 32],
    read: Option<&[u8; 32]>,
    events: SyncSender<Event>,
) -> io::Result<()> {
    let key = login(&mut socket)?;
    let writable = key == *write;
    if !writable && read != Some(&key) {
        return Ok(());
    }
    write_reply(&mut socket, &json!({"connected":true,"writable":writable}))?;
    let mut input = BufReader::new(socket);
    let mut session = Session::network();
    let mut line = String::new();
    while read_command(&mut input, &mut line)? && line.ends_with('\n') {
        let command = line.trim();
        if !writable && !inspection(command) {
            write_reply(input.get_mut(), &json!({"error":"read-only session"}))?;
            continue;
        }
        if command == "shutdown" {
            if session.in_transaction() {
                session.discard_batch();
                write_reply(
                    input.get_mut(),
                    &json!({"error":"open transaction cancelled, send shutdown again to stop"}),
                )?;
                continue;
            }
            let _ = events.send(Event::Shutdown(input.into_inner()));
            return Ok(());
        }
        let (send, recv) = sync_channel(1);
        if events.send(Event::Client(line, session, send)).is_err() {
            break;
        }
        let Ok((next, mut response)) = recv.recv() else {
            break;
        };
        session = next;
        // Match the pretty client's table renderer for admin responses.
        if response.get("shards").is_some()
            || response.get("halted").is_some()
            || response.get("checkpoint").is_some()
        {
            response["rows"] = json!([response]);
        }
        write_reply(io::BufWriter::new(input.get_mut()), &response)?;
        line = String::new();
    }
    Ok(())
}
