use crate::peer::Peer;
use crate::placement::{self, Schema};
use crate::store::{Record, Store};
use mud_cluster_protocol::{Reply, Request, MAX_INPUT};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io;
use std::time::{Duration, Instant};

// Only client errors allow another command. After any transport, storage
// or commit failure, exit and drop every worker, even those that succeeded.
#[derive(Debug)]
pub enum Error {
    Rejected(String),
    Fatal(io::Error),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Fatal(e)
    }
}
impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::Rejected(message)
    }
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    epoch: u64,
    changes: Vec<String>,
}

pub struct Cluster {
    peers: Vec<Peer>,
    schema: Schema,
    store: Option<Store>,
    last: Option<Record>,
    every: u64,
    interval: Duration,
    dirty_since: Option<Instant>,
    halted: bool,
    generation: u64,
}

// Staging is private to each input. Every read goes to the committed workers.
#[derive(Default)]
pub struct Session {
    pending: Option<Vec<String>>,
    size: usize,
    generation: u64,
}

// Send to all destinations before waiting. Always drain all replies, including
// when one worker rejected a stage, so Abort starts on an aligned channel.
fn round(peers: &mut [Peer], request: &Request) -> io::Result<Vec<Reply>> {
    for peer in peers.iter_mut() {
        peer.send(request)?;
    }
    peers.iter_mut().map(Peer::receive).collect()
}

fn replies(responses: Vec<Reply>) -> Result<Vec<Value>> {
    Ok(responses
        .into_iter()
        .collect::<std::result::Result<_, _>>()?)
}

// Once any worker has imported, a failure must terminate the coordinator.
// Never serve a mixture of new and restored shards.
fn snapshot_schema(peers: &mut [Peer]) -> io::Result<Schema> {
    let mut schema = Schema::new();
    for reply in round(peers, &Request::Tables)? {
        let response = reply.map_err(io::Error::other)?;
        for table in response["tables"].as_array().unwrap() {
            let name = table["name"].as_str().unwrap();
            let arity = table["arity"].as_u64().unwrap() as usize;
            if schema
                .insert(name.into(), arity)
                .is_some_and(|old| old != arity)
            {
                return Err(io::Error::other("inconsistent checkpoint schema"));
            }
        }
    }
    Ok(schema)
}

impl Session {
    pub fn in_transaction(&self) -> bool {
        self.pending.is_some()
    }
}

impl Cluster {
    pub fn start(
        mut peers: Vec<Peer>,
        mut store: Option<Store>,
        every: u64,
        interval: Duration,
    ) -> Result<Self> {
        let mut schema = Schema::new();
        let mut last = None;
        if let Some(disk) = &mut store {
            let snapshot = disk.restore(&mut peers)?;
            if snapshot != 0 {
                schema = snapshot_schema(&mut peers)?;
            }
            // Replay only the committed suffix. Suppress side effects and
            // large deltas even if the original session used subscriptions.
            replies(round(&mut peers, &Request::Subscribe(Some(vec![])))?)?;
            for previous in snapshot..disk.epoch() {
                let record = disk.read_batch(previous + 1)?;
                apply(&mut peers, &mut schema, &record.changes)?;
                if record.epoch == disk.epoch() {
                    last = Some(record);
                }
            }
            replies(round(&mut peers, &Request::Subscribe(None))?)?;
            if snapshot != 0 && snapshot == disk.epoch() {
                last = Some(disk.read_batch(snapshot)?);
            }
        }
        let dirty_since = store
            .as_ref()
            .filter(|s| s.epoch() > s.snapshot())
            .map(|_| Instant::now());
        Ok(Self {
            every,
            interval,
            dirty_since,
            halted: false,
            generation: 0,
            peers,
            schema,
            store,
            last,
        })
    }

    fn epoch(&self) -> u64 {
        self.last.as_ref().map_or(0, |r| r.epoch)
    }

    fn commit(&mut self, changes: Vec<String>, requested: Option<u64>) -> Result<Value> {
        if let (Some(record), Some(epoch)) = (&self.last, requested) {
            if epoch == record.epoch && changes == record.changes {
                return Ok(record.reply.clone());
            }
        }
        let epoch = self
            .epoch()
            .checked_add(1)
            .ok_or("epoch exhausted".to_string())?;
        if requested.is_some_and(|n| n != epoch) {
            return Err(format!("expected epoch {epoch} or exact retry of latest batch").into());
        }
        let mut reply = apply(&mut self.peers, &mut self.schema, &changes)?;
        reply["epoch"] = json!(epoch);
        let record = Record {
            epoch,
            changes,
            reply,
        };
        if let Some(store) = &mut self.store {
            store.publish(&record)?;
        }
        let result = record.reply.clone();
        self.last = Some(record);
        if let Some(store) = &self.store {
            self.dirty_since.get_or_insert_with(Instant::now);
            if self.every != 0 && epoch - store.snapshot() >= self.every {
                self.checkpoint()?;
            }
        }
        Ok(result)
    }

