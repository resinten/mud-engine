mod cluster;
mod peer;
mod placement;
mod store;

use cluster::{Cluster, Error};
use mud_cluster_protocol::MAX_INPUT;
use peer::Peer;
use serde_json::json;
use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;
use store::Store;

const HELP: &str = "Usage: mud-cluster [--workers N | --ssh HOST ...] [--state DIR]
       mud-cluster worker   (private stdin/stdout worker protocol)

Starts two local workers by default. No configuration, listener or persistent
state is required. Repeat --ssh HOST once per remote shard. --state DIR
enables a single-writer journal and the checkpoint command.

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
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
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
    let store = path.map(|path| Store::open(path, n)).transpose()?;
    let peers = (0..n)
        .map(|i| Peer::spawn(hosts.get(i).map(String::as_str)))
        .collect::<io::Result<Vec<_>>>()?;
    let mut cluster = Cluster::start(peers, store).map_err(|e| match e {
        Error::Fatal(e) => e,
        Error::Rejected(msg) => io::Error::other(format!("replay failed: {msg}")),
    })?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut line = String::new();
    loop {
        line.clear();
        if (&mut input)
            .take(MAX_INPUT as u64 + 1)
            .read_line(&mut line)?
            == 0
        {
            break;
        }
        if line.len() > MAX_INPUT {
            return Err(io::Error::other("line exceeds 8 MiB"));
        }
        let response = match cluster.execute(&line) {
            Ok(value) => value,
            Err(Error::Rejected(msg)) => json!({"error": msg}),
            Err(Error::Fatal(e)) => return Err(e),
        };
        serde_json::to_writer(&mut output, &response)?;
        writeln!(output)?;
        output.flush()?;
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("mud-cluster: {e}");
        std::process::exit(1);
    }
}
