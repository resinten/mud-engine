//! In-memory positive Datalog with set semantics.
use serde_json::{json, Value};
use std::collections::{BTreeMap as Map, BTreeSet as Set};
mod checkpoint;
#[cfg(feature = "debug-server")]
mod debug;
pub use checkpoint::CheckpointFormat;
mod facts;
use facts::{Dictionary, Id, Row, Settings};
pub use facts::{Fact, Scalar, ScalarRef};
mod ivm;
use ivm::{Batch, Store};
pub use ivm::{Compaction, PreparedQuery};
mod ffi;
type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Ord, PartialOrd, Eq, PartialEq)]
struct Atom(String, Vec<String>);
impl Atom {
    fn render(&self) -> String {
        format!("{}({})", self.0, self.1.join(", "))
    }
}
fn variable(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
}
struct Parser<'a>(&'a str);
impl Parser<'_> {
    fn take(&mut self, s: &str) -> bool {
        self.0 = self.0.trim_start();
        if let Some(rest) = self.0.strip_prefix(s) {
            self.0 = rest;
            true
        } else {
            false
        }
    }
    fn atom(&mut self) -> Result<Atom> {
        let name = self.term()?;
        if !variable(&name) || !self.take("(") {
            return Err("expected predicate(args)".into());
        }
        let mut terms = vec![];
        if !self.take(")") {
            loop {
                terms.push(self.term()?);
                if self.take(")") {
                    break;
                }
                if !self.take(",") {
                    return Err("expected comma or )".into());
                }
            }
        }
        Ok(Atom(name, terms))
    }
    fn term(&mut self) -> Result<String> {
        let s = self.0.trim_start();
        if s.starts_with('"') {
            let mut stream = serde_json::Deserializer::from_str(s).into_iter::<String>();
            let v = stream.next().unwrap().map_err(|e| e.to_string())?;
            self.0 = &s[stream.byte_offset()..];
            return Ok(json!(v).to_string());
        }
        let len = s
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
            .count();
        let (t, rest) = s.split_at(len);
        self.0 = rest;
        if variable(t) && !t.contains('-') {
            Ok(t.into())
        } else {
            t.parse::<i64>()
                .map(|n| n.to_string())
                .map_err(|_| "expected identifier, quoted string or integer".into())
        }
    }
    fn body(&mut self) -> Result<Vec<Atom>> {
        let mut atoms = vec![self.atom()?];
        while self.take(",") {
            atoms.push(self.atom()?)
        }
        Ok(atoms)
    }
    fn end(&mut self) -> Result<()> {
        self.take(".");
        if self.0.trim().is_empty() {
            Ok(())
        } else {
            Err("trailing input".into())
        }
    }
}
fn value(s: &str) -> Value {
    serde_json::from_str(s).expect("canonical literal")
}
impl Store {
    fn query_body(&self, q: &str) -> Result<Vec<Atom>> {
        let mut p = Parser(q);
        let body = p.body()?;
        p.end()?;
        let mut arities = Map::new();
        for a in &body {
            self.check(a)?;
            if arities
                .insert(&a.0, a.1.len())
                .is_some_and(|n| n != a.1.len())
            {
                return Err("inconsistent query arity".into());
            }
        }
        Ok(body)
    }

    fn check(&self, a: &Atom) -> Result<()> {
        self.check_arity(&a.0, a.1.len())
    }
    fn check_arity(&self, name: &str, arity: usize) -> Result<()> {
        if let Some(t) = self.tables.get(name) {
            if t.arity != arity {
                return Err(format!("{} expects {} arguments", name, t.arity));
            }
        }
        Ok(())
    }
}
/// One independent world. Queries always read committed data.
#[derive(Default)]
pub struct Engine {
    live: Store,
    settings: Settings,
    batch: Option<Batch>,
    profiling: bool,
    profile: Option<Value>,
    #[cfg(feature = "debug-server")]
    debugger: Option<debug::Server>,
}
impl Engine {
    /// Configure the commit propagation budget. One (the default) runs inline.
    /// Larger budgets create a private pool that survives checkpoint loads.
    pub fn with_threads(threads: usize) -> Result<Self> {
        if threads == 0 || threads > rayon::max_num_threads() {
            return Err(format!(
                "threads must be between 1 and {}",
                rayon::max_num_threads()
            ));
        }
        let mut engine = Self::default();
        if threads > 1 {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .thread_name(|i| format!("mud-commit-{i}"))
                .build()
                .map_err(|e| format!("creating commit workers: {e}"))?;
            engine.settings.pool = Some(pool);
        }
        Ok(engine)
    }

    /// Maximum number of threads used to evaluate a propagation wave.
    pub fn threads(&self) -> usize {
        self.settings
            .pool
            .as_ref()
            .map_or(1, rayon::ThreadPool::current_num_threads)
    }

