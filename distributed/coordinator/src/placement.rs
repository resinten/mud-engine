//! Conservative placement check for the keyed subset of MUD Datalog.
//! The engine remains responsible for rule safety and evaluation.
use std::collections::BTreeMap;

pub type Schema = BTreeMap<String, usize>;

#[derive(Debug, PartialEq, Eq)]
enum Key {
    Literal(String),
    Variable(String),
}

// Canonical JSON preserves the distinction between integer 1 and text "1".
// This routing function is part of the on-disk and worker protocol version.
fn owner(value: &str, workers: usize) -> usize {
    let hash = value.bytes().fold(0xcbf29ce484222325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    (hash % workers as u64) as usize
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
    workers: usize,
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
        Key::Literal(value) => Ok(Some(owner(&value, workers))),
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
            route(&statement, false, &mut Schema::new(), 97).unwrap(),
            Some(shard)
        );
    }
}