    pub fn wait_time(&self) -> Option<Duration> {
        if self.halted || self.interval.is_zero() {
            return None;
        }
        Some(self.interval.saturating_sub(self.dirty_since?.elapsed()))
    }

    pub fn checkpoint(&mut self) -> io::Result<()> {
        if let (Some(store), Some(record)) = (&mut self.store, &self.last) {
            store.checkpoint(&mut self.peers, record)?;
        }
        self.dirty_since = None;
        Ok(())
    }

    fn control(&mut self, verb: &str, arg: &str) -> Result<Value> {
        if verb != "restore" && !arg.is_empty() {
            return Err(format!("usage: {verb}").into());
        }
        let store = self
            .store
            .as_mut()
            .ok_or_else(|| format!("{verb} requires --state"))?;
        match verb {
            "checkpoint" => {
                self.checkpoint()?;
                Ok(json!({"checkpoint":self.epoch(), "ok":true}))
            }
            "halt" | "resume" => {
                if verb == "halt" && !self.halted {
                    // A debug transaction staged before the halt cannot be
                    // committed against a restored world after resume.
                    self.generation += 1;
                }
                self.halted = verb == "halt";
                Ok(json!({"halted":self.halted, "epoch":self.epoch()}))
            }
            "restore" => {
                if !self.halted {
                    return Err("halt before restoring a checkpoint".to_owned().into());
                }
                let epoch = store.snapshot();
                if epoch == 0 {
                    return Err("no checkpoint available".to_owned().into());
                }
                if !arg.is_empty() && arg.parse::<u64>() != Ok(epoch) {
                    return Err(format!("latest checkpoint is {epoch}, restore cancelled").into());
                }
                let record = store.read_batch(epoch)?;
                store.restore(&mut self.peers)?;
                self.schema = snapshot_schema(&mut self.peers)?;
                store.rewind()?;
                self.last = Some(record);
                self.dirty_since = None;
                Ok(json!({"halted":true,"restored":epoch,"epoch":epoch}))
            }
            _ => unreachable!(),
        }
    }

    fn query(&mut self, body: &str) -> Result<Value> {
        let target = placement::route(body, true, &mut self.schema.clone(), self.peers.len())?;
        let request = Request::Query(body.to_owned());
        if let Some(i) = target {
            self.peers[i].send(&request)?;
            return Ok(self.peers[i].receive()??);
        }
        let mut rows = BTreeMap::new();
        for mut response in replies(round(&mut self.peers, &request)?)? {
            for row in response["rows"].as_array_mut().unwrap().drain(..) {
                // Match MUD's lexical, variable-name ordered set projection.
                let key: Vec<_> = row
                    .as_object()
                    .unwrap()
                    .values()
                    .map(Value::to_string)
                    .collect();
                rows.insert(key, row);
            }
        }
        let mut result = json!({});
        result["rows"] = Value::Array(rows.into_values().collect());
        Ok(result)
    }

    fn catalog(&mut self, prefix: &str, status: Option<&Session>) -> Result<Value> {
        let mut tables = BTreeMap::new();
        let mut shards = Vec::new();
        for (id, response) in replies(round(&mut self.peers, &Request::Tables)?)?
            .into_iter()
            .enumerate()
        {
            let mut total = 0;
            for info in response["tables"].as_array().unwrap() {
                let name = info["name"].as_str().unwrap();
                let count = info["count"].as_u64().unwrap();
                total += count;
                if name.starts_with(prefix) {
                    *tables.entry(name.to_owned()).or_insert(0u64) += count;
                }
            }
            shards.push(json!({"shard":id, "rows":total}));
        }
        if let Some(session) = status {
            return Ok(json!({"epoch":self.epoch(), "shards":shards,
                "persistent":self.store.is_some(), "in_transaction":session.in_transaction(),
                "halted":self.halted, "durability":self.store.as_ref().map(|s| s.durability),
                "durable_epoch":self.store.as_ref().map(Store::epoch),
                "checkpoint_every":self.every, "checkpoint_interval":self.interval.as_secs(),
                "checkpoint_epoch":self.store.as_ref().map(Store::snapshot)}));
        }
        let catalog: Vec<_> = tables
            .into_iter()
            .map(|(name, count)| json!({"arity":self.schema[&name], "name":name, "count":count}))
            .collect();
        Ok(json!({"tables":catalog}))
    }

    pub fn execute(&mut self, session: &mut Session, line: &str) -> Result<Value> {
        let result = self.command(session, line.trim());
        if result.is_err() {
            session.pending = None;
        }
        result
    }

