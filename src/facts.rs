//! Native API. Keep the dictionary local to the world, never part of the wire format.
use super::*;
use indexmap::IndexMap;
use std::hash::{Hash, Hasher};

/// Fact values are distinct by type, including e.g. 1 and "1".
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Scalar {
    Text(String),
    Int(i64),
}

/// Borrowed input for bulk lookups. No owned string per probe.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ScalarRef<'a> {
    Text(&'a str),
    Int(i64),
}

impl<'a> From<&'a Scalar> for ScalarRef<'a> {
    fn from(value: &'a Scalar) -> Self {
        match value {
            Scalar::Text(s) => Self::Text(s),
            Scalar::Int(n) => Self::Int(*n),
        }
    }
}

// The dictionary accepts both forms as keys. Equivalent values must hash
// identically even if the representations change.
impl Hash for Scalar {
    fn hash<H: Hasher>(&self, state: &mut H) {
        ScalarRef::from(self).hash(state);
    }
}

impl indexmap::Equivalent<Scalar> for ScalarRef<'_> {
    fn equivalent(&self, other: &Scalar) -> bool {
        *self == ScalarRef::from(other)
    }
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
// Four IDs fit in the space of a Vec header on 64-bit targets with
// SmallVec's union layout. Arc<Row> still shares one row across indexes.
// Wider rows spill transparently. Only the logical IDs enter a checkpoint.
pub(super) type Row = smallvec::SmallVec<[Id; 4]>;

#[derive(Default)]
pub(super) struct Dictionary {
    // Append only: insertion positions are stable IDs. Keep both the typed
    // value and canonical spelling for direct projection and V1 checkpoints.
    symbols: IndexMap<Scalar, String>,
}

impl Dictionary {
    pub fn literal(&self, id: Id) -> &str {
        &self.symbols[id as usize]
    }

    pub fn scalar(&self, id: Id) -> &Scalar {
        self.symbols.get_index(id as usize).unwrap().0
    }

    pub fn lookup(&self, field: &(impl Hash + indexmap::Equivalent<Scalar>)) -> Option<Id> {
        self.symbols.get_index_of(field).map(|i| i as Id)
    }

    pub fn intern(&mut self, field: Scalar) -> Id {
        let entry = self.symbols.entry(field);
        let id = Id::try_from(entry.index()).expect("exhausted world symbol IDs");
        entry.or_insert_with_key(|v| match v {
            Scalar::Text(s) => serde_json::to_string(s).unwrap(),
            Scalar::Int(n) => n.to_string(),
        });
        id
    }

    pub fn lookup_row(&self, fields: &[Scalar]) -> Option<Row> {
        let mut row = Row::with_capacity(fields.len());
        for field in fields {
            row.push(self.lookup(field)?);
        }
        Some(row)
    }
}

fn column_length(mut sizes: impl Iterator<Item = usize>) -> Result<usize> {
    let n = sizes.next().unwrap_or(1);
    if sizes.any(|len| len != n) {
        return Err("columns must have equal lengths".into());
    }
    Ok(n)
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

    /// Apply equal-length typed columns for a single table in one transaction.
    /// A present, zero-column batch represents one nullary fact.
    pub fn apply_columns(
        &mut self,
        table: &str,
        add: Option<&[Vec<ScalarRef<'_>>]>,
        remove: Option<&[Vec<ScalarRef<'_>>]>,
    ) -> Result<Value> {
        if self.in_transaction() {
            return Err("apply_columns requires no open transaction".into());
        }
        validate_name(table)?;
        let mut batch = Batch::default();
        let mut width = None;
        for (columns, adding) in [(remove, false), (add, true)] {
            let Some(columns) = columns else { continue };
            let n = column_length(columns.iter().map(Vec::len))?;
            if width
                .replace(columns.len())
                .is_some_and(|w| w != columns.len())
            {
                return Err("add and remove must have the same arity".into());
            }
            self.live.check_arity(table, columns.len())?;
            if n == 0 {
                continue;
            }
            batch.declare(&self.live, &self.settings, table, columns.len())?;
            for i in 0..n {
                let fields = columns
                    .iter()
                    .map(|c| match c[i] {
                        ScalarRef::Text(s) => Scalar::Text(s.to_owned()),
                        ScalarRef::Int(v) => Scalar::Int(v),
                    })
                    .collect();
                batch.facts.insert(Fact(table.to_owned(), fields), adding);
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

    fn batch_table<T>(&self, name: &str, inputs: &[Vec<T>]) -> Result<Option<&ivm::Table>> {
        validate_name(name)?;
        let table = self.live.tables.get(name);
        if let Some(t) = table {
            if inputs.iter().any(|row| row.len() != t.arity) {
                return Err(format!("{name} expects {} arguments", t.arity));
            }
        }
        Ok(table)
    }

    /// Test complete rows in input order, reusing one hash key for the batch.
    pub fn contains_many(&self, table: &str, rows: &[Vec<ScalarRef<'_>>]) -> Result<Vec<bool>> {
        let Some(t) = self.batch_table(table, rows)? else {
            return Ok(vec![false; rows.len()]);
        };
        let mut key = Row::with_capacity(t.arity);
        Ok(rows
            .iter()
            .map(|row| {
                key.clear();
                for field in row {
                    let Some(id) = self.live.dict.lookup(field) else {
                        return false;
                    };
                    key.push(id);
                }
                t.rows.contains(&key)
            })
            .collect())
    }

    /// Project the independent None columns in input column order. Each input
    /// gets its own group of matches, borrowing values from the committed world.
    pub fn query_many(
        &self,
        table: &str,
        patterns: &[Vec<Option<ScalarRef<'_>>>],
    ) -> Result<Vec<Vec<Vec<&Scalar>>>> {
        let Some(t) = self.batch_table(table, patterns)? else {
            return Ok(vec![Vec::new(); patterns.len()]);
        };
        let mut groups = vec![Vec::new(); patterns.len()];
        t.visit_matches(
            &self.live.dict,
            patterns.len(),
            |i, c| patterns[i][c],
            |i, outputs, rows| {
                groups[i] = rows
                    .iter()
                    .map(|row| {
                        outputs
                            .iter()
                            .map(|&c| self.live.dict.scalar(row[c]))
                            .collect()
                    })
                    .collect();
            },
        );
        Ok(groups)
    }

    /// Like query_many with one fixed projection. None projects a whole
    /// column. All-unbound inputs request one full scan. The first return
    /// value contains cumulative row offsets, including an initial zero.
    pub fn query_columns<'a>(
        &'a self,
        table: &str,
        columns: &[Option<Vec<ScalarRef<'_>>>],
    ) -> Result<(Vec<usize>, Vec<Vec<&'a Scalar>>)> {
        validate_name(table)?;
        self.live.check_arity(table, columns.len())?;
        let n = column_length(columns.iter().flatten().map(Vec::len))?;
        let mut offsets = vec![0; n + 1];
        let mut values = vec![Vec::new(); columns.iter().filter(|c| c.is_none()).count()];
        if let Some(t) = self.live.tables.get(table) {
            t.visit_matches(
                &self.live.dict,
                n,
                |i, c| columns[c].as_ref().map(|col| col[i]),
                |i, outputs, rows| {
                    offsets[i + 1] = rows.len();
                    for (column, &c) in values.iter_mut().zip(outputs) {
                        column.extend(rows.iter().map(|row| self.live.dict.scalar(row[c])));
                    }
                },
            );
            for i in 0..n {
                offsets[i + 1] += offsets[i];
            }
        }
        Ok((offsets, values))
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
        assert_eq!(e.live.dict.symbols.len(), 2);
    }
}
