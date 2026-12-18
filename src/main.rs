mod pretty;
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::time::Duration;

const USAGE: &str = "Usage: mud [--pretty] [--connect PORT] [--json]
Local mode defaults to JSON. Connections default to the interactive console.
Use MUD_DEBUG_TOKEN or enter the token at the terminal prompt.";

enum Session {
    Local(mud::Engine),
    Remote {
        socket: BufReader<TcpStream>,
        batch: bool,
    },
    Disconnected,
}

impl Default for Session {
    fn default() -> Self {
        Self::Local(mud::Engine::default())
    }
}

fn exchange(socket: &mut BufReader<TcpStream>, line: &str) -> io::Result<Value> {
    let mut bytes = line.as_bytes().to_vec();
    bytes.push(b'\n');
    socket.get_mut().write_all(&bytes)?;
    let mut reply = String::new();
    if socket.read_line(&mut reply)? == 0 {
        return Err(io::Error::other("connection closed"));
    }
    Ok(serde_json::from_str(&reply)?)
}

impl Session {
    fn connect(port: u16) -> io::Result<Self> {
        let token = match std::env::var("MUD_DEBUG_TOKEN") {
            Ok(s) => s,
            Err(_) if io::stdin().is_terminal() => {
                eprint!("Debug token: ");
                io::stderr().flush()?;
                let mut s = String::new();
                io::stdin().read_line(&mut s)?;
                s.trim().to_string()
            }
            _ => return Err(io::Error::other("set MUD_DEBUG_TOKEN when piping commands")),
        };
        if token.len() != 32 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(io::Error::other(
                "expected a 32-digit hexadecimal debug token",
            ));
        }
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let mut socket = BufReader::new(stream);
        if !matches!(exchange(&mut socket,&token),Ok(v) if v["connected"]==true) {
            return Err(io::Error::other(
                "debug handshake failed: check token, game polling and other sessions",
            ));
        }
        Ok(Self::Remote {
            socket,
            batch: false,
        })
    }
    fn in_transaction(&self) -> bool {
        match self {
            Self::Local(w) => w.in_transaction(),
            Self::Remote { batch, .. } => *batch,
            Self::Disconnected => false,
        }
    }
    fn execute(&mut self, line: &str) -> Result<Value, String> {
        match self {
            Self::Local(w) => w.execute(line),
            Self::Disconnected => Err("disconnected, restart the client to reconnect".into()),
            Self::Remote { socket, batch } => {
                if line.len() > 65536 || line.contains('\n') {
                    return Err("expected one command up to 64 KiB".into());
                }
                let reply = match exchange(socket, line) {
                    Ok(v) => v,
                    Err(e) => {
                        *self = Self::Disconnected;
                        return Err(format!(
                            "connection lost ({e}), check game state before retrying"
                        ));
                    }
                };
                if let Some(e) = reply["error"].as_str() {
                    *batch = false;
                    return Err(e.to_owned());
                }
                match line.trim() {
                    "begin" => *batch = true,
                    "commit" | "rollback" => *batch = false,
                    _ => {}
                }
                Ok(reply)
            }
        }
    }
    fn respond(&mut self, line: &str) -> String {
        self.execute(line)
            .unwrap_or_else(|e| json!({"error":e}))
            .to_string()
    }
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let mut port = None;
    let mut pretty = None;
    let usage = || io::Error::new(io::ErrorKind::InvalidInput, USAGE);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pretty" => pretty = Some(true),
            "--json" => pretty = Some(false),
            "--connect" if port.is_none() => {
                port = Some(
                    args.next()
                        .ok_or_else(usage)?
                        .parse::<u16>()
                        .map_err(|_| usage())?,
                )
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => return Err(usage()),
        }
    }
    let mut session = match port {
        Some(p) => Session::connect(p)?,
        None => Session::default(),
    };
    if pretty.unwrap_or(port.is_some()) {
        return pretty::run(session);
    }
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        writeln!(out, "{}", session.respond(&line?))?;
        out.flush()?;
        if matches!(session, Session::Disconnected) {
            return Err(io::Error::other("debug connection lost"));
        }
    }
    Ok(())
}
