//! Consolidate signed proofs before changing acyclic view membership.
use super::*;

#[derive(Default)]
pub(super) struct Pending {
    enabled: bool,
    levels: Map<usize, HashMap<Tuple, isize>>,
}

impl Pending {
    pub(super) fn new(
        store: &Store,
        remove: &mut VecDeque<Tuple>,
        insert: &mut VecDeque<Tuple>,
        stable_rules: bool,
    ) -> Self {
        // Single-sign commits already propagate each membership change once.
        // Rule edits can invalidate the precomputed order mid-transaction.
        let mut pending = Self::default();
        if stable_rules && !store.rules.is_empty() && !remove.is_empty() && !insert.is_empty() {
            pending.enabled = true;
            // Assertions on derived tables can cancel rule proofs, too.
            for (queue, sign) in [(remove, -1), (insert, 1)] {
                for _ in 0..queue.len() {
                    let a = queue.pop_front().unwrap();
                    pending.route(store, a, sign, queue);
                }
            }
        }
        pending
    }

    pub(super) fn route(
        &mut self,
        store: &Store,
        a: Tuple,
        sign: isize,
        ready: &mut VecDeque<Tuple>,
    ) {
        if self.enabled {
            if let Some(height) = store.tables[&a.0].height {
                self.push(height, a, sign);
                return;
            }
        }
        ready.push_back(a);
    }

    fn push(&mut self, height: usize, a: Tuple, sign: isize) {
        *self.levels.entry(height).or_default().entry(a).or_default() += sign;
    }

