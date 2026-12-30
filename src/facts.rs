//! Native API. Keep the dictionary local to the world, never part of the wire format.
use super::*;
use std::collections::HashMap;

/// Fact values are distinct by type, including e.g. 1 and "1".
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum Scalar {
    Text(String),
    Int(i64),
}

impl Scalar {
    // Called only on literals already validated by Parser.
    pub(super) fn from_literal(text: &str) -> Self {
        if text.starts_with('"') {
            Self::Text(serde_json::from_str(text).expect("canonical string"))
        } else {
            Self::Int(text.parse().expect("canonical integer"))
        }
    }
}

#[derive(Debug, Eq, PartialEq, Hash)]
pub struct Fact(pub String, pub Vec<Scalar>);

pub(super) type Id = u32;
pub(super) type Row = Vec<Id>;

#[derive(Default)]
pub(super) struct Dictionary {
    ids: HashMap<Scalar, Id>,
    // Cache the canonical spelling once per distinct value. This preserves
    // legacy ordering and the binary V1 checkpoint format across ID assignments.
    literals: Vec<String>,
}

impl Dictionary {
    pub fn literal(&self, id: Id) -> &str {
        &self.literals[id as usize]
    }

    pub fn lookup(&self, field: &Scalar) -> Option<Id> {
        self.ids.get(field).copied()
    }

    pub fn intern(&mut self, field: Scalar) -> Id {
        let literals = &mut self.literals;
        *self.ids.entry(field).or_insert_with_key(|v| {
            let id = Id::try_from(literals.len()).expect("exhausted world symbol IDs");
            literals.push(match v {
                Scalar::Text(s) => serde_json::to_string(s).unwrap(),
                Scalar::Int(n) => n.to_string(),
            });
            id
        })
    }

    pub fn lookup_row(&self, fields: &[Scalar]) -> Option<Row> {
        fields.iter().map(|v| self.lookup(v)).collect()
    }
}

fn validate_name(s: &str) -> Result<()> {
    if !variable(s) || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        return Err(format!("invalid predicate name: {s:?}"));
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Settings {
    pub pool: Option<rayon::ThreadPool>,
    pub indexes: Map<String, Set<Vec<usize>>>,
    pub subscriptions: Option<Set<String>>,
}

impl Settings {
    pub fn check(&self, name: &str, arity: usize) -> Result<()> {
        if self
            .indexes
            .get(name)
            .is_some_and(|defs| defs.iter().any(|cols| cols.iter().any(|&c| c >= arity)))
        {
            return Err(format!("index column outside {name}/{arity}"));
        }
        Ok(())
    }

    pub fn restore(&self, store: &mut Store) -> Result<()> {
        for (name, defs) in &self.indexes {
            if let Some(table) = store.tables.get_mut(name) {
                self.check(name, table.arity)?;
                for cols in defs {
                    table.create_index(cols);
                }
            }
        }
        Ok(())
    }
}

impl Engine {
    /// Apply removals followed by additions in one atomic commit.
    pub fn apply_facts(&mut self, add: Vec<Fact>, remove: Vec<Fact>) -> Result<Value> {
        if self.in_transaction() {
            return Err("apply_facts requires no open transaction".into());
        }
        let mut batch = Batch::default();
        for (changes, adding) in [(remove, false), (add, true)] {
            for fact in changes {
                validate_name(&fact.0)?;
                batch.declare(&self.live, &self.settings, &fact.0, fact.1.len())?;
                batch.facts.insert(fact, adding);
            }
        }
        Ok(self.live.commit(batch, &self.settings))
    }

    /// Test visible membership without parsing a query or materializing bindings.
    pub fn contains(&self, table: &str, fields: &[Scalar]) -> Result<bool> {
        validate_name(table)?;
        self.live.check_arity(table, fields.len())?;
        let Some(t) = self.live.tables.get(table) else {
            return Ok(false);
        };
        Ok(self
            .live
            .dict
            .lookup_row(fields)
            .is_some_and(|row| t.rows.contains(&row)))
    }

    /// Register a zero-based composite equality index, optionally before first use.
    pub fn create_index(&mut self, table: &str, mut columns: Vec<usize>) -> Result<()> {
        validate_name(table)?;
        if self.in_transaction() {
            return Err("create_index requires no open transaction".into());
        }
        columns.sort_unstable();
        if columns.is_empty() || columns.windows(2).any(|w| w[0] == w[1]) {
            return Err("index columns must be nonempty and unique".into());
        }
        if let Some(t) = self.live.tables.get_mut(table) {
            if columns.last().unwrap() >= &t.arity {
                return Err(format!("index column outside {table}/{}", t.arity));
            }
            t.create_index(&columns);
        }
        self.settings
            .indexes
            .entry(table.to_owned())
            .or_default()
            .insert(columns);
        Ok(())
    }

    /// Replace the output filter. Queries, rule evaluation and persistence are unaffected.
    pub fn subscribe(&mut self, tables: Vec<String>) -> Result<()> {
        for name in &tables {
            validate_name(name)?
        }
        self.settings.subscriptions = Some(tables.into_iter().collect());
        Ok(())
    }
    pub fn subscribe_all(&mut self) {
        self.settings.subscriptions = None;
    }

    /// Short-circuit at the first witness. Like execute, a query error aborts an open batch.
    pub fn exists(&mut self, pattern: &str) -> Result<bool> {
        let pattern = pattern.trim();
        let result = self
            .live
            .query_body(pattern.strip_prefix('?').unwrap_or(pattern))
            .map(|body| self.live.exists(&body));
        if result.is_err() {
            self.batch = None
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn symbols_are_typed_shared_and_read_only_for_misses() {
        let mut e = Engine::default();
        e.execute(r#"B(x,"1") :- A(x,1)"#).unwrap();
        let row = || Fact("A".into(), vec![Scalar::Text("1".into()), Scalar::Int(1)]);
        e.apply_facts(vec![row(), row()], vec![]).unwrap();
        assert!(e.contains("A", &row().1).unwrap());
        assert!(e.exists(r#"B("1","1")"#).unwrap());
        assert!(!e.exists(r#"A("missing",1)"#).unwrap());
        assert!(!e.contains("A", &[Scalar::Int(2), Scalar::Int(1)]).unwrap());
        e.apply_facts(
            vec![],
            vec![Fact("B".into(), vec![Scalar::Int(3), Scalar::Int(4)])],
        )
        .unwrap();
        assert_eq!(e.live.dict.ids.len(), 2);
        assert_eq!(e.live.dict.literals.len(), 2);
    }
}
