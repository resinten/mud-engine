//! Explicit maintenance between commits. No reference counts on the write path.
use super::*;

/// Counts of distinct typed values in the world's intern dictionary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compaction {
    pub symbols_before: usize,
    pub symbols_after: usize,
}

impl Compaction {
    pub fn reclaimed(&self) -> usize {
        self.symbols_before - self.symbols_after
    }
}

impl Engine {
    /// Synchronously reclaim unused values without saving or loading a file.
    /// This preserves committed rows, rules, indexes and local settings.
    /// Schedule at a suitable pause. An open transaction is left untouched.
    pub fn compact(&mut self) -> Result<Compaction> {
        if self.in_transaction() {
            return Err("compact requires no open transaction".into());
        }
        Ok(self.live.compact())
    }
}

// Stable retention in IndexMap makes a surviving ID's new position equal
// to the number of live IDs below it. One bitmap word and one prefix count
// per 64 original values avoid a full ID-to-ID array during memory pressure.
struct LiveIds {
    bits: Vec<u64>,
    prefix: Vec<usize>,
}

impl LiveIds {
    fn new(n: usize) -> Self {
        Self {
            bits: vec![0; n.div_ceil(64)],
            prefix: Vec::new(),
        }
    }

    fn mark(&mut self, id: Id) {
        self.bits[id as usize / 64] |= 1u64 << (id % 64);
    }

    fn contains(&self, id: usize) -> bool {
        self.bits[id / 64] & (1u64 << (id % 64)) != 0
    }

    fn prepare(&mut self) {
        let mut count = 0;
        self.prefix = self
            .bits
            .iter()
            .map(|word| {
                let start = count;
                count += word.count_ones() as usize;
                start
            })
            .collect();
    }

    fn remap(&self, id: Id) -> Id {
        debug_assert!(self.contains(id as usize));
        let word = id as usize / 64;
        let below = (1u64 << (id % 64)) - 1;
        (self.prefix[word] + (self.bits[word] & below).count_ones() as usize) as Id
    }
}

impl Store {
    fn compact(&mut self) -> Compaction {
        let symbols_before = self.dict.len();
        let mut live = LiveIds::new(symbols_before);
        // Each column index contains exactly the distinct IDs of visible
        // rows. Shared values need only one visit per column. Remember the
        // last ID per table in catalog order so unaffected indexes can stay.
        let mut maxima = Vec::with_capacity(self.tables.len());
        for table in self.tables.values() {
            let mut last = None;
            for &id in table.indexes.iter().flat_map(|index| index.keys()) {
                live.mark(id);
                last = last.max(Some(id));
            }
            maxima.push(last);
        }
        // Rules can mention constants absent from every row.
        for plan in self.rules.values() {
            for pattern in std::iter::once(&plan.head).chain(&plan.body) {
                for term in &pattern.1 {
                    if let Term::Literal(id) = term {
                        live.mark(*id);
                    }
                }
            }
        }
        let symbols_after = live.bits.iter().map(|w| w.count_ones() as usize).sum();
        let stats = Compaction {
            symbols_before,
            symbols_after,
        };
        if symbols_before == symbols_after {
            return stats;
        }

        let mut first_dead = symbols_before;
        self.dict.retain(|id| {
            let keep = live.contains(id);
            if !keep {
                first_dead = first_dead.min(id);
            }
            keep
        });
        // When only a suffix died, every surviving ID is already correct.
        if first_dead < symbols_after {
            live.prepare();
            for (table, last) in self.tables.values_mut().zip(maxima) {
                table.consumers = Dispatch::default();
                table.producers = Dispatch::default();
                if last.is_some_and(|id| id as usize > first_dead) {
                    table.remap(&live);
                }
            }
            // The catalog keys own the original literal spellings. Recompile
            // plans and dispatch keys without rerunning joins or emitting deltas.
            for (rule, _) in std::mem::take(&mut self.rules) {
                self.install_rule(rule);
            }
        }
        debug_assert_eq!(self.dict.len(), symbols_after);
        stats
    }
}

impl Table {
    fn remap(&mut self, live: &LiveIds) {
        // Release the old index references before rewriting this table.
        // No second world or serialized copy is needed. Keep classification
        // and support counts since this is a one-to-one renaming of live IDs.
        self.indexes = (0..self.arity).map(|_| IdMap::default()).collect();
        let columns: Vec<_> = std::mem::take(&mut self.composites).into_keys().collect();
        let rows = std::mem::take(&mut self.rows);
        for cols in columns {
            self.create_index(&cols);
        }
        let mut facts = std::mem::take(&mut self.facts);
        let mut extra = std::mem::take(&mut self.extra);
        self.rows.reserve(rows.len());
        self.extra.reserve(extra.len());
        for mut row in rows {
            let asserted = facts.remove(&row);
            let count = extra.remove(&row);
            for id in Arc::make_mut(&mut row) {
                *id = live.remap(*id);
            }
            if asserted {
                self.facts.insert(row.clone());
            }
            if let Some(n) = count {
                self.extra.insert(row.clone(), n);
            }
            self.index_row(row);
        }
        debug_assert!(facts.is_empty() && extra.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_affected_tables_are_reindexed_and_shared_rows_stay_shared() {
        let mut e = Engine::default();
        e.create_index("Later", vec![0, 1]).unwrap();
        for cmd in [
            "Early(1)",
            "Temp(2)",
            "Later(1,3)",
            "Later(x,3) :- Early(x)",
            "-Temp(2)",
        ] {
            e.execute(cmd).unwrap();
        }
        let early = e.live.tables["Early"].rows.iter().next().unwrap().clone();
        let old = e.live.tables["Later"].rows.iter().next().unwrap().clone();
        assert_eq!(e.compact().unwrap().reclaimed(), 1);
        assert!(Arc::ptr_eq(
            &early,
            e.live.tables["Early"].rows.iter().next().unwrap()
        ));
        let table = &e.live.tables["Later"];
        let row = table.rows.iter().next().unwrap();
        assert_ne!(row, &old);
        assert!(Arc::ptr_eq(row, table.facts.get(row).unwrap()));
        assert!(Arc::ptr_eq(row, table.extra.keys().next().unwrap()));
        let Composite::Pair(pairs) = table.composites.values().next().unwrap() else {
            panic!()
        };
        assert!(Arc::ptr_eq(
            row,
            pairs[&pack(row[0], row[1])].get(row).unwrap()
        ));
        // Also check the recompiled consumer on the unaffected table.
        e.execute("-Later(1,3)").unwrap();
        assert!(e.exists("Later(1,3)").unwrap());
        e.execute("-Early(1)").unwrap();
        assert!(!e.exists("Later(1,3)").unwrap());
    }
}
