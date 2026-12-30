//! Incremental maintenance with support counts and recursive delete/rederive.
mod compact;
pub use compact::Compaction;
mod compiled;
mod delta;
#[cfg(test)]
mod join_order_tests;
mod prepared;
pub use prepared::PreparedQuery;
mod profile;
mod support;
use super::*;
use delta::Pending;
use profile::Observer;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

// Keep small commits and narrow recursive tails on the caller. Bound
// temporary batches even if the transaction contains millions of deltas.
const PARALLEL_MIN: usize = 128;
const WAVE_MAX: usize = 8192;

type Rule = (Atom, Vec<Atom>);
// Only interned IDs and tuples of IDs use the faster randomized hasher.
// Raw text, user-supplied facts and table names retain their default hashers.
type IdState = foldhash::fast::RandomState;
type IdMap<K, V> = HashMap<K, V, IdState>;
type Bucket = HashSet<Arc<Row>, IdState>;

// The ordered equality key preserves both IDs in full.
// The column list is canonicalized by Engine::create_index.
fn pack(a: Id, b: Id) -> u64 {
    (u64::from(a) << 32) | u64::from(b)
}

enum Composite {
    Pair(IdMap<u64, Bucket>),
    Wide(IdMap<Row, Bucket>),
}

impl Composite {
    fn insert(&mut self, cols: &[usize], row: &Arc<Row>) {
        let bucket = match self {
            Self::Pair(index) => index.entry(pack(row[cols[0]], row[cols[1]])).or_default(),
            Self::Wide(index) => index.entry(project(row, cols)).or_default(),
        };
        bucket.insert(row.clone());
    }

    fn remove(&mut self, cols: &[usize], row: &Row) {
        match self {
            Self::Pair(index) => remove_key(index, &pack(row[cols[0]], row[cols[1]]), row),
            Self::Wide(index) => remove_key(index, &project(row, cols), row),
        }
    }
}

fn remove_key<K: Eq + std::hash::Hash>(index: &mut IdMap<K, Bucket>, key: &K, row: &Row) {
    let bucket = index.get_mut(key).unwrap();
    bucket.remove(row);
    if bucket.is_empty() {
        index.remove(key);
    }
}

#[derive(Default)]
pub(super) struct Table {
    pub arity: usize,
    pub(super) facts: Set<Arc<Row>>,
    pub rows: Bucket,
    recursive: bool,
    // Distance to the last consumer for views eligible for consolidation.
    height: Option<usize>,
    extra: IdMap<Arc<Row>, usize>,
    indexes: Vec<IdMap<Id, Bucket>>,
    composites: Map<Vec<usize>, Composite>,
    // Share one immutable plan between the catalog and both dispatch indexes.
    // Each self-join occurrence is a distinct anchor for a delta.
    consumers: Dispatch<(Arc<Plan>, usize)>,
    producers: Dispatch<Arc<Plan>>,
}

impl Table {
    pub(super) fn new(arity: usize) -> Self {
        Self {
            arity,
            indexes: (0..arity).map(|_| IdMap::default()).collect(),
            ..Self::default()
        }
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
            index.entry(*key).or_default().insert(shared.clone());
        }
        for (columns, index) in &mut self.composites {
            index.insert(columns, &shared);
        }
        true
    }

    pub(super) fn create_index(&mut self, cols: &[usize]) {
        if cols.len() == 1 || self.composites.contains_key(cols) {
            return;
        }
        let mut index = if cols.len() == 2 {
            Composite::Pair(IdMap::default())
        } else {
            Composite::Wide(IdMap::default())
        };
        for row in &self.rows {
            index.insert(cols, row);
        }
        self.composites.insert(cols.to_vec(), index);
    }

    fn remove(&mut self, row: &Row) {
        self.rows.remove(row);
        for (index, key) in self.indexes.iter_mut().zip(row) {
            remove_key(index, key, row);
        }
        for (columns, index) in &mut self.composites {
            index.remove(columns, row);
        }
    }

    fn candidates(&self, terms: &[Term], b: &Binding) -> Option<&Bucket> {
        self.bucket(|c| terms[c].bound(b))
    }

    // Shared by compiled joins and structured lookups. A partial composite
    // key falls back to any other fully bound index, including single columns.
    fn bucket(&self, bound: impl Fn(usize) -> Option<Id>) -> Option<&Bucket> {
        let mut best = &self.rows;
        for (c, index) in self.indexes.iter().enumerate() {
            if let Some(key) = bound(c) {
                let bucket = index.get(&key)?;
                if bucket.len() < best.len() {
                    best = bucket
                }
            }
        }
        if best.len() > 1 {
            for (columns, index) in &self.composites {
                let bucket = match index {
                    Composite::Pair(index) => {
                        let (Some(a), Some(b)) = (bound(columns[0]), bound(columns[1])) else {
                            continue;
                        };
                        index.get(&pack(a, b))?
                    }
                    Composite::Wide(index) => {
                        let Some(key) = columns.iter().map(|&c| bound(c)).collect::<Option<Row>>()
                        else {
                            continue;
                        };
                        index.get(&key)?
                    }
                };
                if bucket.len() < best.len() {
                    best = bucket
                }
            }
        }
        Some(best)
    }

    pub(super) fn project_many<'a>(
        &self,
        dict: &'a Dictionary,
        patterns: &[Vec<Option<ScalarRef<'_>>>],
    ) -> Vec<Vec<Vec<&'a Scalar>>> {
        let mut key = Row::from_elem(0, self.arity);
        let mut outputs = Vec::with_capacity(self.arity);
        let mut matches = Vec::new();
        patterns
            .iter()
            .map(|pattern| {
                outputs.clear();
                for (c, field) in pattern.iter().enumerate() {
                    if let Some(field) = field {
                        let Some(id) = dict.lookup(field) else {
                            return vec![];
                        };
                        key[c] = id;
                    } else {
                        outputs.push(c);
                    }
                }
                if outputs.is_empty() {
                    return if self.rows.contains(&key) {
                        vec![vec![]]
                    } else {
                        vec![]
                    };
                }
                let bound = |c: usize| pattern[c].as_ref().map(|_| key[c]);
                let Some(bucket) = self.bucket(bound) else {
                    return vec![];
                };
                matches.clear();
                for row in bucket {
                    if row
                        .iter()
                        .enumerate()
                        .all(|(c, &v)| bound(c).is_none_or(|id| id == v))
                    {
                        matches.push(row);
                    }
                }
                // Match query()'s canonical ordering without sorting allocated strings.
                matches.sort_unstable_by(|a, b| {
                    for &c in &outputs {
                        if a[c] != b[c] {
                            return dict.literal(a[c]).cmp(dict.literal(b[c]));
                        }
                    }
                    std::cmp::Ordering::Equal
                });
                matches
                    .iter()
                    .map(|row| outputs.iter().map(|&c| dict.scalar(row[c])).collect())
                    .collect()
            })
            .collect()
    }
}

