//! Delete/rederive (DRed) maintenance for positive, possibly recursive rules.
use super::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

type Rule = (Atom, Vec<Atom>);
type Bucket = HashSet<Arc<Row>>;

#[derive(Default)]
pub(super) struct Table {
    pub arity: usize,
    pub(super) facts: Set<Arc<Row>>,
    pub rows: Bucket,
    indexes: Vec<HashMap<String, Bucket>>,
}

impl Table {
    pub(super) fn new(arity: usize) -> Self {
        Self {
            arity,
            indexes: vec![HashMap::new(); arity],
            ..Self::default()
        }
    }
    fn insert(&mut self, row: &Row) -> bool {
        if self.rows.contains(row) {
            return false;
        }
        let shared = self
            .facts
            .get(row)
            .cloned()
            .unwrap_or_else(|| Arc::new(row.clone()));
        self.index_row(shared)
    }

    // Restore uses the same allocation for assertions and all index entries.
    pub(super) fn restore_row(&mut self, row: Row, asserted: bool) -> bool {
        let shared = Arc::new(row);
        if asserted {
            self.facts.insert(shared.clone());
        }
        self.index_row(shared)
    }

    fn index_row(&mut self, shared: Arc<Row>) -> bool {
        if !self.rows.insert(shared.clone()) {
            return false;
        }
        for (index, key) in self.indexes.iter_mut().zip(shared.iter()) {
            index.entry(key.clone()).or_default().insert(shared.clone());
        }
        true
    }

    fn remove(&mut self, row: &Row) {
        self.rows.remove(row);
        for (index, key) in self.indexes.iter_mut().zip(row) {
            let bucket = index.get_mut(key).unwrap();
            bucket.remove(row);
            if bucket.is_empty() {
                index.remove(key);
            }
        }
    }

    // Probe the smallest available bucket. Unification checks the other
    // columns, including repeated variables and literals.
    fn candidates(&self, terms: &Row, b: &Binding) -> Option<&Bucket> {
        let mut best = &self.rows;
        for (term, index) in terms.iter().zip(&self.indexes) {
            if let Some(key) = if variable(term) {
                b.get(term)
            } else {
                Some(term)
            } {
                let bucket = index.get(key)?;
                if bucket.len() < best.len() {
                    best = bucket
                }
            }
        }
        Some(best)
    }
}

#[derive(Default)]
pub(super) struct Store {
    pub tables: Map<String, Table>,
    pub rules: Set<Rule>,
}

// Last write wins within a transaction. Staging never copies committed rows.
#[derive(Default)]
pub(super) struct Batch {
    pub(super) schema: Map<String, usize>,
    facts: Map<Atom, bool>,
    rules: Map<Rule, bool>,
}

impl Batch {
    pub fn stage(&mut self, store: &Store, head: Atom, body: Vec<Atom>, add: bool) -> Result<()> {
        for a in std::iter::once(&head).chain(&body) {
            store.check(a)?;
            let n = self.schema.entry(a.0.clone()).or_insert(a.1.len());
            if *n != a.1.len() {
                return Err(format!("{} expects {n} arguments", a.0));
            }
        }
        if body.is_empty() {
            self.facts.insert(head, add);
        } else {
            self.rules.insert((head, body), add);
        }
        Ok(())
    }
}

fn bind(mut b: Binding, terms: &Row, row: &Row) -> Option<Binding> {
    for (term, v) in terms.iter().zip(row) {
        if term == "_" {
            continue;
        }
        if variable(term) {
            if let Some(prev) = b.get(term) {
                if prev != v {
                    return None;
                }
            } else {
                b.insert(term.clone(), v.clone());
            }
        } else if term != v {
            return None;
        }
    }
    Some(b)
}

