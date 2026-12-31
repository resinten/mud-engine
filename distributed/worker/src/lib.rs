//! Each assigned partition has a private MUD world. EOF discards tentative state.
use mud::Engine;
use mud_cluster_protocol::{receive, send, transfer, write_frame, Reply, Request, VERSION};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufWriter, Write};

fn stage(engine: &mut Engine, changes: Vec<String>) -> Reply {
    engine.execute("begin")?;
    for line in changes {
        // An explicit sign selects the core's fact/rule path. Never expose
        // arbitrary CLI commands or remote filesystem paths over this pipe.
        if !line.starts_with(['+', '-']) {
            engine.execute("rollback")?;
            return Err("expected a signed statement".into());
        }
        engine.execute(&line)?;
    }
    Ok(Value::Null)
}

pub fn run(mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    if !matches!(receive(&mut input)?, Some(Request::Hello(VERSION))) {
        return Err(io::Error::other("incompatible coordinator"));
    }
    send(&mut output, &Reply::Ok(json!(VERSION)))?;
    let mut worlds = BTreeMap::new();
    // Read the entire request before writing any reply. A large first
    // response must never block the coordinator from finishing its send.
    let mut output = BufWriter::new(output);
    while let Some(group) = receive::<Vec<(usize, Request)>>(&mut input)? {
        if group.is_empty()
            || (group.len() > 1
                && group
                    .iter()
                    .any(|(_, r)| matches!(r, Request::Import(_) | Request::Export)))
        {
            return Err(io::Error::other("invalid worker group"));
        }
        for (id, request) in group {
            if matches!(request, Request::Create) {
                if worlds
                    .insert(id, (Engine::default(), None::<Vec<String>>))
                    .is_some()
                {
                    return Err(io::Error::other("duplicate partition"));
                }
                write_frame(&mut output, &Reply::Ok(Value::Null))?;
                continue;
            }
            let (engine, subscribed) = worlds
                .get_mut(&id)
                .ok_or_else(|| io::Error::other("unassigned partition"))?;
            let reply = match request {
                Request::Release => {
                    worlds.remove(&id);
                    Ok(Value::Null)
                }
                Request::Hello(_) | Request::Create => {
                    return Err(io::Error::other("unexpected handshake"))
                }
                Request::Stage(changes) => stage(engine, changes),
                Request::Abort if engine.in_transaction() => engine.execute("rollback"),
                Request::Abort => Ok(Value::Null),
                Request::Commit => engine.execute("commit"),
                Request::Tables => engine.execute("tables"),
                Request::Rules => engine.execute("rules"),
                Request::Query(body) => engine.execute(&format!("?{body}")),
                Request::Subscribe(Some(names)) => engine.subscribe(names.clone()).map(|_| {
                    *subscribed = Some(names);
                    Value::Null
                }),
                Request::Subscribe(None) => {
                    engine.subscribe_all();
                    *subscribed = None;
                    Ok(Value::Null)
                }
                Request::Export => {
                    let dir = tempfile::tempdir()?;
                    let path = dir.path().join("world.mud");
                    engine.save(&path).map_err(io::Error::other)?;
                    let mut file = File::open(path)?;
                    let len = file.metadata()?.len();
                    send(&mut output, &Reply::Ok(json!(len)))?;
                    transfer(&mut file, &mut output, len)?;
                    continue;
                }
                Request::Import(len) => {
                    let dir = tempfile::tempdir()?;
                    let path = dir.path().join("world.mud");
                    transfer(&mut input, &mut File::create(&path)?, len)?;
                    // Import failure is fatal. Release the old world before
                    // allocating a decoded shard and rebuilding its indexes.
                    *engine = Engine::default();
                    engine.load(path).map_err(io::Error::other)?;
                    if let Some(names) = subscribed.as_ref() {
                        engine.subscribe(names.clone()).map_err(io::Error::other)?;
                    }
                    Ok(Value::Null)
                }
            };
            write_frame(&mut output, &reply)?;
        }
        output.flush()?;
    }
    Ok(())
}