fn project(row: &[Id], cols: &[usize]) -> Row {
    let mut key = Row::with_capacity(cols.len());
    key.extend(cols.iter().map(|&c| row[c]));
    key
}

#[derive(Default)]
pub(super) struct Store {
    pub tables: Map<String, Table>,
    pub rules: Map<Rule, Arc<Plan>>,
    pub dict: Dictionary,
}

#[derive(Default)]
pub(super) struct Batch {
    pub(super) staging_ns: u64,
    pub(super) schema: Map<String, usize>,
    pub(super) facts: HashMap<Fact, bool>,
    rules: Map<Rule, bool>,
}

impl Batch {
    pub fn declare(
        &mut self,
        store: &Store,
        settings: &Settings,
        name: &str,
        arity: usize,
    ) -> Result<()> {
        if let Some(n) = self.schema.get(name) {
            if *n != arity {
                return Err(format!("{name} expects {n} arguments"));
            }
        } else {
            store.check_arity(name, arity)?;
            settings.check(name, arity)?;
            self.schema.insert(name.to_owned(), arity);
        }
        Ok(())
    }
    pub fn stage(
        &mut self,
        store: &Store,
        settings: &Settings,
        head: Atom,
        body: Vec<Atom>,
        add: bool,
    ) -> Result<()> {
        for a in std::iter::once(&head).chain(&body) {
            self.declare(store, settings, &a.0, a.1.len())?;
        }
        if body.is_empty() {
            let fields = head.1.iter().map(|s| Scalar::from_literal(s)).collect();
            self.facts.insert(Fact(head.0, fields), add);
        } else {
            self.rules.insert((head, body), add);
        }
        Ok(())
    }
}

#[derive(Clone, Eq, PartialEq, Hash)]
struct Tuple(String, Row);

// Compile constants to world-local IDs and variable names to slots once
// per installed rule. An ad hoc query cannot grow the dictionary.
type Binding = Vec<Option<Id>>;
enum Term {
    Any,
    Var(usize),
    Literal(Id),
}
impl Term {
    fn bound(&self, b: &Binding) -> Option<Id> {
        match self {
            Self::Any => None,
            Self::Var(i) => b[*i],
            Self::Literal(id) => Some(*id),
        }
    }
}
struct Pattern(String, Vec<Term>);
impl Pattern {
    fn compile(
        atom: &Atom,
        vars: &mut Map<String, usize>,
        resolve: &mut impl FnMut(Scalar) -> Option<Id>,
    ) -> Option<Self> {
        let mut terms = Vec::with_capacity(atom.1.len());
        for s in &atom.1 {
            terms.push(if s == "_" {
                Term::Any
            } else if variable(s) {
                let next = vars.len();
                Term::Var(*vars.entry(s.clone()).or_insert(next))
            } else {
                Term::Literal(resolve(Scalar::from_literal(s))?)
            });
        }
        Some(Self(atom.0.clone(), terms))
    }
    fn literals(&self) -> (Vec<usize>, Row) {
        self.1
            .iter()
            .enumerate()
            .filter_map(|(column, term)| match term {
                Term::Literal(id) => Some((column, *id)),
                _ => None,
            })
            .unzip()
    }

    fn bind(&self, mut b: Binding, row: &Row) -> Option<Binding> {
        for (term, &v) in self.1.iter().zip(row) {
            if let Some(id) = term.bound(&b) {
                if id != v {
                    return None;
                }
            } else if let Term::Var(i) = term {
                b[*i] = Some(v)
            }
        }
        Some(b)
    }
}

// One entry per anchor, even when several columns are fixed. Grouping by
// literal positions lets a delta probe once per shape instead of once per rule.
// Variables (including repeated variables) are still checked by Pattern::bind.
struct Dispatch<T> {
    unrestricted: Vec<T>,
    groups: Map<Vec<usize>, IdMap<Row, Vec<T>>>,
}

impl<T> Default for Dispatch<T> {
    fn default() -> Self {
        Self {
            unrestricted: Vec::new(),
            groups: Map::new(),
        }
    }
}

impl<T> Dispatch<T> {
    fn is_empty(&self) -> bool {
        self.unrestricted.is_empty() && self.groups.is_empty()
    }