impl Store {
    // All bindings at one step have the same bound columns. Choose a
    // selective next atom from a sample and probe separately for each row.
    fn matches(&self, body: &[Atom], skip: Option<usize>, seed: Binding) -> Vec<Binding> {
        let mut pending: Vec<_> = body
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != skip)
            .map(|(_, a)| a)
            .collect();
        let mut bindings = vec![seed];
        while !pending.is_empty() && !bindings.is_empty() {
            let (i, _) = pending
                .iter()
                .enumerate()
                .min_by_key(|(_, a)| {
                    self.tables
                        .get(&a.0)
                        .and_then(|t| t.candidates(&a.1, &bindings[0]))
                        .map_or(0, Bucket::len)
                })
                .unwrap();
            let atom = pending.swap_remove(i);
            let Some(table) = self.tables.get(&atom.0) else {
                return vec![];
            };
            // If only anonymous columns vary, one matching witness suffices.
            let existential = atom
                .1
                .iter()
                .all(|s| s == "_" || !variable(s) || bindings[0].contains_key(s));
            let mut next = Vec::new();
            for b in bindings {
                if let Some(rows) = table.candidates(&atom.1, &b) {
                    for row in rows {
                        if let Some(out) = bind(b.clone(), &atom.1, row) {
                            next.push(out);
                            if existential {
                                break;
                            }
                        }
                    }
                }
            }
            if !existential && atom.1.iter().any(|s| s == "_") {
                next.sort_unstable();
                next.dedup();
            }
            bindings = next;
        }
        bindings
    }

    pub fn join(&self, body: &[Atom]) -> Set<Binding> {
        self.matches(body, None, Binding::new())
            .into_iter()
            .collect()
    }

    fn derive(
        &self,
        (head, body): &Rule,
        skip: Option<usize>,
        seed: Binding,
        queue: &mut VecDeque<Atom>,
    ) {
        for b in self.matches(body, skip, seed) {
            let row = head
                .1
                .iter()
                .map(|s| b.get(s).unwrap_or(s).clone())
                .collect();
            queue.push_back(Atom(head.0.clone(), row));
        }
    }

    // Anchor each matching occurrence (including self-joins) to the delta.
    fn propagate(&self, delta: &Atom, queue: &mut VecDeque<Atom>) {
        for rule in &self.rules {
            for (i, a) in rule.1.iter().enumerate() {
                if a.0 == delta.0 {
                    if let Some(b) = bind(Binding::new(), &a.1, &delta.1) {
                        self.derive(rule, Some(i), b, queue);
                    }
                }
            }
        }
    }

    pub fn commit(&mut self, batch: Batch) -> Value {
        for (name, arity) in batch.schema {
            self.tables.entry(name).or_insert_with(|| Table::new(arity));
        }
        let mut remove = VecDeque::new();
        let mut insert = VecDeque::new();
        for (a, add) in batch.facts {
            let facts = &mut self.tables.get_mut(&a.0).unwrap().facts;
            if add {
                if facts.insert(Arc::new(a.1.clone())) {
                    insert.push_back(a)
                }
            } else if facts.remove(&a.1) {
                remove.push_back(a)
            }
        }
        let mut new_rules = vec![];
        for (rule, add) in batch.rules {
            if add {
                if !self.rules.contains(&rule) {
                    new_rules.push(rule)
                }
            } else if self.rules.remove(&rule) {
                self.derive(&rule, None, Binding::new(), &mut remove);
            }
        }

        // Enumerate lost proofs before removing their last visible input.
        // Even cyclic proofs disappear when their only root is removed.
        let mut removed = Set::new();
        while let Some(a) = remove.pop_front() {
            let table = &self.tables[&a.0];
            if table.facts.contains(&a.1) || !table.rows.contains(&a.1) {
                continue;
            }
            self.propagate(&a, &mut remove);
            self.tables.get_mut(&a.0).unwrap().remove(&a.1);
            removed.insert(a);
        }

        // Check only overdeleted heads for surviving alternative proofs.
        // Further consequences are restored by the insertion worklist.
        for a in &removed {
            for (head, body) in &self.rules {
                if head.0 != a.0 {
                    continue;
                }
                if let Some(seed) = bind(Binding::new(), &head.1, &a.1) {
                    if !self.matches(body, None, seed).is_empty() {
                        insert.push_back(a.clone());
                        break;
                    }
                }
            }
        }
        for rule in new_rules {
            self.derive(&rule, None, Binding::new(), &mut insert);
            self.rules.insert(rule);
        }
        let mut added = Set::new();
        while let Some(a) = insert.pop_front() {
            if self.tables.get_mut(&a.0).unwrap().insert(&a.1) {
                self.propagate(&a, &mut insert);
                if !removed.remove(&a) {
                    added.insert(a);
                }
            }
        }
        let encode = |set: Set<Atom>| {
            set.into_iter().map(|Atom(name,row)|json!({"table":name,"row":row.iter().map(|s|value(s)).collect::<Vec<_>>()})).collect::<Vec<_>>()
        };
        json!({"added":encode(added),"removed":encode(removed)})
    }
}
