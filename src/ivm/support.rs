//! Count independent input witnesses, not paths through the entire proof tree.
//! Each visible body row participates once, however many proofs it has itself.
use super::*;

impl Table {
    // The first support is implicit in rows. A fact assertion is one support
    // just like a rule proof. Only overlapping supports need another entry.
    pub(super) fn gain(&mut self, row: &Row, n: usize) -> bool {
        if let Some(shared) = self.rows.get(row) {
            if !self.recursive {
                *self.extra.entry(shared.clone()).or_default() += n;
            }
            return false;
        }
        let shared = self
            .facts
            .get(row)
            .cloned()
            .unwrap_or_else(|| Arc::new(Row::from_slice(row)));
        if n > 1 {
            debug_assert!(!self.recursive);
            self.extra.insert(shared.clone(), n - 1);
        }
        self.index_row(shared)
    }

    pub(super) fn lose(&mut self, row: &Row, n: usize) -> bool {
        if self.recursive {
            return !self.facts.contains(row) && self.rows.contains(row);
        }
        if let Some(count) = self.extra.get_mut(row) {
            if n > *count {
                debug_assert_eq!(n - 1, *count);
                self.extra.remove(row);
                return true;
            }
            *count -= n;
            if *count == 0 {
                self.extra.remove(row);
            }
            return false;
        }
        debug_assert_eq!(n, 1);
        self.rows.contains(row)
    }
}

// Iterative Kosaraju traversal. Rule chains are user-defined and can be deep.
fn classify<'a>(
    rules: &'a Map<Rule, Arc<Plan>>,
    tables: &mut Map<String, Table>,
) -> HashSet<&'a str> {
    let mut forward: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    for plan in rules.values() {
        let head = plan.head.0.as_str();
        for atom in &plan.body {
            let input = atom.0.as_str();
            forward.entry(input).or_default().push(head);
            reverse.entry(head).or_default().push(input);
        }
    }
    let mut seen = HashSet::new();
    let mut order = Vec::new();
    for &start in forward.keys() {
        let mut stack = vec![(start, false)];
        while let Some((node, done)) = stack.pop() {
            if done {
                order.push(node);
            } else if seen.insert(node) {
                stack.push((node, true));
                if let Some(next) = forward.get(node) {
                    stack.extend(next.iter().map(|&n| (n, false)));
                }
            }
        }
    }

    seen.clear();
    let mut recursive = HashSet::new();
    for &start in order.iter().rev() {
        if !seen.insert(start) {
            continue;
        }
        let mut component = vec![start];
        let mut i = 0;
        while i < component.len() {
            if let Some(previous) = reverse.get(component[i]) {
                for &node in previous {
                    if seen.insert(node) {
                        component.push(node);
                    }
                }
            }
            i += 1;
        }
        if component.len() > 1 || forward.get(start).is_some_and(|next| next.contains(&start)) {
            recursive.extend(component);
        }
    }
    // DFS postorder visits each acyclic consumer before its inputs. A
    // missing height propagates back from cycles: their inputs must finish
    // both DRed phases before we settle the acyclic suffix of the graph.
    for table in tables.values_mut() {
        table.height = None;
    }
    for name in order {
        if recursive.contains(name) {
            continue;
        }
        let height = forward
            .get(name)
            .into_iter()
            .flatten()
            .try_fold(0, |h, &out| Some(h.max(tables[out].height? + 1)));
        let table = tables.get_mut(name).unwrap();
        if !table.producers.is_empty() {
            table.height = height;
        }
    }
    recursive
}

impl Store {
    pub(crate) fn restore_supports(&mut self) {
        self.refresh_supports(true, &mut ());
    }

