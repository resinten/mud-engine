//! The existing mud client speaks newline-delimited JSON replies over loopback.
//! Keep all worker I/O on the coordinator thread, including fatal error handling.
use super::{read_command, respond, write_reply, Cluster, Session};
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Read};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

enum Event {
    Input(io::Result<String>),
    Console(String, Session, SyncSender<(Session, Value)>),
}

pub fn serve(mut cluster: Cluster, writable: bool) -> io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    let token = format!("{:032x}", u128::from_be_bytes(bytes));
    eprintln!("{}", json!({"port":port,"token":token,"writable":writable}));

    // Backpressure both producers. A slow terminal never holds the coordinator
    // while reading the next line or writing a reply over the network.
    let (send, events) = sync_channel(0);
    let console = send.clone();
    thread::spawn(move || {
        let mut active: Option<thread::JoinHandle<()>> = None;
        for socket in listener.incoming() {
            let Ok(socket) = socket else { break };
            if active.as_ref().is_some_and(|t| !t.is_finished()) {
                continue;
            }
            let tx = console.clone();
            let token = token.clone();
            active = Some(thread::spawn(move || {
                // Bad credentials, malformed frames and disconnects are local
                // to this connection. Its staged writes drop with the session.
                let _ = client(socket, &token, tx);
            }));
        }
    });
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let mut line = String::new();
            let command = read_command(&mut input, &mut line).map(|_| line);
            let done = command.as_ref().map_or(true, String::is_empty);
            if send.send(Event::Input(command)).is_err() || done {
                break;
            }
        }
    });
    let mut host = Session::default();
    let mut output = io::stdout().lock();
    for event in events {
        match event {
            Event::Input(line) => {
                let line = line?;
                if line.is_empty() {
                    break;
                }
                write_reply(&mut output, &respond(&mut cluster, &mut host, &line)?)?;
            }
            Event::Console(line, mut session, reply) => {
                let value = command(&mut cluster, &host, &mut session, line.trim(), writable)?;
                let _ = reply.send((session, value));
            }
        }
    }
    Ok(())
}

fn client(mut socket: TcpStream, token: &str, events: SyncSender<Event>) -> io::Result<()> {
    socket.set_nodelay(true)?;
    socket.set_write_timeout(Some(Duration::from_secs(10)))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut login = [0u8; 33];
    let mut filled = 0;
    while filled < login.len() {
        socket.set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))?;
        let count = socket.read(&mut login[filled..])?;
        if count == 0 {
            return Ok(());
        }
        filled += count;
    }
    if login[..32] != *token.as_bytes() || login[32] != b'\n' {
        return Ok(());
    }
    socket.set_read_timeout(None)?;
    write_reply(&mut socket, &json!({"connected":true}))?;
    let mut input = BufReader::new(socket);
    let mut session = Session::default();
    loop {
        let mut line = String::new();
        (&mut input).take(65537).read_line(&mut line)?;
        // Never apply a truncated command on disconnect or an oversized frame.
        if !line.ends_with('\n') {
            return Ok(());
        }
        let (send, recv) = sync_channel(1);
        if events.send(Event::Console(line, session, send)).is_err() {
            return Ok(());
        }
        let Ok((next, reply)) = recv.recv() else {
            return Ok(());
        };
        session = next;
        write_reply(input.get_mut(), &reply)?;
    }
}

fn command(
    cluster: &mut Cluster,
    host: &Session,
    session: &mut Session,
    line: &str,
    writable: bool,
) -> io::Result<Value> {
    let verb = line.split_whitespace().next().unwrap_or("");
    let read = line.starts_with('?') || line == "status" || matches!(verb, "tables" | "rules");
    let denied = if !read && !writable {
        Some("read-only console, use --debug-write for editing")
    } else if line.starts_with('{') || matches!(verb, "subscribe" | "save" | "load" | "verify") {
        Some("numbered batches, subscriptions and file commands are disabled in the console")
    } else if !read && host.in_transaction() {
        Some("stdin transaction active, retry after commit")
    } else {
        None
    };
    if let Some(message) = denied {
        *session = Session::default();
        return Ok(json!({"error":message}));
    }
    let mut result = respond(cluster, session, line)?;
    // The stock Ratatui client renders 'rows' for otherwise unknown replies.
    if line == "status" || result.get("checkpoint").is_some() {
        result["rows"] = json!([result]);
    }
    Ok(result)
}