    fn insert(&mut self, pattern: &Pattern, item: T) {
        let (columns, key) = pattern.literals();
        if columns.is_empty() {
            self.unrestricted.push(item);
        } else {
            self.groups
                .entry(columns)
                .or_default()
                .entry(key)
                .or_default()
                .push(item);
        }
    }

    fn remove(&mut self, pattern: &Pattern, matches: impl Fn(&T) -> bool) {
        let (columns, key) = pattern.literals();
        if columns.is_empty() {
            self.unrestricted.retain(|item| !matches(item));
            return;
        }
        let group = self.groups.get_mut(&columns).unwrap();
        let bucket = group.get_mut(&key).unwrap();
        bucket.retain(|item| !matches(item));
        if bucket.is_empty() {
            group.remove(&key);
        }
        if group.is_empty() {
            self.groups.remove(&columns);
        }
    }

    fn candidates<'a>(&'a self, row: &'a [Id]) -> impl Iterator<Item = &'a T> {
        let mut key = Row::new();
        self.unrestricted.iter().chain(
            self.groups
                .iter()
                .filter_map(move |(columns, group)| {
                    // The common one-literal probe needs no temporary allocation.
                    if let [c] = columns.as_slice() {
                        group.get(std::slice::from_ref(&row[*c]))
                    } else {
                        key.clear();
                        key.extend(columns.iter().map(|&c| row[c]));
                        group.get(&key)
                    }
                })
                .flatten(),
        )
    }
}

// Assign a join witness to its first changed body occurrence. This matters
// for self-joins and parallel waves where several inputs change together.
enum Changes<'a> {
    One(&'a Tuple),
    // Unary plans never need a wave index. Share it lazily across workers.
    Wave(
        &'a [Tuple],
        std::sync::OnceLock<HashSet<(&'a str, &'a Row)>>,
    ),
}

impl Changes<'_> {
    fn contains(&self, table: &str, row: &Row) -> bool {
        match self {
            Self::One(a) => a.0 == table && a.1 == *row,
            Self::Wave(wave, index) => index
                .get_or_init(|| wave.iter().map(|a| (a.0.as_str(), &a.1)).collect())
                .contains(&(table, row)),
        }
    }
}

#[derive(Clone, Copy)]
enum Walk<'a> {
    Query,
    Proofs,
    Delta(usize, &'a Changes<'a>),
}

// The original position determines witness ownership even when the order changes.
type JoinInput<'a> = (&'a Pattern, &'a Table, usize);

// Probe the live indexes instead of maintaining a second set of histograms.
// With no bound columns the estimate is table cardinality. Otherwise it is
// the exact number of candidates before residual equality and wave checks.
// Keep a narrow probe on later bindings to avoid re-costing common point joins.
const REPLAN_ABOVE: usize = 8;

#[inline]
fn choose_join<'a>(
    remaining: &[JoinInput<'a>],
    binding: &Binding,
    first: bool,
) -> (usize, Option<&'a Bucket>) {
    select_join(remaining.len(), first, |i| {
        let (atom, table, _) = remaining[i];
        table.candidates(&atom.1, binding)
    })
}

// Both walkers retain the winning bucket so the next step need not probe twice.
#[inline]
fn select_join<'a>(
    count: usize,
    first: bool,
    probe: impl Fn(usize) -> Option<&'a Bucket>,
) -> (usize, Option<&'a Bucket>) {
    let mut best = 0;
    let mut rows = probe(0);
    if count > 1 && (first || rows.is_some_and(|r| r.len() > REPLAN_ABOVE)) {
        let mut cost = rows.map_or(0, Bucket::len);
        for i in 1..count {
            // Keep a miss first for the next binding, but always probe it anew.
            if cost == 0 {
                break;
            }
            let other = probe(i);
            let size = other.map_or(0, Bucket::len);
            if size < cost {
                best = i;
                cost = size;
                rows = other;
            }
        }
    }
    (best, rows)
}

// A join level holds only the remaining candidates for its current input.
struct Frame<'a, 'd> {
    pattern: &'a Pattern,
    input: Binding,
    rows: std::collections::hash_set::Iter<'a, Arc<Row>>,
    once: bool,
    distinct: Option<HashSet<Binding>>,
    exclude: Option<&'d Changes<'d>>,
}

impl<'a, 'd> Frame<'a, 'd> {
    fn new(
        pattern: &'a Pattern,
        input: Binding,
        rows: &'a Bucket,
        walk: Walk<'d>,
        position: usize,
    ) -> Self {
        let once = matches!(walk, Walk::Query)
            && pattern
                .1
                .iter()
                .all(|t| matches!(t, Term::Any) || t.bound(&input).is_some());
        // Rows differing only in anonymous columns yield the same binding.
        let project = matches!(walk, Walk::Query)
            && !once
            && pattern.1.iter().any(|t| matches!(t, Term::Any));
        Self {
            pattern,
            input,
            rows: rows.iter(),
            once,
            distinct: project.then(HashSet::new),
            exclude: match walk {
                Walk::Delta(anchor, changes) if position < anchor => Some(changes),
                _ => None,
            },
        }
    }

    fn advance(&mut self, obs: &mut impl Observer) -> Option<Binding> {
        for row in self.rows.by_ref() {
            obs.candidates(1);
            if self
                .exclude
                .is_some_and(|changes| changes.contains(&self.pattern.0, row))
            {
                continue;
            }
            if let Some(b) = self.pattern.bind(self.input.clone(), row) {
                if let Some(seen) = &mut self.distinct {
                    if !seen.insert(b.clone()) {
                        continue;
                    }
                }
                if self.once {
                    self.rows = Default::default();
                }
                return Some(b);
            }
        }
        None
    }
}

