//! Explicitly polled local development console. No threads or blocking
//! network operations on the game loop. One authenticated session at a time.
use super::*;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

pub(super) struct Server {
    listener: TcpListener,
    token: String,
    peer: Option<Peer>,
}

struct Peer {
    socket: TcpStream,
    connected: Instant,
    authenticated: bool,
    input: Vec<u8>,
    output: Vec<u8>,
    written: usize,
    batch: Option<Batch>,
}

impl Engine {
    /// Bind an ephemeral loopback port. Keep the returned token private.
    pub fn start_debug(&mut self) -> Result<Value> {
        if self.debugger.is_some() {
            return Err("debug server already running".into());
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
        let token = format!("{:032x}", u128::from_be_bytes(bytes));
        self.debugger = Some(Server {
            listener,
            token: token.clone(),
            peer: None,
        });
        Ok(json!({"port":port,"token":token}))
    }

    /// Close both sockets and discard any pending console transaction.
    pub fn stop_debug(&mut self) {
        self.debugger = None;
    }

    /// Process at most one command. Return a committed delta to the host
    /// even if the peer disconnects before reading the acknowledgement.
    pub fn poll_debug(&mut self) -> Option<Value> {
        let mut server = self.debugger.take()?;
        let result = server.poll(self);
        self.debugger = Some(server);
        result
    }
}

impl Server {
    fn poll(&mut self, world: &mut Engine) -> Option<Value> {
        if self.peer.is_none() {
            let (socket, _) = self.listener.accept().ok()?;
            socket.set_nonblocking(true).ok()?;
            socket.set_nodelay(true).ok()?;
            self.peer = Some(Peer {
                socket,
                connected: Instant::now(),
                authenticated: false,
                input: vec![],
                output: vec![],
                written: 0,
                batch: None,
            });
        } else if let Ok((extra, _)) = self.listener.accept() {
            // Refuse a second connection instead of queuing stale requests.
            drop(extra);
        }
        let peer = self.peer.as_mut()?;
        let request = match peer.receive() {
            Ok(Some(line)) => line,
            Ok(None) => return None,
            Err(_) => {
                self.peer = None;
                return None;
            }
        };
        let reply = if !peer.authenticated {
            if request != self.token {
                self.peer = None;
                return None;
            }
            peer.authenticated = true;
            json!({"connected":true})
        } else {
            peer.command(world, request.trim()).unwrap_or_else(|err| {
                peer.batch = None;
                json!({"error":err})
            })
        };
        peer.output = reply.to_string().into_bytes();
        peer.output.push(b'\n');
        if peer.flush().is_err() {
            self.peer = None
        }
        reply.get("added").is_some().then_some(reply)
    }
}

impl Peer {
    fn flush(&mut self) -> io::Result<bool> {
        if self.output.is_empty() {
            return Ok(true);
        }
        match self.socket.write(&self.output[self.written..]) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => self.written += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) => return Err(e),
        }
        if self.written < self.output.len() {
            return Ok(false);
        }
        self.output.clear();
        self.written = 0;
        Ok(true)
    }

    fn receive(&mut self) -> io::Result<Option<String>> {
        if !self.authenticated && self.connected.elapsed() > Duration::from_secs(5) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if !self.flush()? {
            return Ok(None);
        }
        if !self.input.contains(&b'\n') {
            let mut buf = [0; 8192];
            match self.socket.read(&mut buf) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.input.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) => return Err(e),
            }
        }
        let end = self.input.iter().position(|&c| c == b'\n');
        if end.unwrap_or(self.input.len()) > 65536 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let Some(end) = end else { return Ok(None) };
        let mut bytes: Vec<_> = self.input.drain(..=end).collect();
        bytes.pop();
        Ok(Some(
            String::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData)?,
        ))
    }

    fn command(&mut self, world: &mut Engine, line: &str) -> Result<Value> {
        if world.in_transaction() {
            return Err("game transaction active, retry after commit".into());
        }
        if matches!(
            line.split_whitespace().next(),
            Some("save" | "verify" | "load")
        ) {
            return Err("file commands are disabled in debug sessions".into());
        }
        // A game write can declare a previously unknown table while a
        // developer is typing the next line of a multi-command batch.
        if let Some(batch) = &self.batch {
            for (name, n) in &batch.schema {
                world.settings.check(name, *n)?;
                if world.live.tables.get(name).is_some_and(|t| t.arity != *n) {
                    return Err(format!("game changed the arity of {name}"));
                }
            }
        }
        world.batch = self.batch.take();
        let result = world.execute(line);
        self.batch = world.batch.take();
        result
    }
}