    pub(super) fn flush(
        mut self,
        store: &mut Store,
        pool: Option<&rayon::ThreadPool>,
        obs: &mut impl Observer,
        mut record: impl FnMut(Tuple, bool),
    ) {
        // All producers of a row are settled before we inspect its net count,
        // including producers at different depths and in different workers.
        while let Some((height, level)) = self.levels.pop_last() {
            let mut losses = Vec::new();
            let mut gains = Vec::new();
            for (a, n) in level {
                if n < 0 {
                    let table = store.tables.get_mut(&a.0).unwrap();
                    if obs.lose(table, &a.1, n.unsigned_abs()) {
                        losses.push(a);
                    }
                } else if n > 0 {
                    gains.push((a, n as usize));
                }
            }

            // Probe old indexes before removing a wave, then publish each
            // positive wave before probing. The usual first-anchor rule
            // prevents double counting when several join inputs change.
            let mut emit = |store: &Store, a: Tuple, sign| {
                let next = store.tables[&a.0].height.expect("acyclic consumer");
                debug_assert!(next < height);
                self.push(next, a, sign);
            };
            for wave in losses.chunks(WAVE_MAX) {
                store.propagate_wave(pool, wave, obs, &mut |a| emit(store, a, -1));
                for a in wave {
                    obs.remove(store.tables.get_mut(&a.0).unwrap(), &a.1);
                }
            }
            for a in losses {
                record(a, false);
            }
            let mut wave = Vec::new();
            for (a, n) in gains {
                if obs.gain(store.tables.get_mut(&a.0).unwrap(), &a.1, n) {
                    wave.push(a);
                    if wave.len() == WAVE_MAX {
                        store.propagate_wave(pool, &wave, obs, &mut |a| emit(store, a, 1));
                        for a in wave.drain(..) {
                            record(a, true);
                        }
                    }
                }
            }
            store.propagate_wave(pool, &wave, obs, &mut |a| emit(store, a, 1));
            for a in wave {
                record(a, true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Scalar::Int;

    fn facts(name: &str, n: i64) -> Vec<Fact> {
        (0..n).map(|x| Fact(name.into(), vec![Int(x)])).collect()
    }

    #[test]
    fn swap_retains_intermediate_rows_and_matches_immediate_propagation() {
        for threads in [1, 3] {
            let mut results = Vec::new();
            for consolidate in [false, true] {
                let mut e = Engine::with_threads(threads).unwrap();
                e.execute("Access(x) :- Owner(x)").unwrap();
                e.execute("Access(x) :- Shared(x)").unwrap();
                let mut names = vec!["Access".to_owned()];
                for i in 0..6 {
                    let name = format!("View{i}");
                    e.execute(&format!("{name}(x) :- {}(x)", names.last().unwrap()))
                        .unwrap();
                    names.push(name);
                }
                if !consolidate {
                    // The pre-consolidation path routes everything through the
                    // immediate queues, including the two alternative grants.
                    for t in e.live.tables.values_mut() {
                        t.height = None;
                    }
                }
                e.apply_facts(facts("Owner", 1024), vec![]).unwrap();
                let before: Vec<_> = names
                    .iter()
                    .map(|name| e.live.tables[name].rows.clone())
                    .collect();
                let swap = e
                    .apply_facts(facts("Shared", 1024), facts("Owner", 1024))
                    .unwrap();
                assert_eq!(swap["removed"].as_array().unwrap().len(), 1024);
                let replaced = names
                    .iter()
                    .zip(&before)
                    .map(|(name, rows)| {
                        let table = &e.live.tables[name];
                        assert_eq!(rows, &table.rows);
                        rows.iter()
                            .filter(|r| !Arc::ptr_eq(r, table.rows.get(*r).unwrap()))
                            .count()
                    })
                    .sum::<usize>();
                assert_eq!(replaced, if consolidate { 0 } else { 7 * 1024 });
                let lost = e
                    .apply_facts(facts("Other", 1024), facts("Shared", 1024))
                    .unwrap();
                assert_eq!(lost["removed"].as_array().unwrap().len(), 8 * 1024);
                results.push((swap, lost));
            }
            assert_eq!(results[0], results[1]);
        }
    }

    #[test]
    fn unequal_paths_assertions_multiplicity_and_checkpoint() {
        let mut e = Engine::default();
        for cmd in [
            "Owner(1)",
            "Access(x) :- Owner(x)",
            "Team(x) :- Grant(x,_)",
            "Access(x) :- Team(x)",
            "Access(x) :- Grant(x,_)",
            "Out(x) :- Access(x)",
        ] {
            e.execute(cmd).unwrap();
        }
        e.subscribe(vec!["Out".into()]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("delta.mud");
        e.save(&path).unwrap();
        e.load(&path).unwrap();
        let original = e.live.tables["Access"].rows.iter().next().unwrap().clone();
        for (changes, extra) in [
            (
                vec!["-Owner(1)", "Grant(1,2)", "Grant(1,3)", "Access(1)"],
                3,
            ),
            (vec!["-Grant(1,2)", "-Grant(1,3)", "Owner(1)"], 1),
            (vec!["-Owner(1)", "Other(1)"], 0),
        ] {
            e.execute("begin").unwrap();
            for cmd in changes {
                e.execute(cmd).unwrap();
            }
            let delta = e.execute("commit").unwrap();
            assert_eq!(delta["removed"], json!([]));
            assert_eq!(delta["added"], json!([]));
            let access = &e.live.tables["Access"];
            assert!(Arc::ptr_eq(&original, access.rows.get(&original).unwrap()));
            assert_eq!(access.extra.get(&original).copied().unwrap_or(0), extra);
        }
        e.execute("-Access(1)").unwrap();
        assert!(!e.exists("Out(1)").unwrap());
    }

    #[test]
    fn recursive_inputs_use_dred_and_acyclic_consumers_still_cancel() {
        let mut e = Engine::default();
        for cmd in [
            "Seed(1)",
            "Start(x) :- Seed(x)",
            "B(x) :- Start(x)",
            "C(x) :- B(x)",
            "B(x) :- C(x)",
            "Access(x) :- C(x)",
            "Access(x) :- Shared(x)",
        ] {
            e.execute(cmd).unwrap();
        }
        assert!(e.live.tables["Start"].height.is_none());
        assert_eq!(e.live.tables["Access"].height, Some(0));
        let old = e.live.tables["Access"].rows.iter().next().unwrap().clone();
        for cmd in ["begin", "-Seed(1)", "Shared(1)", "commit"] {
            e.execute(cmd).unwrap();
        }
        assert!(!e.exists("B(1)").unwrap() && !e.exists("C(1)").unwrap());
        assert!(Arc::ptr_eq(
            &old,
            e.live.tables["Access"].rows.get(&old).unwrap()
        ));
        for cmd in ["begin", "-B(x) :- C(x)", "-Shared(1)", "Seed(1)", "commit"] {
            e.execute(cmd).unwrap();
        }
        assert!(e.live.tables["Start"].height.is_some());
        assert!(e.exists("Access(1)").unwrap());
    }
}