pub(super) struct Plan {
    head: Pattern,
    body: Vec<Pattern>,
    slots: usize,
    anchors: Box<[compiled::Anchor]>,
}
impl Plan {
    fn new((head, body): &Rule, dict: &mut Dictionary) -> Self {
        let mut vars = Map::new();
        let mut intern = |s| Some(dict.intern(s));
        let head = Pattern::compile(head, &mut vars, &mut intern).unwrap();
        let body: Vec<_> = body
            .iter()
            .map(|a| Pattern::compile(a, &mut vars, &mut intern).unwrap())
            .collect();
        Self {
            anchors: compiled::Anchor::compile(&body, vars.len()),
            head,
            body,
            slots: vars.len(),
        }
    }
    fn empty(&self) -> Binding {
        vec![None; self.slots]
    }
}

impl Store {
    // Normal commits and checkpoint restore both declare tables first.
    pub fn install_rule(&mut self, rule: Rule) -> Option<Arc<Plan>> {
        let std::collections::btree_map::Entry::Vacant(entry) = self.rules.entry(rule) else {
            return None;
        };
        let plan = Arc::new(Plan::new(entry.key(), &mut self.dict));
        for (i, atom) in plan.body.iter().enumerate() {
            self.tables
                .get_mut(&atom.0)
                .unwrap()
                .consumers
                .insert(atom, (plan.clone(), i));
        }
        self.tables
            .get_mut(&plan.head.0)
            .unwrap()
            .producers
            .insert(&plan.head, plan.clone());
        entry.insert(plan.clone());
        Some(plan)
    }

    fn uninstall_rule(&mut self, rule: &Rule) -> Option<Arc<Plan>> {
        let plan = self.rules.remove(rule)?;
        for (i, atom) in plan.body.iter().enumerate() {
            self.tables
                .get_mut(&atom.0)
                .unwrap()
                .consumers
                .remove(atom, |(other, j)| *j == i && Arc::ptr_eq(other, &plan));
        }
        self.tables
            .get_mut(&plan.head.0)
            .unwrap()
            .producers
            .remove(&plan.head, |other| Arc::ptr_eq(other, &plan));
        Some(plan)
    }

    fn query_plan(&self, body: &[Atom]) -> Option<(Vec<Pattern>, Map<String, usize>)> {
        let mut vars = Map::new();
        let patterns = body
            .iter()
            .map(|a| Pattern::compile(a, &mut vars, &mut |s| self.dict.lookup(&s)))
            .collect::<Option<Vec<_>>>()?;
        Some((patterns, vars))
    }

    // Depth-first indexed join. A visitor can stop on the first complete
    // witness. Keep an explicit stack so long rules don't use the call stack.
    fn visit(
        &self,
        body: &[Pattern],
        walk: Walk<'_>,
        seed: Binding,
        obs: &mut impl Observer,
        mut emit: impl FnMut(&Binding) -> bool,
    ) -> bool {
        let mut order = Vec::with_capacity(body.len());
        for (i, a) in body.iter().enumerate() {
            if !matches!(walk, Walk::Delta(anchor, _) if anchor == i) {
                let Some(table) = self.tables.get(&a.0) else {
                    return false;
                };
                order.push((a, table, i));
            }
        }
        if order.is_empty() {
            if !matches!(walk, Walk::Query) {
                obs.derived();
            }
            return emit(&seed);
        }
        let mut stack = Vec::with_capacity(order.len());
        let mut next = Some(seed);
        let mut planned = 0;
        loop {
            if let Some(b) = next.take() {
                let depth = stack.len();
                if depth == order.len() {
                    if !matches!(walk, Walk::Query) {
                        obs.derived();
                    }
                    if emit(&b) {
                        return true;
                    }
                } else {
                    let (best, rows) = choose_join(&order[depth..], &b, depth == planned);
                    if best != 0 {
                        // Only reorder the unvisited suffix. A different winner
                        // can change which variables are bound at deeper levels.
                        order.swap(depth, depth + best);
                        planned = depth + 1;
                    } else if depth == planned {
                        planned += 1;
                    }
                    let (a, t, position) = order[depth];
                    if let Some(rows) = rows {
                        obs.probe(a, t, rows, |c| a.1[c].bound(&b));
                        stack.push(Frame::new(a, b, rows, walk, position));
                    }
                }
            }
            while next.is_none() {
                let Some(frame) = stack.last_mut() else {
                    return false;
                };
                next = frame.advance(obs);
                if next.is_none() {
                    stack.pop();
                }
            }
        }
    }

    pub fn exists(&self, body: &[Atom]) -> bool {
        if let [a] = body {
            if a.1.iter().all(|s| !variable(s)) {
                let Some(t) = self.tables.get(&a.0) else {
                    return false;
                };
                let row: Option<Row> =
                    a.1.iter()
                        .map(|s| self.dict.lookup(&Scalar::from_literal(s)))
                        .collect();
                return row.is_some_and(|r| t.rows.contains(&r));
            }
        }
        let Some((patterns, vars)) = self.query_plan(body) else {
            return false;
        };
        self.visit(
            &patterns,
            Walk::Query,
            vec![None; vars.len()],
            &mut (),
            |_| true,
        )
    }

    pub fn join(&self, body: &[Atom]) -> Vec<Value> {
        let Some((patterns, vars)) = self.query_plan(body) else {
            return vec![];
        };
        // Preserve lexical ordering of bindings across different ID allocations.
        let mut matches = Set::new();
        self.visit(
            &patterns,
            Walk::Query,
            vec![None; vars.len()],
            &mut (),
            |b| {
                matches.insert(
                    vars.values()
                        .map(|&i| self.dict.literal(b[i].unwrap()))
                        .collect::<Vec<_>>(),
                );
                false
            },
        );
        matches
            .into_iter()
            .map(|values| {
                Value::Object(
                    vars.keys()
                        .cloned()
                        .zip(values.into_iter().map(value))
                        .collect(),
                )
            })
            .collect()
    }

