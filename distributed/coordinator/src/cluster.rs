use crate::peer::Fleet;
use crate::placement::{self, Routing, Schema};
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
    parallel_groups: u64,
    parallel_transactions: u64,
    peers: Fleet,
    schema: Schema,
    subscriptions: Option<Vec<String>>,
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
    network: bool,
    subscriptions: Option<Vec<String>>,
    pending: Option<Vec<String>>,
    size: usize,
    generation: u64,
}

fn replies(responses: Vec<Reply>) -> Result<Vec<Value>> {
    Ok(responses
        .into_iter()
        .collect::<std::result::Result<_, _>>()?)
}

// Once any worker has imported, a failure must terminate the coordinator.
// Never serve a mixture of new and restored shards.
fn snapshot_schema(peers: &mut Fleet) -> io::Result<Schema> {
    let mut schema = Schema::new();
    for reply in peers.round(&Request::Tables)? {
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
    pub fn network() -> Self {
        Self {
            network: true,
            ..Self::default()
        }
    }

    pub fn discard_batch(&mut self) {
        self.pending = None;
    }

    pub fn in_transaction(&self) -> bool {
        self.pending.is_some()
    }
}

impl Cluster {
    pub fn start(
        mut peers: Fleet,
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
            replies(peers.round(&Request::Subscribe(Some(vec![])))?)?;
            for previous in snapshot..disk.epoch() {
                let record = disk.read_batch(previous + 1)?;
                apply(&mut peers, &mut schema, &record.changes)?;
                if record.epoch == disk.epoch() {
                    last = Some(record);
                }
            }
            replies(peers.round(&Request::Subscribe(None))?)?;
            if snapshot != 0 && snapshot == disk.epoch() {
                last = Some(disk.read_batch(snapshot)?);
            }
        }
        let dirty_since = store
            .as_ref()
            .filter(|s| s.epoch() > s.snapshot())
            .map(|_| Instant::now());
        Ok(Self {
            parallel_groups: 0,
            parallel_transactions: 0,
            every,
            interval,
            dirty_since,
            halted: false,
            generation: 0,
            peers,
            schema,
            subscriptions: None,
            store,
            last,
        })
    }

    fn epoch(&self) -> u64 {
        self.last.as_ref().map_or(0, |r| r.epoch)
    }

    // All partitions in a dispatch share one filter. Reuse their current filter
    // when possible and switch it before a different session's commit.
    fn filter(&mut self, names: &Option<Vec<String>>) -> Result<()> {
        if self.subscriptions != *names {
            replies(self.peers.round(&Request::Subscribe(names.clone()))?)?;
            self.subscriptions.clone_from(names);
        }
        Ok(())
    }

    fn commit(
        &mut self,
        session: &Session,
        changes: Vec<String>,
        requested: Option<u64>,
    ) -> Result<Value> {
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
        if session.network {
            self.filter(&session.subscriptions)?;
        }
        let reply = apply(&mut self.peers, &mut self.schema, &changes)?;
        self.publish(epoch, changes, reply)
    }

    fn publish(&mut self, epoch: u64, changes: Vec<String>, mut reply: Value) -> Result<Value> {
        reply["epoch"] = json!(epoch);
        let record = Record {
            epoch,
            changes,
            reply,
        };
        if let Some(store) = &mut self.store {
            store.publish(&record, &self.peers.routing)?;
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

    /// Experiment: combine disjoint work for the worker phases only.
    /// Any rejection before Commit leaves the queue intact for serial retry.
    pub fn try_disjoint<'a>(
        &mut self,
        candidates: impl Iterator<Item = (&'a str, &'a Session)>,
    ) -> io::Result<Vec<Value>> {
        if self.halted {
            return Ok(vec![]);
        }
        let first = self.epoch();
        let mut limit = u64::MAX - first;
        if let Some(store) = &self.store {
            if self.every > 0 {
                // Never let a snapshot contain the effects of a later epoch.
                let remaining = self.every.saturating_sub(first - store.snapshot());
                limit = limit.min(remaining);
            }
        }
        if limit < 2 {
            return Ok(vec![]);
        }

        let Plan {
            transactions,
            requests,
        } = plan(
            candidates,
            &self.peers.routing,
            &self.schema,
            &self.subscriptions,
            limit,
        );
        if transactions.is_empty() {
            return Ok(vec![]);
        }
        let mut results = match dispatch(&mut self.peers, &requests) {
            Ok(results) => results.into_iter(),
            Err(Error::Rejected(_)) => return Ok(vec![]),
            Err(Error::Fatal(e)) => return Err(e),
        };
        if transactions.len() > 1 {
            self.parallel_groups += 1;
            self.parallel_transactions += transactions.len() as u64;
        }
        let mut replies = Vec::with_capacity(transactions.len());
        for (changes, n) in transactions {
            let delta = merge_delta(results.by_ref().take(n))?;
            let epoch = first + replies.len() as u64 + 1;
            // Publication and retry metadata advance once per client.
            replies.push(
                self.publish(epoch, changes, delta)
                    .map_err(|err| match err {
                        Error::Fatal(e) => e,
                        Error::Rejected(s) => io::Error::other(s),
                    })?,
            );
        }
        Ok(replies)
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
        match verb {
            "promote" => return self.promote(arg),
            "rebalance" => return self.rebalance(arg),
            "restore" => {}
            _ if !arg.is_empty() => return Err(format!("usage: {verb}").into()),
            _ => {}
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

    fn require_snapshot(&self) -> Result<()> {
        if !self.halted {
            return Err("halt before changing partition placement".to_owned().into());
        }
        if self.epoch() == 0 || self.store.as_ref().map(Store::snapshot) != Some(self.epoch()) {
            return Err("checkpoint the current epoch first".to_owned().into());
        }
        Ok(())
    }

    fn promote(&mut self, arg: &str) -> Result<Value> {
        self.require_snapshot()?;
        let keys: Vec<Value> =
            serde_json::from_str(arg).map_err(|_| "expected promote [key,...]".to_string())?;
        if keys.is_empty() {
            return Err("expected at least one key".to_owned().into());
        }
        let mut routing = self.peers.routing.clone();
        routing.extend(&keys)?;
        let affected = self.peers.promote(routing)?;
        self.reload(&affected)?;
        Ok(
            json!({"epoch":self.epoch(),"halted":true,"dedicated_keys":self.peers.routing.keys(),
                  "placement":self.peers.owners(),"affected":affected}),
        )
    }

    fn reload(&mut self, ids: &[usize]) -> io::Result<()> {
        self.store
            .as_mut()
            .unwrap()
            .restore_selected(&mut self.peers, ids)?;
        let subscribe = Request::Subscribe(self.subscriptions.clone());
        for reply in self.peers.batch(ids.iter().map(|&id| (id, &subscribe)))? {
            reply.map_err(io::Error::other)?;
        }
        Ok(())
    }

    fn rebalance(&mut self, arg: &str) -> Result<Value> {
        self.require_snapshot()?;
        let epoch = self.epoch();
        let plan = if arg.is_empty() {
            let tables = replies(self.peers.round(&Request::Tables)?)?;
            let counts: Vec<u64> = tables.iter().map(row_count).collect();
            placement::balance(&counts, self.peers.count(), self.peers.owners())
        } else {
            serde_json::from_str(arg)
                .map_err(|_| "expected rebalance [worker-id,...]".to_owned())?
        };
        self.peers.validate(&plan)?;
        // From the first release until the last subscription, all errors are
        // fatal. No client can observe a partially migrated world.
        let moved = self.peers.reassign(plan)?;
        self.reload(&moved)?;
        Ok(json!({"epoch":epoch, "halted":true, "moved":moved, "placement":self.peers.owners()}))
    }

    fn query(&mut self, body: &str) -> Result<Value> {
        let target = placement::route(body, true, &mut self.schema.clone(), &self.peers.routing)?;
        let request = Request::Query(body.to_owned());
        if let Some(i) = target {
            return Ok(self.peers.one(i, &request)??);
        }
        let mut rows = BTreeMap::new();
        for mut response in replies(self.peers.round(&request)?)? {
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
        let mut worker_rows = vec![0u64; self.peers.count()];
        for (id, response) in replies(self.peers.round(&Request::Tables)?)?
            .into_iter()
            .enumerate()
        {
            let total = row_count(&response);
            for info in response["tables"].as_array().unwrap() {
                let name = info["name"].as_str().unwrap();
                let count = info["count"].as_u64().unwrap();
                if name.starts_with(prefix) {
                    *tables.entry(name.to_owned()).or_insert(0u64) += count;
                }
            }
            worker_rows[self.peers.owners()[id]] += total;
            shards.push(json!({"shard":id, "rows":total}));
        }
        if let Some(session) = status {
            return Ok(json!({"epoch":self.epoch(), "shards":shards,
                "placement":self.peers.owners(), "worker_rows":worker_rows,
                "parallel_groups":self.parallel_groups,"parallel_transactions":self.parallel_transactions,
                "shared_partitions":self.peers.routing.shared,
                "dedicated_keys":self.peers.routing.keys(),
                "dedication_pending":self.store.as_ref().is_some_and(|s| s.keys() != self.peers.routing.keys()),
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
            session.discard_batch();
        }
        result
    }

    fn command(&mut self, session: &mut Session, line: &str) -> Result<Value> {
        if session.in_transaction() && session.generation != self.generation {
            return Err("transaction invalidated by halt".to_owned().into());
        }
        let (verb, arg) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        if matches!(
            verb,
            "checkpoint" | "halt" | "resume" | "restore" | "rebalance" | "promote"
        ) {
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
                self.commit(session, batch, None)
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
            let mut value = self.peers.one(0, &Request::Rules)??;
            value["rules"]
                .as_array_mut()
                .unwrap()
                .retain(|r| r.as_str().unwrap().starts_with(arg.trim()));
            return Ok(value);
        }
        if line.starts_with('{')
            || verb == "subscribe"
            || (session.network && line.starts_with('['))
        {
            if session.pending.is_some() {
                return Err("finish the open transaction first".to_owned().into());
            }
            // Concurrent writers can submit a complete batch without racing
            // to guess the next global epoch. Only numbered batches retry.
            if line.starts_with('[') {
                let changes = serde_json::from_str(line).map_err(|e| e.to_string())?;
                return self.commit(session, changes, None);
            }
            if line.starts_with('{') {
                let batch: Batch = serde_json::from_str(line).map_err(|e| e.to_string())?;
                return self.commit(session, batch.changes, Some(batch.epoch));
            }
            let names = if arg.trim() == "*" {
                None
            } else {
                Some(serde_json::from_str(arg).map_err(|e| e.to_string())?)
            };
            self.filter(&names)?;
            session.subscriptions = names;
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
        self.commit(session, vec![line.into()], None)
    }
}

fn row_count(response: &Value) -> u64 {
    response["tables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["count"].as_u64().unwrap())
        .sum()
}

fn apply(peers: &mut Fleet, schema: &mut Schema, changes: &[String]) -> Result<Value> {
    let mut next = schema.clone();
    let active = prepare(&peers.routing, &mut next, changes, false)?;
    let result = merge_delta(dispatch(peers, &active)?.into_iter())?;
    *schema = next;
    Ok(result)
}

struct Plan {
    // Original changes for the journal and number of consecutive replies.
    transactions: Vec<(Vec<String>, usize)>,
    requests: Vec<(usize, Request)>,
}

fn plan<'a>(
    candidates: impl Iterator<Item = (&'a str, &'a Session)>,
    routing: &Routing,
    known: &Schema,
    subscriptions: &Option<Vec<String>>,
    limit: u64,
) -> Plan {
    let mut transactions = Vec::new();
    let mut requests = Vec::new();
    let mut seen = vec![false; routing.len()];
    let mut bytes = 0;
    let mut schema = known.clone();
    for (line, session) in candidates {
        bytes += line.len();
        if bytes > MAX_INPUT
            || session.in_transaction()
            || session.subscriptions != *subscriptions
            || !line.trim_start().starts_with('[')
        {
            break;
        }
        let Ok(changes) = serde_json::from_str::<Vec<String>>(line) else {
            break;
        };
        let Ok(active) = prepare(routing, &mut schema, &changes, true) else {
            break;
        };
        if active.is_empty()
            || schema.len() != known.len()
            || active.iter().any(|(id, _)| seen[*id])
        {
            break;
        }
        for (id, _) in &active {
            seen[*id] = true;
        }
        transactions.push((changes, active.len()));
        requests.extend(active);
        if transactions.len() as u64 == limit || requests.len() == routing.len() {
            break;
        }
    }

    Plan {
        transactions,
        requests,
    }
}

fn prepare(
    routing: &Routing,
    next: &mut Schema,
    changes: &[String],
    facts_only: bool,
) -> Result<Vec<(usize, Request)>> {
    let mut partitions = vec![Vec::new(); routing.len()];
    for line in changes {
        let line = line.trim();
        let sign = if line.starts_with('-') { '-' } else { '+' };
        let body = line.strip_prefix(['+', '-']).unwrap_or(line);
        let target = placement::route(body, false, next, routing)?;
        let statement = format!("{sign}{body}");
        if let Some(i) = target {
            partitions[i].push(statement);
        } else if facts_only {
            return Err("rule change requires serial dispatch".to_owned().into());
        } else {
            for batch in &mut partitions {
                batch.push(statement.clone());
            }
        }
    }
    let active: Vec<_> = partitions
        .into_iter()
        .enumerate()
        .filter(|(_, batch)| !batch.is_empty())
        .map(|(id, batch)| (id, Request::Stage(batch)))
        .collect();
    Ok(active)
}

fn dispatch(peers: &mut Fleet, active: &[(usize, Request)]) -> Result<Vec<Reply>> {
    let staged = peers.batch(active.iter().map(|(id, req)| (*id, req)))?;
    if let Err(err) = replies(staged) {
        for reply in peers.batch(active.iter().map(|(id, _)| (*id, &Request::Abort)))? {
            reply.map_err(io::Error::other)?;
        }
        return Err(err);
    }
    Ok(peers.batch(active.iter().map(|(id, _)| (*id, &Request::Commit)))?)
}

fn merge_delta(replies: impl ExactSizeIterator<Item = Reply>) -> io::Result<Value> {
    let merge = replies.len() > 1;
    let mut result = json!({"added":[], "removed":[]});
    for reply in replies {
        let mut delta = reply.map_err(io::Error::other)?;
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
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_at_first_conflicting_partition_or_checkpoint() {
        let routing = Routing::new(4, &[json!(10)]).unwrap();
        let known = Schema::from([("T".into(), 2)]);
        let session = Session::network();
        let inputs = [
            r#"["T(0,1)","T(10,2)","-T(0,1)"]"#,
            r#"["T(1,3)"]"#,
            r#"["T(2,4)","T(4,5)"]"#,
            r#"["T(3,6)"]"#,
        ];
        assert_eq!(routing.partition("4"), routing.partition("0"));
        let batch = |limit| {
            plan(
                inputs.into_iter().map(|line| (line, &session)),
                &routing,
                &known,
                &None,
                limit,
            )
        };
        let group = batch(8);
        assert_eq!(group.transactions.len(), 2);
        assert_eq!(group.requests.len(), 3);
        assert_eq!(group.transactions[0].1, 2);
        assert!(matches!(&group.requests[0].1, Request::Stage(changes)
            if changes == &["+T(0,1)", "-T(0,1)"]));
        assert_eq!(batch(1).transactions.len(), 1);
    }

    #[test]
    fn never_include_or_skip_a_barrier() {
        let routing = Routing::new(4, &[]).unwrap();
        let known = Schema::from([("T".into(), 2)]);
        let session = Session::network();
        let filtered = Session {
            subscriptions: Some(vec![]),
            ..Session::network()
        };
        let open = Session {
            pending: Some(vec![]),
            ..Session::network()
        };
        for (line, client) in [
            ("status", &session),
            ("[]", &session),
            ("[invalid", &session),
            (r#"["T(1)"]"#, &session),
            (r#"["New(1,1)"]"#, &session),
            (r#"["T(t,x) :- T(t,x)"]"#, &session),
            (r#"["T(1,1)"]"#, &filtered),
            (r#"["T(1,1)"]"#, &open),
            (r#"{"epoch":2,"changes":["T(1,1)"]}"#, &session),
        ] {
            let inputs = [
                (r#"["T(0,1)"]"#, &session),
                (line, client),
                (r#"["T(2,1)"]"#, &session),
            ];
            let group = plan(inputs.into_iter(), &routing, &known, &None, 8);
            assert_eq!(group.transactions.len(), 1, "{line}");
            assert_eq!(group.requests.len(), 1, "{line}");
        }
    }
}