    // A rule edit can split a cycle or create a new one. Finish deletion
    // under the old classification, then classify the final fixed point.
    // Counts never decide whether a previously invisible insertion is visible.
    pub(super) fn refresh_supports(&mut self, loading: bool, obs: &mut impl Observer) {
        let recursive = classify(&self.rules, &mut self.tables);
        let mut rebuild = Vec::new();
        for (name, table) in &mut self.tables {
            let was_recursive = table.recursive;
            table.recursive = recursive.contains(name.as_str());
            if table.recursive {
                table.extra = IdMap::default();
            } else if (was_recursive || loading)
                && !table.rows.is_empty()
                && !table.producers.is_empty()
            {
                rebuild.push(name.clone());
            }
        }
        for name in rebuild {
            let table = &self.tables[&name];
            let mut extra = IdMap::default();
            for row in &table.rows {
                let mut count = usize::from(table.facts.contains(row));
                for plan in table.producers.candidates(row) {
                    if let Some(seed) = plan.head.bind(plan.empty(), row) {
                        obs.rule(plan, |obs| {
                            self.visit(&plan.body, Walk::Proofs, seed, obs, |_| {
                                count += 1;
                                false
                            })
                        });
                    }
                }
                if count > 1 {
                    extra.insert(row.clone(), count - 1);
                }
            }
            self.tables.get_mut(&name).unwrap().extra = extra;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Scalar::Int;

    #[test]
    fn assertions_rules_and_wildcards_survive_load_without_downstream_churn() {
        let mut e = Engine::default();
        for cmd in [
            "A(1,1)",
            "A(1,2)",
            "B(1)",
            "B(1)",
            "B(x) :- A(x,_)",
            "B(x) :- A(x,1)",
            "C(x) :- B(x)",
        ] {
            e.execute(cmd).unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("counts.mud");
        e.save(&path).unwrap();
        e.load(&path).unwrap();
        let downstream = e.live.tables["C"].rows.iter().next().unwrap().clone();
        for (i, cmd) in ["-B(1)", "-B(x) :- A(x,1)", "-A(1,1)"].iter().enumerate() {
            assert_eq!(e.live.tables["B"].extra.values().next(), Some(&(3 - i)));
            e.execute(cmd).unwrap();
            assert!(Arc::ptr_eq(
                &downstream,
                e.live.tables["C"].rows.iter().next().unwrap()
            ));
        }
        assert!(e.live.tables["B"].extra.is_empty());
        e.execute("-A(1,2)").unwrap();
        assert!(!e.exists("C(1)").unwrap());
    }

    #[test]
    fn parallel_self_join_counts_each_ordered_pair_once() {
        for threads in [1, 3] {
            let mut e = Engine::with_threads(threads).unwrap();
            e.execute("Pair(x) :- A(x,_), A(x,_)").unwrap();
            let rows = |start, end| {
                (0..256)
                    .flat_map(|x| (start..end).map(move |y| Fact("A".into(), vec![Int(x), Int(y)])))
                    .collect()
            };
            e.apply_facts(rows(0, 2), vec![]).unwrap();
            let counts = &e.live.tables["Pair"].extra;
            assert_eq!(counts.len(), 256);
            assert!(counts.values().all(|&c| c == 3));
            e.apply_facts(vec![], rows(0, 1)).unwrap();
            assert!(e.live.tables["Pair"].extra.is_empty());
            assert_eq!(e.live.tables["Pair"].rows.len(), 256);
            e.apply_facts(vec![], rows(1, 2)).unwrap();
            assert!(!e.exists("Pair(_)").unwrap());
        }
    }

    #[test]
    fn breaking_a_cycle_recounts_surviving_proofs() {
        let mut e = Engine::default();
        for cmd in [
            "A(1,1)",
            "A(1,2)",
            "B(x) :- A(x,_)",
            "C(x) :- B(x)",
            "B(x) :- C(x)",
            "D(x) :- C(x)",
            "D(x) :- B(x)",
        ] {
            e.execute(cmd).unwrap();
        }
        assert!(e.live.tables["B"].recursive && e.live.tables["C"].recursive);
        assert!(e.live.tables["B"].extra.is_empty());
        assert!(!e.live.tables["D"].recursive);
        e.execute("-B(x) :- C(x)").unwrap();
        assert!(!e.live.tables["B"].recursive);
        assert_eq!(e.live.tables["B"].extra.values().next(), Some(&1));
        e.execute("-A(1,1)").unwrap();
        assert!(e.exists("D(1)").unwrap());
        e.execute("B(x) :- B(x)").unwrap();
        assert!(e.live.tables["B"].recursive);
        e.execute("-A(1,2)").unwrap();
        assert!(!e.exists("D(1)").unwrap());
    }

    #[test]
    fn metadata_scales_with_multiply_supported_rows() {
        let mut e = Engine::default();
        e.execute("Access(x) :- Source(x,_)").unwrap();
        for i in 0..8 {
            let rows = (0..1024)
                .map(|x| Fact("Source".into(), vec![Int(x), Int(i)]))
                .collect();
            e.apply_facts(rows, vec![]).unwrap();
            let table = &e.live.tables["Access"];
            assert_eq!(table.extra.len(), if i == 0 { 0 } else { 1024 });
            for (row, &count) in &table.extra {
                assert_eq!(count, i as usize);
                assert!(Arc::ptr_eq(row, table.rows.get(row).unwrap()));
            }
            eprintln!(
                "{} proofs per row, {} entries, {} bytes of key/value payload",
                i + 1,
                table.extra.len(),
                table.extra.len() * std::mem::size_of::<(Arc<Row>, usize)>()
            );
        }
    }
}
