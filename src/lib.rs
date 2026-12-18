//! In-memory positive Datalog with set semantics.
use serde_json::{json, Value};
use std::collections::{BTreeMap as Map, BTreeSet as Set};
use std::sync::Arc;
mod ffi;
type Result<T> = std::result::Result<T, String>;
type Row = Vec<String>;
type Binding = Map<String, String>;
#[derive(Clone, Ord, PartialOrd, Eq, PartialEq)]
struct Atom(String, Row);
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
#[derive(Clone, Default)]
struct Table {
    arity: usize,
    facts: Arc<Set<Row>>,
    rows: Arc<Set<Row>>,
}
#[derive(Clone, Default)]
struct Store {
    tables: Map<String, Table>,
    rules: Set<(Atom, Vec<Atom>)>,
}
fn value(s: &str) -> Value {
    serde_json::from_str(s).expect("canonical literal")
}
impl Store {
    fn check(&self, a: &Atom) -> Result<()> {
        if let Some(t) = self.tables.get(&a.0) {
            if t.arity != a.1.len() {
                return Err(format!("{} expects {} arguments", a.0, t.arity));
            }
        }
        Ok(())
    }
    fn declare(&mut self, a: &Atom) -> Result<()> {
        self.check(a)?;
        self.tables.entry(a.0.clone()).or_insert_with(|| Table {
            arity: a.1.len(),
            ..Default::default()
        });
        Ok(())
    }
    fn join(&self, body: &[Atom]) -> Set<Binding> {
        let mut bindings = Set::from([Binding::new()]);
        for Atom(name, terms) in body {
            let mut next = Set::new();
            let Some(t) = self.tables.get(name) else {
                return next;
            };
            for b in bindings {
                'row: for row in t.rows.iter() {
                    let mut out = b.clone();
                    for (term, v) in terms.iter().zip(row) {
                        if term == "_" {
                            continue;
                        }
                        if variable(term) {
                            if out.entry(term.clone()).or_insert_with(|| v.clone()) != v {
                                continue 'row;
                            }
                        } else if term != v {
                            continue 'row;
                        }
                    }
                    next.insert(out);
                }
            }
            bindings = next;
        }
        bindings
    }
    // Reset only downstream relations. Starting from assertions removes
    // circular support after a deletion, even in mutually recursive rules.
    fn refresh(&mut self, mut dirty: Set<String>, old: &Store) -> Value {
        loop {
            let n = dirty.len();
            for (head, body) in &self.rules {
                if body.iter().any(|a| dirty.contains(&a.0)) {
                    dirty.insert(head.0.clone());
                }
            }
            if dirty.len() == n {
                break;
            }
        }
        for name in &dirty {
            let t = self.tables.get_mut(name).unwrap();
            t.rows = t.facts.clone();
        }
        loop {
            let mut changed = false;
            for (Atom(name, terms), body) in &self.rules {
                if !dirty.contains(name) {
                    continue;
                }
                let matches = self.join(body);
                let t = self.tables.get_mut(name).unwrap();
                for b in matches {
                    let row = terms
                        .iter()
                        .map(|s| b.get(s).unwrap_or(s).clone())
                        .collect();
                    changed |= Arc::make_mut(&mut t.rows).insert(row);
                }
            }
            if !changed {
                break;
            }
        }
        let mut added = vec![];
        let mut removed = vec![];
        let empty = Set::new();
        for name in dirty {
            let before = old.tables.get(&name).map_or(&empty, |t| t.rows.as_ref());
            let after = &self.tables[&name].rows;
            let fact =
                |r: &Row| json!({"table":name,"row":r.iter().map(|s|value(s)).collect::<Vec<_>>()});
            added.extend(after.difference(before).map(fact));
            removed.extend(before.difference(after).map(fact));
        }
        json!({"added":added,"removed":removed})
    }
}
/// One independent world. Queries always read committed data.
#[derive(Default)]
pub struct Engine {
    live: Store,
    batch: Option<(Store, Set<String>)>,
}
impl Engine {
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
            "begin" => {
                if self.batch.is_some() {
                    return Err("already in transaction".into());
                }
                self.batch = Some((self.live.clone(), Set::new()));
                return Ok(ok);
            }
            "rollback" | "commit" => {
                let (mut next, dirty) = self.batch.take().ok_or("no transaction")?;
                if line == "rollback" {
                    return Ok(ok);
                }
                let delta = next.refresh(dirty, &self.live);
                self.live = next;
                return Ok(delta);
            }
            _ => {}
        }
        if cmd == "tables" {
            return Ok(
                json!({"tables":self.live.tables.iter().filter(|(n,_)|n.starts_with(arg.trim())).map(|(n,t)|json!({"name":n,"arity":t.arity,"count":t.rows.len()})).collect::<Vec<_>>()}),
            );
        }
        if cmd == "rules" {
            return Ok(
                json!({"rules":self.live.rules.iter().filter(|(h,_)|h.0.starts_with(arg.trim())).map(|(h,b)|format!("{} :- {}",h.render(),b.iter().map(Atom::render).collect::<Vec<_>>().join(", "))).collect::<Vec<_>>()}),
            );
        }
        if let Some(q) = line.strip_prefix('?') {
            let mut p = Parser(q);
            let body = p.body()?;
            p.end()?;
            let mut arities = Map::new();
            for a in &body {
                self.live.check(a)?;
                if arities
                    .insert(&a.0, a.1.len())
                    .is_some_and(|n| n != a.1.len())
                {
                    return Err("inconsistent query arity".into());
                }
            }
            let rows: Vec<Value> = self
                .live
                .join(&body)
                .into_iter()
                .map(|b| Value::Object(b.into_iter().map(|(k, v)| (k, value(&v))).collect()))
                .collect();
            return Ok(json!({"rows":rows}));
        }
        let delete = line.starts_with('-');
        let mut p = Parser(line.strip_prefix(['+', '-']).unwrap_or(line));
        let head = p.atom()?;
        let body = if p.take(":-") { p.body()? } else { vec![] };
        p.end()?;
        for term in &head.1 {
            if variable(term) && (term == "_" || !body.iter().any(|a| a.1.contains(term))) {
                return Err(format!("unbound variable {term}, quote string constants"));
            }
        }
        let automatic = self.batch.is_none();
        let (next, dirty) = self
            .batch
            .get_or_insert_with(|| (self.live.clone(), Set::new()));
        next.declare(&head)?;
        for a in &body {
            next.declare(a)?
        }
        let name = head.0.clone();
        let changed = if body.is_empty() {
            let facts = Arc::make_mut(&mut next.tables.get_mut(&name).unwrap().facts);
            if delete {
                facts.remove(&head.1)
            } else {
                facts.insert(head.1)
            }
        } else if delete {
            next.rules.remove(&(head, body))
        } else {
            next.rules.insert((head, body))
        };
        if changed {
            dirty.insert(name);
        }
        if automatic {
            self.command("commit")
        } else {
            Ok(ok)
        }
    }
}
