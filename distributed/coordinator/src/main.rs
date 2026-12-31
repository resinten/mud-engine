mod cluster;
#[cfg(feature = "debug-server")]
mod debug;
mod peer;
mod placement;
mod store;

use cluster::{Cluster, Error, Session};
use mud_cluster_protocol::MAX_INPUT;
use peer::Peer;
use serde_json::{json, Value};
use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;
use store::Store;

const HELP: &str = "Usage: mud-cluster [--workers N | --ssh HOST ...] [--state DIR|s3://BUCKET/PREFIX] [--state-adapter PROGRAM]
       mud-cluster worker   (private stdin/stdout worker protocol)

Starts two local workers by default. No configuration, listener or persistent
state is required. Repeat --ssh HOST once per remote shard. --state DIR
enables a single-writer journal and the checkpoint command. S3 uses the
optional mud-state-s3 executable. Use --state-adapter for other backends.

Use the same first argument in every predicate of a rule or join.
  Player(\"tom\")
  CanPlay(p) :- Player(p)
  ?CanPlay(name)
  status
Other commands: begin, commit, rollback, tables, rules, subscribe [\"CanPlay\"],
subscribe *, checkpoint. One JSON response per input line.";

fn run() -> io::Result<()> {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().is_some_and(|s| s == "worker") && args.len() == 1 {
        return mud_cluster_worker::run(io::stdin().lock(), io::stdout().lock());
    }
    let mut count = None;
    let mut hosts = Vec::new();
    let mut path = None;
    let mut adapter = None;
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
            "--workers" if count.is_none() && hosts.is_empty() => {
                count = Some(
                    args.next()
                        .and_then(|s| s.parse::<usize>().ok())
                        .ok_or_else(|| io::Error::other(HELP))?,
                );
            }
            "--ssh" if count.is_none() => {
                hosts.push(args.next().ok_or_else(|| io::Error::other(HELP))?);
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
    let n = count.unwrap_or(if hosts.is_empty() { 2 } else { hosts.len() });
    if !(1..=256).contains(&n) {
        return Err(io::Error::other("expected 1 to 256 workers"));
    }
    if path.is_none() && adapter.is_some() {
        return Err(io::Error::other("--state-adapter requires --state"));
    }
    let store = path
        .map(|path| Store::open(path, n, adapter.as_ref().map(|a| a.as_os_str())))
        .transpose()?;
    let peers = (0..n)
        .map(|i| Peer::spawn(hosts.get(i).map(String::as_str)))
        .collect::<io::Result<Vec<_>>>()?;
    let mut cluster = Cluster::start(peers, store).map_err(|e| match e {
        Error::Fatal(e) => e,
        Error::Rejected(msg) => io::Error::other(format!("replay failed: {msg}")),
    })?;
    #[cfg(feature = "debug-server")]
    if let Some(writable) = debug {
        return debug::serve(cluster, writable);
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