    fn derive(
        &self,
        plan: &Plan,
        walk: Walk<'_>,
        seed: Binding,
        obs: &mut impl Observer,
        emit: &mut impl FnMut(Tuple),
    ) {
        self.visit(&plan.body, walk, seed, obs, |b| {
            let mut row = Row::with_capacity(plan.head.1.len());
            row.extend(
                plan.head
                    .1
                    .iter()
                    .map(|term| term.bound(b).expect("validated head")),
            );
            emit(Tuple(plan.head.0.clone(), row));
            false
        });
    }

    fn derive_all(&self, plan: &Arc<Plan>, obs: &mut impl Observer, emit: &mut impl FnMut(Tuple)) {
        obs.rule(plan, |obs| {
            if plan.anchors.is_empty() {
                self.derive(plan, Walk::Proofs, plan.empty(), obs, emit);
            } else {
                plan.run(self, None, obs, emit);
            }
        });
    }

    fn propagate<'d>(
        &self,
        delta: &Tuple,
        changes: &'d Changes<'d>,
        obs: &mut impl Observer,
        emit: &mut impl FnMut(Tuple),
    ) {
        for (plan, i) in self.tables[&delta.0].consumers.candidates(&delta.1) {
            obs.rule(plan, |obs| {
                if !plan.anchors.is_empty() {
                    plan.run(self, Some((*i, &delta.1, changes)), obs, emit);
                } else if let Some(seed) = plan.body[*i].bind(plan.empty(), &delta.1) {
                    self.derive(plan, Walk::Delta(*i, changes), seed, obs, emit);
                }
            });
        }
    }

    // Workers share an immutable view of the indexes and own their output
    // queues. Only the caller mutates tables between waves.
    fn propagate_wave<P: Observer>(
        &self,
        pool: Option<&rayon::ThreadPool>,
        wave: &[Tuple],
        obs: &mut P,
        emit: &mut impl FnMut(Tuple),
    ) {
        let changes = Changes::Wave(wave, Default::default());
        if let [delta] = wave {
            return self.propagate(delta, &Changes::One(delta), obs, emit);
        }
        let Some(pool) = pool.filter(|_| wave.len() >= PARALLEL_MIN) else {
            for delta in wave {
                self.propagate(delta, &changes, obs, emit);
            }
            return;
        };
        let chunk = wave.len().div_ceil(pool.current_num_threads() * 4);
        let outputs: Vec<_> = pool.install(|| {
            wave.par_chunks(chunk)
                .map(|part| {
                    let mut local = Vec::new();
                    let mut worker = P::default();
                    for delta in part {
                        self.propagate(delta, &changes, &mut worker, &mut |a| local.push(a));
                    }
                    (local, worker)
                })
                .collect()
        });
        for (output, worker) in outputs {
            obs.merge_worker(worker);
            output.into_iter().for_each(&mut *emit);
        }
    }

    fn supported(&self, a: &Tuple, obs: &mut impl Observer) -> bool {
        self.tables[&a.0].recursive
            && self.tables[&a.0].producers.candidates(&a.1).any(|plan| {
                plan.head.bind(plan.empty(), &a.1).is_some_and(|seed| {
                    obs.rule(plan, |obs| {
                        self.visit(&plan.body, Walk::Query, seed, obs, |_| true)
                    })
                })
            })
    }

    fn encode(&self, mut rows: Vec<Tuple>) -> Value {
        let literal = |id: &Id| self.dict.literal(*id);
        rows.sort_unstable_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.iter().map(literal).cmp(b.1.iter().map(literal)))
        });
        Value::Array(
            rows.into_iter()
                .map(|Tuple(name, row)| {
                    let mut obj = serde_json::Map::new();
                    obj.insert("table".into(), Value::String(name));
                    obj.insert(
                        "row".into(),
                        Value::Array(row.iter().map(literal).map(value).collect()),
                    );
                    Value::Object(obj)
                })
                .collect(),
        )
    }

    fn commit<P: Observer>(&mut self, batch: Batch, settings: &Settings, obs: &mut P) -> Value {
        let start = obs.start();
        if let Some(s) = obs.stats() {
            s.staging_ns = batch.staging_ns;
            s.facts = batch.facts.len();
            s.rules = batch.rules.len();
        }
        for (name, arity) in batch.schema {
            self.tables.entry(name.clone()).or_insert_with(|| {
                let mut t = Table::new(arity);
                if let Some(defs) = settings.indexes.get(&name) {
                    for cols in defs {
                        t.create_index(cols);
                    }
                }
                t
            });
        }
        let mut remove = VecDeque::new();
        let mut insert = VecDeque::new();
        for (Fact(name, fields), add) in batch.facts {
            let table = self.tables.get_mut(&name).unwrap();
            if add {
                let mut row = Row::with_capacity(fields.len());
                row.extend(fields.into_iter().map(|s| self.dict.intern(s)));
                // A late assertion can reuse an already derived row. Skip the
                // extra lookup for source tables with no producing rules.
                let shared = if table.producers.is_empty() {
                    None
                } else {
                    table.rows.get(&row).cloned()
                };
                let shared = shared.unwrap_or_else(|| Arc::new(Row::from_slice(&row)));
                if table.facts.insert(shared) {
                    insert.push_back(Tuple(name, row))
                }
            } else if let Some(row) = self.dict.lookup_row(&fields) {
                if table.facts.remove(&row) {
                    remove.push_back(Tuple(name, row))
                }
            }
        }
        obs.finish(start, |s| &mut s.input_ns);
        let mut pending = Pending::new(self, &mut remove, &mut insert, batch.rules.is_empty());
        let mut changed_rules = false;
        let mut new_rules = vec![];
        for (rule, add) in batch.rules {
            if add {
                new_rules.push(rule);
            } else if let Some(plan) = self.uninstall_rule(&rule) {
                changed_rules = true;
                obs.retire(&rule, &plan);
                self.derive_all(&plan, obs, &mut |a| remove.push_back(a));
            }
        }
        // Enumerate lost proofs before removing their last visible input.
        // Even cyclic proofs disappear when their only root is removed.
        let visible = |a: &Tuple| {
            settings
                .subscriptions
                .as_ref()
                .is_none_or(|s| s.contains(&a.0))
        };
        let mut removed = HashSet::new();
        let mut rederive = false;
        let mut retract = |store: &mut Store, a: Tuple, obs: &mut P| {
            let table = store.tables.get_mut(&a.0).unwrap();
            obs.remove(table, &a.1);
            rederive |= table.recursive;
            if table.recursive || visible(&a) {
                removed.insert(a);
            }
        };
        let pool = settings.pool.as_ref().filter(|_| !self.rules.is_empty());
        // Consume every lost support before deduplicating visible changes.
        let retractable = |store: &mut Store, a: &Tuple, obs: &mut P| {
            obs.lose(store.tables.get_mut(&a.0).unwrap(), &a.1, 1)
        };
        while !remove.is_empty() {
            if let Some(pool) = pool.filter(|_| remove.len() >= PARALLEL_MIN) {
                // Deduplicate while every old input is still visible. Removing
                // even one early could hide a lost proof from another worker.
                let distinct: HashSet<_> = remove
                    .drain(..remove.len().min(WAVE_MAX))
                    .filter(|a| retractable(self, a, obs))
                    .collect();
                let wave: Vec<_> = distinct.into_iter().collect();
                self.propagate_wave(Some(pool), &wave, obs, &mut |a| {
                    pending.route(self, a, -1, &mut remove)
                });
                for a in wave {
                    retract(self, a, obs);
                }
            } else {
                let a = remove.pop_front().unwrap();
                if retractable(self, &a, obs) {
                    self.propagate(&a, &Changes::One(&a), obs, &mut |item| {
                        pending.route(self, item, -1, &mut remove)
                    });
                    retract(self, a, obs);
                }
            }
        }

        // Only check surviving proofs after all overdeletions are complete.
        if rederive {
            let start = obs.start();
            let before = insert.len();
            if let Some(pool) = pool.filter(|_| removed.len() >= PARALLEL_MIN) {
                let (restored, work) = pool.install(|| {
                    removed
                        .par_iter()
                        .fold(
                            || (Vec::new(), P::default()),
                            |(mut rows, mut worker), a| {
                                if self.supported(a, &mut worker) {
                                    rows.push(a.clone());
                                }
                                (rows, worker)
                            },
                        )
                        .reduce(
                            || (Vec::new(), P::default()),
                            |(mut rows, mut left), (other, right)| {
                                rows.extend(other);
                                left.merge_worker(right);
                                (rows, left)
                            },
                        )
                });
                obs.merge_worker(work);
                insert.extend(restored);
            } else {
                insert.extend(removed.iter().filter(|a| self.supported(a, obs)).cloned());
            }
            if let Some(s) = obs.stats() {
                s.restored = insert.len() - before;
            }
            obs.finish(start, |s| &mut s.rederive_ns);
        }
        for rule in new_rules {
            if let Some(plan) = self.install_rule(rule) {
                changed_rules = true;
                self.derive_all(&plan, obs, &mut |a| insert.push_back(a));
            }
        }
        // Recursive rederivation may need rows hidden by subscriptions.
        if rederive {
            removed.retain(visible);
        }
        let mut added = vec![];
        let pool = settings.pool.as_ref().filter(|_| !self.rules.is_empty());
        let mut record = |a: Tuple| {
            if visible(&a) && !removed.remove(&a) {
                added.push(a);
            }
        };
        while !insert.is_empty() {
            if let Some(pool) = pool.filter(|_| insert.len() >= PARALLEL_MIN) {
                // Publish the whole wave first so joins between two new rows
                // work even when their deltas go to different workers.
                let wave: Vec<_> = insert
                    .drain(..insert.len().min(WAVE_MAX))
                    .filter(|a| obs.gain(self.tables.get_mut(&a.0).unwrap(), &a.1, 1))
                    .collect();
                self.propagate_wave(Some(pool), &wave, obs, &mut |a| {
                    pending.route(self, a, 1, &mut insert)
                });
                wave.into_iter().for_each(&mut record);
            } else {
                let a = insert.pop_front().unwrap();
                if obs.gain(self.tables.get_mut(&a.0).unwrap(), &a.1, 1) {
                    self.propagate(&a, &Changes::One(&a), obs, &mut |item| {
                        pending.route(self, item, 1, &mut insert)
                    });
                    record(a);
                }
            }
        }
        pending.flush(self, pool, obs, |a, add| {
            if visible(&a) {
                if add {
                    added.push(a);
                } else {
                    removed.insert(a);
                }
            }
        });
        if changed_rules {
            self.refresh_supports(false, obs);
        }
        let start = obs.start();
        if let Some(s) = obs.stats() {
            s.added = added.len();
            s.removed = removed.len();
        }
        let mut result = serde_json::Map::new();
        result.insert("added".into(), self.encode(added));
        result.insert("removed".into(), self.encode(removed.into_iter().collect()));
        obs.finish(start, |s| &mut s.output_ns);
        Value::Object(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_rows_share_storage_across_assertions_indexes_and_restore() {
        #[cfg(target_pointer_width = "64")]
        assert!(std::mem::size_of::<Row>() <= std::mem::size_of::<Vec<Id>>());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rows.mud");
        for width in [0, 1, 2, 3, 4, 5, 8, 32] {
            let mut e = Engine::default();
            let cols = (0..width)
                .map(|c| format!("c{c}"))
                .collect::<Vec<_>>()
                .join(",");
            e.execute(&format!("View({cols}) :- Source({cols})"))
                .unwrap();
            let fields: Vec<_> = (0..width)
                .map(|c| match c % 2 {
                    0 => Scalar::Int(c as i64),
                    _ => Scalar::Text(c.to_string()),
                })
                .collect();
            let fact = |name: &str| Fact(name.into(), fields.clone());
            e.apply_facts(vec![fact("Source")], vec![]).unwrap();
            // Add direct support to a row that is already visible, then
            // backfill a composite index that can itself spill.
            e.apply_facts(vec![fact("View")], vec![]).unwrap();
            if width > 1 {
                e.create_index("View", (0..width).collect()).unwrap();
            }
            let check = |e: &Engine| {
                let t = &e.live.tables["View"];
                let row = t.rows.iter().next().unwrap();
                assert_eq!(row.spilled(), width > 4);
                assert!(Arc::ptr_eq(row, t.facts.get(row).unwrap()));
                assert_eq!(t.extra.get(row), Some(&1));
                for (index, id) in t.indexes.iter().zip(row.iter()) {
                    assert!(Arc::ptr_eq(row, index[id].get(row).unwrap()));
                }
                for index in t.composites.values() {
                    let bucket = match index {
                        Composite::Pair(index) => &index[&pack(row[0], row[1])],
                        Composite::Wide(index) => {
                            let (key, bucket) = index.get_key_value(row.as_ref()).unwrap();
                            assert_eq!(key.spilled(), width > 4);
                            bucket
                        }
                    };
                    assert!(Arc::ptr_eq(row, bucket.get(row).unwrap()));
                }
                assert!(e.contains("View", &fields).unwrap());
            };
            check(&e);
            e.save(&path).unwrap();
            e.load(&path).unwrap();
            check(&e);
            e.apply_facts(vec![], vec![fact("Source")]).unwrap();
            assert!(e.contains("View", &fields).unwrap());
            e.apply_facts(vec![], vec![fact("View")]).unwrap();
            let t = &e.live.tables["View"];
            assert!(t.rows.is_empty() && t.extra.is_empty());
            assert!(t.indexes.iter().all(HashMap::is_empty));
            assert!(t.composites.values().all(|index| match index {
                Composite::Pair(index) => index.is_empty(),
                Composite::Wide(index) => index.is_empty(),
            }));
        }
    }

    #[test]
    fn literal_dispatch_filters_anchors_and_proofs_and_prunes_empty_buckets() {
        let mut e = Engine::default();
        let join = "Pair(a,b) :- Watch(a,1,2), Watch(b,1,2)";
        for cmd in [
            "Any(x) :- Watch(x,_,_)",
            "Same(x) :- Watch(x,x,_)",
            "Out(x,1) :- Watch(x,1,_)",
            "Out(x,2) :- Watch(x,_,2)",
            "Out(x,3) :- Watch(x,2,1)",
            "Out(x,4) :- Watch(x,1,1)",
            "Out(x,5) :- Watch(x,1,2)",
            "Out(x,6) :- Watch(x,\"1\",2)",
            join,
            join,
        ] {
            e.execute(cmd).unwrap();
        }
        let check = |e: &Engine| {
            let id = |n| e.live.dict.lookup(&Scalar::Int(n)).unwrap();
            let watch = &e.live.tables["Watch"].consumers;
            // Two unrestricted, two one-column, one composite and two self-join anchors.
            assert_eq!(watch.candidates(&[id(3), id(1), id(2)]).count(), 7);
            assert_eq!(watch.candidates(&[id(3), id(2), id(2)]).count(), 3);
            assert_eq!(watch.candidates(&[id(3), id(3), id(3)]).count(), 2);
            assert_eq!(
                e.live.tables["Out"]
                    .producers
                    .candidates(&[id(3), id(1)])
                    .count(),
                1
            );
        };
        check(&e);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("literals.mud");
        e.save(&path).unwrap();
        e.load(&path).unwrap();
        check(&e);
        e.execute("Watch(3,1,2)").unwrap();
        e.execute("Watch(4,1,2)").unwrap();
        assert_eq!(
            e.execute("?Out(3,y)").unwrap()["rows"],
            json!([{"y":1},{"y":2},{"y":5}])
        );
        assert!(e.exists("Pair(3,4),Pair(4,3),Any(3)").unwrap());
        assert!(!e.exists("Same(3)").unwrap());
        e.execute(&format!("-{join}")).unwrap();
        assert!(!e.exists("Pair(_,_)").unwrap());
        e.execute("-Out(x,5) :- Watch(x,1,2)").unwrap();
        e.execute("Watch(5,1,2)").unwrap();
        assert!(!e.exists("Out(5,5)").unwrap());
        e.execute("-Out(x,1) :- Watch(x,1,_)").unwrap();
        assert!(!e.live.tables["Watch"]
            .consumers
            .groups
            .contains_key(&vec![1]));
        e.execute(join).unwrap();
        assert!(e.exists("Pair(5,3)").unwrap());
    }

    #[test]
    fn dispatch_tracks_occurrences_and_producers_across_edits_and_restore() {
        let mut e = Engine::default();
        let join = "Two(x,z) :- Edge(x,y), Edge(y,z)";
        for cmd in [
            join,
            join,
            "Two(x,y) :- Backup(x,y)",
            "Other(x) :- Edge(x,_)",
        ] {
            e.execute(cmd).unwrap();
        }
        let check = |e: &Engine| {
            let edge = &e.live.tables["Edge"];
            let two = &e.live.tables["Two"];
            assert_eq!(edge.consumers.unrestricted.len(), 3);
            assert_eq!(two.producers.unrestricted.len(), 2);
            assert!(two.consumers.unrestricted.is_empty());
            assert!(edge.producers.unrestricted.is_empty());
            let mut positions: Vec<_> = edge
                .consumers
                .unrestricted
                .iter()
                .filter(|(plan, _)| plan.head.0 == "Two")
                .map(|(_, i)| *i)
                .collect();
            positions.sort_unstable();
            assert_eq!(positions, [0, 1]);
        };
        check(&e);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dispatch.mud");
        e.save(&path).unwrap();
        e.load(path).unwrap();
        check(&e);

        // The middle edge must trigger both positions of the same rule.
        for cmd in ["Edge(1,2)", "Edge(3,4)", "Edge(2,3)", "Backup(1,3)"] {
            e.execute(cmd).unwrap();
        }
        assert!(e.exists("Two(1,3)").unwrap());
        assert!(e.exists("Two(2,4)").unwrap());
        e.execute(&format!("-{join}")).unwrap();
        assert_eq!(e.live.tables["Edge"].consumers.unrestricted.len(), 1);
        assert_eq!(e.live.tables["Two"].producers.unrestricted.len(), 1);
        assert!(e.exists("Two(1,3)").unwrap());
        assert!(!e.exists("Two(2,4)").unwrap());
        e.execute("-Backup(1,3)").unwrap();
        assert!(!e.exists("Two(1,3)").unwrap());
        e.execute("Edge(4,5)").unwrap();
        assert!(e.exists("Other(4)").unwrap());
        assert!(!e.exists("Two(3,5)").unwrap());
        e.execute(join).unwrap();
        check(&e);
        assert!(e.exists("Two(3,5)").unwrap());
    }

    #[test]
    fn pair_key_preserves_both_full_width_ids_and_column_order() {
        assert_eq!(pack(0, 0), 0);
        assert_eq!(pack(0, Id::MAX), u32::MAX as u64);
        assert_eq!(pack(Id::MAX, 0), 0xffff_ffff_0000_0000);
        assert_eq!(pack(Id::MAX, Id::MAX), u64::MAX);

        // Exercise actual backfill, incremental insertion and deletion with
        // boundary IDs without interning billions of application values.
        let mut table = Table::new(3);
        let ids = [0, 1, 1 << 31, Id::MAX];
        let cols = [0, 2];
        for a in ids {
            for b in ids {
                assert!(table.restore_row(Row::from_slice(&[a, 0, b]), false));
            }
        }
        table.create_index(&cols);
        for a in ids {
            assert!(table.restore_row(Row::from_slice(&[a, 1, a]), false));
            table.remove(&Row::from_slice(&[a, 0, a]));
        }
        let Composite::Pair(index) = &table.composites[cols.as_slice()] else {
            panic!("two-column index must use packed keys");
        };
        assert_eq!(index.len(), 16);
        for a in ids {
            for b in ids {
                let bucket = table.bucket(|c| [Some(a), None, Some(b)][c]).unwrap();
                assert_eq!(bucket.len(), 1);
                assert!(bucket.contains(&Row::from_slice(&[a, u32::from(a == b), b])));
            }
        }
        table.remove(&Row::from_slice(&[Id::MAX, 0, 1]));
        assert!(table
            .bucket(|c| [Some(Id::MAX), None, Some(1)][c])
            .is_none());
        assert_eq!(
            table
                .bucket(|c| [Some(Id::MAX), None, None][c])
                .unwrap()
                .len(),
            3
        );
    }

    #[test]
    fn composite_buckets_are_backfilled_and_maintained_on_derived_rows() {
        let mut e = Engine::default();
        e.execute("Out(tag,t,x) :- Watch(t,x,tag)").unwrap();
        for fact in [
            "Watch(1,1,3)",
            "Watch(1,2,4)",
            "Watch(2,1,5)",
            "Watch(3,1,6)",
            "Watch(1,3,7)",
        ] {
            e.execute(fact).unwrap();
        }
        let count = |e: &Engine| {
            let body = e.live.query_body("Out(tag,1,1)").unwrap();
            let (p, _) = e.live.query_plan(&body).unwrap();
            e.live.tables["Out"]
                .candidates(&p[0].1, &vec![None])
                .map_or(0, Bucket::len)
        };
        assert_eq!(count(&e), 3);
        e.create_index("Out", vec![2, 1]).unwrap();
        e.create_index("Out", vec![1, 2]).unwrap();
        assert_eq!(e.live.tables["Out"].composites.len(), 1);
        assert_eq!(count(&e), 1);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.mud");
        e.save(&path).unwrap();
        e.execute("-Watch(1,1,3)").unwrap();
        assert_eq!(count(&e), 0);
        e.execute("Watch(1,1,4)").unwrap();
        assert_eq!(count(&e), 1);
        e.load(&path).unwrap();
        assert_eq!(count(&e), 1);
        assert!(e.exists("Out(3,1,1)").unwrap());
    }
}
