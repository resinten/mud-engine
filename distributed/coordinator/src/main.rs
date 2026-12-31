mod cluster;
#[cfg(feature = "debug-server")]
mod debug;
mod peer;
mod placement;
mod server;
mod store;

use cluster::{Cluster, Error, Session};
use mud_cluster_protocol::MAX_INPUT;
use peer::{Fleet, Peer};
use serde_json::{json, Value};
use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, RecvTimeoutError};
use std::time::Duration;
use store::{Durability, Store};

const HELP: &str = "Usage: mud-cluster [--workers N | --ssh HOST ...] [--partitions N] [--dedicate JSON] [--placement JSON]
       [--state DIR|s3://BUCKET/PREFIX] [--state-adapter PROGRAM]
       [--serve IP:PORT [--experimental-disjoint]]
       [--durability journal|checkpoint] [--checkpoint-every N] [--checkpoint-interval SECONDS]
       mud-cluster worker   (private stdin/stdout worker protocol)

Starts two local workers by default. No configuration, listener or persistent
state is required. --serve runs independently of stdin. Set MUD_CLUSTER_TOKEN
to 32 random hexadecimal digits and optionally MUD_CLUSTER_READ_TOKEN.
TCP is plaintext. Use loopback with an SSH tunnel on untrusted networks.
Repeat --ssh HOST once per remote worker.
--partitions sets the shared hash count (default one per worker).
--dedicate adds a JSON list of keys, each with its own extra partition.
--placement takes a JSON array of worker IDs, shared then dedicated.
New local directories journal each commit. Adapters save at checkpoints
only (default 300 seconds after the first unsaved batch). Either frequency
flag overrides that default. Zero disables that trigger. S3 uses mud-state-s3.

Use the same first argument in every predicate of a rule or join.
  Player(\"tom\")
  CanPlay(p) :- Player(p)
  ?CanPlay(name)
  status
Other commands: begin, commit, rollback, tables, rules, subscribe [\"CanPlay\"],
subscribe *, checkpoint, halt, restore [expected-epoch], promote JSON,
rebalance [JSON], resume. One JSON response per input line.";

fn run() -> io::Result<()> {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().is_some_and(|s| s == "worker") && args.len() == 1 {
        return mud_cluster_worker::run(io::stdin().lock(), io::stdout().lock());
    }
    let mut disjoint = false;
    let mut address = None;
    let mut count = None;
    let mut partitions = None;
    let mut dedicated: Option<Vec<Value>> = None;
    let mut plan: Option<Vec<usize>> = None;
    let mut hosts = Vec::new();
    let mut path = None;
    let mut adapter = None;
    let mut durability = None;
    let mut every = None;
    let mut interval = None;
    #[cfg(not(feature = "debug-server"))]
    let debug: Option<bool> = None;
    #[cfg(feature = "debug-server")]
    let mut debug = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                #[cfg(feature = "debug-server")]
                println!("Development only: --debug for inspection or --debug-write for live edits.\nConnect with mud --connect PORT --pretty using the token on stderr.");
                return Ok(());
            }
            #[cfg(feature = "debug-server")]
            "--debug" | "--debug-write" if debug.is_none() => {
                debug = Some(arg == "--debug-write");
            }
            "--experimental-disjoint" if !disjoint => disjoint = true,
            "--serve" if address.is_none() => {
                address = Some(
                    args.next()
                        .and_then(|s| s.parse::<std::net::SocketAddr>().ok())
                        .ok_or_else(|| io::Error::other("expected --serve IP:PORT"))?,
                );
            }
            "--workers" if count.is_none() && hosts.is_empty() => {
                count = Some(
                    args.next()
                        .and_then(|s| s.parse::<usize>().ok())
                        .ok_or_else(|| io::Error::other(HELP))?,
                );
            }
            "--partitions" if partitions.is_none() => {
                partitions = Some(
                    args.next()
                        .and_then(|s| s.parse::<usize>().ok())
                        .ok_or_else(|| io::Error::other("expected --partitions N"))?,
                );
            }
            "--dedicate" if dedicated.is_none() => {
                dedicated = Some(
                    serde_json::from_str(&args.next().ok_or_else(|| io::Error::other(HELP))?)
                        .map_err(|_| io::Error::other("expected --dedicate [key,...]"))?,
                );
            }
            "--placement" if plan.is_none() => {
                plan = Some(
                    serde_json::from_str(&args.next().ok_or_else(|| io::Error::other(HELP))?)
                        .map_err(|_| io::Error::other("expected --placement [worker-id,...]"))?,
                );
            }
            "--ssh" if count.is_none() => {
                hosts.push(args.next().ok_or_else(|| io::Error::other(HELP))?);
            }
            "--durability" if durability.is_none() => {
                durability = Some(match args.next().as_deref() {
                    Some("journal") => Durability::Journal,
                    Some("checkpoint") => Durability::Checkpoint,
                    _ => return Err(io::Error::other("expected --durability journal|checkpoint")),
                });
            }
            "--checkpoint-every" if every.is_none() => {
                every = Some(
                    args.next()
                        .and_then(|s| s.parse::<u64>().ok())
                        .ok_or_else(|| io::Error::other("expected --checkpoint-every N"))?,
                );
            }
            "--checkpoint-interval" if interval.is_none() => {
                interval = Some(
                    args.next()
                        .and_then(|s| s.parse::<u32>().ok())
                        .ok_or_else(|| {
                            io::Error::other("expected --checkpoint-interval SECONDS")
                        })?,
                );
            }
            "--state-adapter" if adapter.is_none() => {
                adapter = Some(PathBuf::from(
                    args.next()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| io::Error::other(HELP))?,
                ));
            }
            "--state" if path.is_none() => {
                path = Some(PathBuf::from(
                    args.next()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| io::Error::other(HELP))?,
                ));
            }
            _ => return Err(io::Error::other(HELP)),
        }
    }
    if disjoint && address.is_none() {
        return Err(io::Error::other("--experimental-disjoint requires --serve"));
    }
    if address.is_some() && debug.is_some() {
        return Err(io::Error::other(
            "--serve already supports mud --connect, omit debug flags",
        ));
    }
    let server = address.map(server::Server::bind).transpose()?;
    let n = count.unwrap_or(if hosts.is_empty() { 2 } else { hosts.len() });
    if !(1..=256).contains(&n) {
        return Err(io::Error::other("expected 1 to 256 workers"));
    }
    let p = partitions.unwrap_or(n);
    if !(1..=256).contains(&p) {
        return Err(io::Error::other("expected 1 to 256 shared partitions"));
    }
    if path.is_none()
        && (adapter.is_some() || every.is_some() || interval.is_some() || durability.is_some())
    {
        return Err(io::Error::other(
            "checkpoint and storage settings require --state",
        ));
    }
    let mut store = path
        .map(|path| {
            Store::open(
                path,
                p,
                partitions.is_some(),
                adapter.as_ref().map(|a| a.as_os_str()),
                durability,
            )
        })
        .transpose()?;
    let saved = store.as_ref().map_or(&[][..], Store::keys);
    let mut routing = placement::Routing::new(p, saved).map_err(io::Error::other)?;
    routing
        .extend(&dedicated.unwrap_or_default())
        .map_err(io::Error::other)?;
    let total = routing.len();
    if total < n {
        return Err(io::Error::other("worker count exceeds total partitions"));
    }
    let owners = plan.unwrap_or_else(|| (0..total).map(|id| id % n).collect());
    if owners.len() != total || owners.iter().any(|&worker| worker >= n) {
        return Err(io::Error::other(format!(
            "expected {total} worker IDs in 0..{n}"
        )));
    }
    if let Some(store) = &mut store {
        store.start(&routing)?;
    }
    let default_timer = every.is_none()
        && store
            .as_ref()
            .is_some_and(|s| s.durability == Durability::Checkpoint);
    let interval = Duration::from_secs(
        interval
            .unwrap_or(if default_timer { 300 } else { 0 })
            .into(),
    );
    let peers = (0..n)
        .map(|i| Peer::spawn(hosts.get(i).map(String::as_str)))
        .collect::<io::Result<Vec<_>>>()?;
    let peers = Fleet::new(peers, owners, routing)?;
    let mut cluster =
        Cluster::start(peers, store, every.unwrap_or(0), interval).map_err(|e| match e {
            Error::Fatal(e) => e,
            Error::Rejected(msg) => io::Error::other(format!("replay failed: {msg}")),
        })?;
    if server.is_some() || debug.is_some() || !interval.is_zero() {
        return serve(cluster, debug, server, disjoint);
    }
    let mut session = Session::default();
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut line = String::new();
    while read_command(&mut input, &mut line)? {
        let reply = respond(&mut cluster, &mut session, &line)?;
        write_reply(&mut output, &reply)?;
    }
    Ok(())
}