    pub fn in_transaction(&self) -> bool {
        self.batch.is_some()
    }
    /// Apply only fact and rule changes in order, returning one net commit.
    /// This never joins or cancels a caller's existing transaction.
    pub fn apply(&mut self, commands: impl IntoIterator<Item = impl AsRef<str>>) -> Result<Value> {
        if self.in_transaction() {
            return Err("apply requires no open transaction".into());
        }
        self.execute("begin")?;
        for line in commands {
            let line = line.as_ref().trim();
            let cmd = line.split_whitespace().next().unwrap_or("");
            if line.starts_with('?')
                || matches!(
                    cmd,
                    "begin"
                        | "commit"
                        | "rollback"
                        | "compact"
                        | "load"
                        | "save"
                        | "verify"
                        | "rules"
                        | "tables"
                )
            {
                self.execute("rollback")?;
                return Err("apply accepts only fact and rule changes".into());
            }
            // execute cancels the transaction on a parse or validation error.
            self.execute(line)?;
        }
        self.execute("commit")
    }

    /// Execute one command. Any error cancels an open transaction.
    pub fn execute(&mut self, line: &str) -> Result<Value> {
        let result = self.command(line.trim());
        if result.is_err() {
            self.batch = None
        }
        result
    }
    /// Same protocol as the executable, including error objects.
    pub fn respond(&mut self, line: &str) -> String {
        self.execute(line)
            .unwrap_or_else(|e| json!({"error":e}))
            .to_string()
    }
    fn command(&mut self, line: &str) -> Result<Value> {
        let ok = json!({"ok":true});
        let (cmd, arg) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        match line {
            "compact" => {
                let report = self.compact()?;
                return Ok(json!({
                    "symbols_before": report.symbols_before,
                    "symbols_after": report.symbols_after,
                    "reclaimed": report.reclaimed(),
                }));
            }
            "begin" => {
                if self.batch.is_some() {
                    return Err("already in transaction".into());
                }
                self.batch = Some(Batch::default());
                return Ok(ok);
            }
            "rollback" | "commit" => {
                let batch = self.batch.take().ok_or("no transaction")?;
                if line == "rollback" {
                    return Ok(ok);
                }
                return Ok(self.commit(batch));
            }
            _ => {}
        }
        if matches!(cmd, "save" | "load" | "verify") {
            let arg = arg.trim();
            let path = if arg.starts_with('"') {
                serde_json::from_str::<String>(arg).map_err(|e| e.to_string())?
            } else {
                arg.to_owned()
            };
            if path.is_empty() {
                return Err(format!("usage: {cmd} <path>"));
            }
            match cmd {
                "save" => self.save(&path)?,
                "load" => self.load(&path)?,
                _ => Self::verify(&path)?,
            }
            return Ok(json!({"ok":true,"checkpoint":cmd,"path":path}));
        }
        if cmd == "tables" {
            return Ok(
                json!({"tables":self.live.tables.iter().filter(|(n,_)|n.starts_with(arg.trim())).map(|(n,t)|json!({"name":n,"arity":t.arity,"count":t.rows.len()})).collect::<Vec<_>>()}),
            );
        }
        if cmd == "rules" {
            return Ok(
                json!({"rules":self.live.rules.keys().filter(|(h,_)|h.0.starts_with(arg.trim())).map(|(h,b)|format!("{} :- {}",h.render(),b.iter().map(Atom::render).collect::<Vec<_>>().join(", "))).collect::<Vec<_>>()}),
            );
        }
        if let Some(q) = line.strip_prefix('?') {
            let body = self.live.query_body(q)?;
            return Ok(json!({"rows":self.live.join(&body)}));
        }
        let start = self.profiling.then(std::time::Instant::now);
        let delete = line.starts_with('-');
        let (head, body) = parse_statement(line.strip_prefix(['+', '-']).unwrap_or(line))?;
        let automatic = self.batch.is_none();
        let batch = self.batch.get_or_insert_with(Batch::default);
        batch.stage(&self.live, &self.settings, head, body, !delete)?;
        if let Some(start) = start {
            batch.staging_ns += start.elapsed().as_nanos() as u64;
        }
        if automatic {
            self.command("commit")
        } else {
            Ok(ok)
        }
    }
}

fn parse_statement(line: &str) -> Result<(Atom, Vec<Atom>)> {
    let mut p = Parser(line);
    let head = p.atom()?;
    let body = if p.take(":-") { p.body()? } else { vec![] };
    p.end()?;
    for term in &head.1 {
        if variable(term) && (term == "_" || !body.iter().any(|a| a.1.contains(term))) {
            return Err(format!("unbound variable {term}, quote string constants"));
        }
    }
    Ok((head, body))
}
