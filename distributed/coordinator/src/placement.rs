//! Conservative placement check for the keyed subset of MUD Datalog.
//! The engine remains responsible for rule safety and evaluation.
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

pub type Schema = BTreeMap<String, usize>;

#[derive(Debug, PartialEq, Eq)]
enum Key {
    Literal(String),
    Variable(String),
}

// Canonical JSON preserves the distinction between integer 1 and text "1".
// This routing function is part of the on-disk and worker protocol version.
pub fn owner(value: &str, partitions: usize) -> usize {
    let hash = value.bytes().fold(0xcbf29ce484222325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    (hash % partitions as u64) as usize
}

/// Shared IDs come first. Dedicated keys append in manifest order, so adding
/// one never rehashes unrelated data. Wire literals are canonical JSON.
#[derive(Clone)]
pub struct Routing {
    pub shared: usize,
    keys: Vec<Value>,
    lookup: HashMap<String, usize>,
}

impl Routing {
    pub fn new(shared: usize, keys: &[Value]) -> Result<Self, String> {
        if !(1..=256).contains(&shared) {
            return Err("expected 1 to 256 shared partitions".into());
        }
        let mut routing = Self {
            shared,
            keys: vec![],
            lookup: HashMap::new(),
        };
        routing.extend(keys)?;
        Ok(routing)
    }

    /// Accept previously saved keys again at startup, without renumbering.
    pub fn extend(&mut self, keys: &[Value]) -> Result<(), String> {
        let mut seen = HashSet::new();
        for key in keys {
            if !key.is_string() && key.as_i64().is_none() {
                return Err("dedicated keys must be strings or signed 64-bit integers".into());
            }
            let literal = key.to_string();
            if !seen.insert(literal.clone()) {
                return Err("duplicate dedicated key".into());
            }
            if !self.lookup.contains_key(&literal) {
                if self.keys.len() >= 256 {
                    return Err("at most 256 dedicated keys".into());
                }
                self.lookup.insert(literal, self.len());
                self.keys.push(key.clone());
            }
        }
        Ok(())
    }

    pub fn keys(&self) -> &[Value] {
        &self.keys
    }
    pub fn len(&self) -> usize {
        self.shared + self.keys.len()
    }
    pub fn partition(&self, literal: &str) -> usize {
        self.lookup
            .get(literal)
            .copied()
            .unwrap_or_else(|| owner(literal, self.shared))
    }

    /// Expansion requires a multiple of the old shared count and an
    /// append-only list of dedicated keys. Each child has exactly one source.
    pub fn parent(&self, id: usize, previous: &Routing) -> usize {
        if id < self.shared {
            id % previous.shared
        } else {
            previous.partition(&self.keys[id - self.shared].to_string())
        }
    }
}

struct Cursor<'a>(&'a str);

impl<'a> Cursor<'a> {
    fn take(&mut self, token: &str) -> bool {
        self.0 = self.0.trim_start();
        if let Some(rest) = self.0.strip_prefix(token) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn word(&mut self) -> &'a str {
        let s = self.0.trim_start();
        let len = s
            .bytes()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
            .count();
        self.0 = &s[len..];
        &s[..len]
    }

    fn term(&mut self) -> Result<Key, String> {
        self.0 = self.0.trim_start();
        if self.0.starts_with('"') {
            let mut tokens = serde_json::Deserializer::from_str(self.0).into_iter::<String>();
            let text = tokens.next().unwrap().map_err(|e| e.to_string())?;
            self.0 = &self.0[tokens.byte_offset()..];
            return Ok(Key::Literal(serde_json::to_string(&text).unwrap()));
        }
        let negative = self.take("-");
        if negative && !self.0.starts_with(|c: char| c.is_ascii_digit()) {
            return Err("expected signed integer".into());
        }
        let word = self.word();
        if word.is_empty() {
            return Err("expected a term (every predicate needs a partition key)".into());
        }
        if word.as_bytes()[0].is_ascii_digit() {
            let number = if negative {
                format!("-{word}")
            } else {
                word.into()
            };
            let n = number
                .parse::<i64>()
                .map_err(|_| "invalid signed integer")?;
            Ok(Key::Literal(n.to_string()))
        } else {
            Ok(Key::Variable(word.into()))
        }
    }