enum Event {
    Input(io::Result<String>),
    Client(
        String,
        Session,
        std::sync::mpsc::SyncSender<(Session, Value)>,
    ),
    Shutdown(std::net::TcpStream),
    #[cfg(feature = "debug-server")]
    Console(
        String,
        Session,
        std::sync::mpsc::SyncSender<(Session, Value)>,
    ),
}

// One serialized event loop for timers, stdin and the optional debugger.
// There is no reader thread on the ordinary untimed stdin path.
fn serve(
    mut cluster: Cluster,
    debug: Option<bool>,
    server: Option<server::Server>,
    disjoint: bool,
) -> io::Result<()> {
    let (send, events) = sync_channel(0);
    #[cfg(feature = "debug-server")]
    if let Some(writable) = debug {
        debug::listen(send.clone(), writable)?;
    }
    #[cfg(not(feature = "debug-server"))]
    let _ = debug;
    if let Some(server) = server {
        server.listen(send)?;
    } else {
        std::thread::spawn(move || {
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
    }
    let mut host = Session::default();
    let mut waiting = std::collections::VecDeque::new();
    let mut output = io::stdout().lock();
    loop {
        let mut event = match cluster.wait_time() {
            // Check the deadline even when stdin is continuously ready.
            Some(wait) if wait.is_zero() => {
                cluster.checkpoint()?;
                continue;
            }
            _ if !waiting.is_empty() => waiting.pop_front().unwrap(),
            Some(wait) => match events.recv_timeout(wait) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match events.recv() {
                Ok(event) => event,
                Err(_) => break,
            },
        };
        // Take only events already waiting. A read or control command is
        // a barrier. Never wait to fill a group or skip an earlier request.
        if disjoint
            && matches!(&event, Event::Client(line, ..) if line.trim_start().starts_with('['))
        {
            waiting.push_front(event);
            while waiting.len() < 16 {
                let Ok(next) = events.try_recv() else { break };
                let barrier =
                    !matches!(&next, Event::Client(line, ..) if line.trim_start().starts_with('['));
                waiting.push_back(next);
                if barrier {
                    break;
                }
            }
            if waiting.len() > 1 {
                let candidates = waiting.iter().map_while(|event| match event {
                    Event::Client(line, session, _) => Some((line.as_str(), session)),
                    _ => None,
                });
                let responses = cluster.try_disjoint(candidates)?;
                if !responses.is_empty() {
                    for value in responses {
                        let Some(Event::Client(_, session, reply)) = waiting.pop_front() else {
                            unreachable!()
                        };
                        let _ = reply.send((session, value));
                    }
                    continue;
                }
            }
            event = waiting.pop_front().unwrap();
        }
        match event {
            Event::Client(line, mut session, reply) => {
                let value = respond(&mut cluster, &mut session, &line)?;
                let _ = reply.send((session, value));
            }
            Event::Shutdown(mut socket) => {
                drop(cluster);
                return write_reply(&mut socket, &json!({"shutdown":true}));
            }
            Event::Input(line) => {
                let line = line?;
                if line.is_empty() {
                    break;
                }
                write_reply(&mut output, &respond(&mut cluster, &mut host, &line)?)?;
            }
            #[cfg(feature = "debug-server")]
            Event::Console(line, mut session, reply) => {
                let value = debug::command(
                    &mut cluster,
                    &host,
                    &mut session,
                    line.trim(),
                    debug.unwrap(),
                )?;
                let _ = reply.send((session, value));
            }
        }
    }
    Ok(())
}

fn read_command(input: &mut impl BufRead, line: &mut String) -> io::Result<bool> {
    line.clear();
    input.take(MAX_INPUT as u64 + 1).read_line(line)?;
    if line.len() > MAX_INPUT {
        return Err(io::Error::other("line exceeds 8 MiB"));
    }
    Ok(!line.is_empty())
}

fn respond(cluster: &mut Cluster, session: &mut Session, line: &str) -> io::Result<Value> {
    match cluster.execute(session, line) {
        Ok(value) => Ok(value),
        Err(Error::Rejected(msg)) => Ok(json!({"error": msg})),
        Err(Error::Fatal(e)) => Err(e),
    }
}

fn write_reply(mut output: impl Write, response: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut output, response)?;
    writeln!(output)?;
    output.flush()
}

fn main() {
    if let Err(e) = run() {
        eprintln!("mud-cluster: {e}");
        std::process::exit(1);
    }
}