    fn command(&mut self, session: &mut Session, line: &str) -> Result<Value> {
        if session.in_transaction() && session.generation != self.generation {
            return Err("transaction invalidated by halt".to_owned().into());
        }
        let (verb, arg) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        if matches!(verb, "checkpoint" | "halt" | "resume" | "restore") {
            if session.in_transaction() {
                return Err("finish the open transaction first".to_owned().into());
            }
            return self.control(verb, arg.trim());
        }
        if self.halted
            && !(line == "status" || line.starts_with('?') || matches!(verb, "tables" | "rules"))
        {
            return Err("cluster halted, resume before writing".to_owned().into());
        }
        let ok = json!({"ok":true});
        if line == "begin" {
            if session.pending.is_some() {
                return Err("already in transaction".to_owned().into());
            }
            session.generation = self.generation;
            session.size = 0;
            session.pending = Some(Vec::new());
            return Ok(ok);
        }
        if matches!(line, "commit" | "rollback") {
            let batch = session.pending.take().ok_or("no transaction".to_string())?;
            return if line == "rollback" {
                Ok(ok)
            } else {
                self.commit(batch, None)
            };
        }
        if let Some(query) = line.strip_prefix('?') {
            return self.query(query);
        }
        if line == "status" {
            return self.catalog("", Some(session));
        }
        if verb == "tables" {
            return self.catalog(arg.trim(), None);
        }
        if verb == "rules" {
            self.peers[0].send(&Request::Rules)?;
            let mut value = self.peers[0].receive()??;
            value["rules"]
                .as_array_mut()
                .unwrap()
                .retain(|r| r.as_str().unwrap().starts_with(arg.trim()));
            return Ok(value);
        }
        if line.starts_with('{') || verb == "subscribe" {
            if session.pending.is_some() {
                return Err("finish the open transaction first".to_owned().into());
            }
            if line.starts_with('{') {
                let batch: Batch = serde_json::from_str(line).map_err(|e| e.to_string())?;
                return self.commit(batch.changes, Some(batch.epoch));
            }
            let names = if arg.trim() == "*" {
                None
            } else {
                Some(serde_json::from_str(arg).map_err(|e| e.to_string())?)
            };
            replies(round(&mut self.peers, &Request::Subscribe(names))?)?;
            return Ok(ok);
        }
        if let Some(batch) = &mut session.pending {
            session.size += line.len() + 1;
            if session.size > MAX_INPUT {
                return Err("batch exceeds 8 MiB".to_owned().into());
            }
            batch.push(line.into());
            return Ok(ok);
        }
        self.commit(vec![line.into()], None)
    }
}

fn apply(peers: &mut [Peer], schema: &mut Schema, changes: &[String]) -> Result<Value> {
    let mut next = schema.clone();
    let mut partitions = vec![Vec::new(); peers.len()];
    for line in changes {
        let line = line.trim();
        let sign = if line.starts_with('-') { '-' } else { '+' };
        let body = line.strip_prefix(['+', '-']).unwrap_or(line);
        let target = placement::route(body, false, &mut next, peers.len())?;
        let statement = format!("{sign}{body}");
        if let Some(i) = target {
            partitions[i].push(statement);
        } else {
            for batch in &mut partitions {
                batch.push(statement.clone());
            }
        }
    }
    let mut active = Vec::new();
    for (i, batch) in partitions.into_iter().enumerate() {
        if !batch.is_empty() {
            peers[i].send(&Request::Stage(batch))?;
            active.push(i);
        }
    }
    let staged = active
        .iter()
        .map(|&i| peers[i].receive())
        .collect::<io::Result<_>>()?;
    if let Err(err) = replies(staged) {
        for &i in &active {
            peers[i].send(&Request::Abort)?;
        }
        for i in active {
            peers[i].receive()?.map_err(io::Error::other)?;
        }
        return Err(err);
    }
    for &i in &active {
        peers[i].send(&Request::Commit)?;
    }
    let merge = active.len() > 1;
    let mut result = json!({"added":[], "removed":[]});
    for i in active {
        let mut delta = peers[i].receive()?.map_err(io::Error::other)?;
        for key in ["added", "removed"] {
            result[key]
                .as_array_mut()
                .unwrap()
                .append(delta[key].as_array_mut().unwrap());
        }
    }
    if merge {
        for key in ["added", "removed"] {
            result[key]
                .as_array_mut()
                .unwrap()
                .sort_by_cached_key(|item| {
                    (
                        item["table"].as_str().unwrap().to_owned(),
                        item["row"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(Value::to_string)
                            .collect::<Vec<_>>(),
                    )
                });
        }
    }
    *schema = next;
    Ok(result)
}