    fn atom(&mut self, schema: &mut Schema) -> Result<Key, String> {
        let name = self.word();
        if name.is_empty() || name.as_bytes()[0].is_ascii_digit() || !self.take("(") {
            return Err("expected predicate(key, ...)".into());
        }
        let key = self.term()?;
        let mut arity = 1;
        while self.take(",") {
            self.term()?;
            arity += 1;
        }
        if !self.take(")") {
            return Err("expected )".into());
        }
        let expected = schema.entry(name.into()).or_insert(arity);
        if *expected != arity {
            return Err(format!("{name} expects {expected} arguments"));
        }
        Ok(key)
    }
}

// None means fan out. Query validation uses a scratch schema so a read
// cannot implicitly declare a table.
pub fn route(
    body: &str,
    query: bool,
    schema: &mut Schema,
    routing: &Routing,
) -> Result<Option<usize>, String> {
    let mut p = Cursor(body);
    let first = p.atom(schema)?;
    let rule = !query && p.take(":-");
    if rule || query {
        let mut more = rule || p.take(",");
        while more {
            let next = p.atom(schema)?;
            if next != first || matches!(&first, Key::Variable(v) if v == "_") {
                return Err(
                    "unsafe cross-partition join: put the same key first in every atom".into(),
                );
            }
            more = p.take(",");
        }
    }
    p.take(".");
    if !p.0.trim().is_empty() {
        return Err("unexpected trailing input".into());
    }
    match first {
        _ if rule => Ok(None), // replicate definitions, even literal-key rules
        Key::Literal(value) => Ok(Some(routing.partition(&value))),
        Key::Variable(_) if query => Ok(None),
        _ => Err("facts require a quoted string or integer partition key".into()),
    }
}

#[test]
fn version_one_shard_assignments_are_stable() {
    // These shard IDs must survive restarts, platforms and toolchain changes.
    // Changing them requires a state migration and a protocol version bump.
    for (key, shard) in [
        ("-0", 26),
        ("1", 40),
        ("-42", 17),
        (r#""0""#, 68),
        (r#""\u732b""#, 49),
    ] {
        let statement = format!("At({key},2)");
        assert_eq!(
            route(
                &statement,
                false,
                &mut Schema::new(),
                &Routing::new(97, &[]).unwrap()
            )
            .unwrap(),
            Some(shard)
        );
    }
}

// Largest partitions first. Tie-break by number of partitions for empty
// worlds and prefer the current home on a tie. Keep the old layout if the
// proposed moves do not improve the maximum estimated load.
pub fn balance(rows: &[u64], workers: usize, current: &[usize]) -> Vec<usize> {
    let mut ids: Vec<_> = (0..rows.len()).collect();
    ids.sort_by_key(|&i| std::cmp::Reverse(rows[i]));
    let mut loads = vec![(0u64, 0usize); workers];
    let mut owners = vec![0; rows.len()];
    let mut before = vec![0u64; workers];
    for id in ids {
        before[current[id]] += rows[id];
        let (worker, load) = loads
            .iter_mut()
            .enumerate()
            .min_by_key(|(worker, load)| (**load, *worker != current[id]))
            .unwrap();
        load.0 += rows[id];
        load.1 += 1;
        owners[id] = worker;
    }
    if loads.iter().map(|load| load.0).max() < before.into_iter().max() {
        owners
    } else {
        current.to_vec()
    }
}

#[test]
fn balance_moves_only_to_reduce_the_peak_and_stabilizes() {
    let rows = [100, 9, 80, 11];
    let plan = balance(&rows, 2, &[0, 1, 0, 1]);
    assert_eq!(plan, [0, 1, 1, 1]);
    assert_eq!(balance(&rows, 2, &plan), plan);
    assert_eq!(balance(&[1, 1, 1, 1], 2, &[0, 0, 1, 1]), [0, 0, 1, 1]);
}
