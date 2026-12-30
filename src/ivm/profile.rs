//! A commit specializes on either () or Stats. No clocks, counter branches,
//! shared locks or worker instrumentation in the unprofiled specialization.
use super::*;
use std::time::Instant;

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn process_cpu_ns() -> Option<u64> {
    let mut t = std::mem::MaybeUninit::uninit();
    // SAFETY: clock_gettime initializes the writable timespec on success.
    unsafe {
        if libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, t.as_mut_ptr()) != 0 {
            return None;
        }
        let t = t.assume_init();
        Some(t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64)
    }
}

#[cfg(windows)]
fn process_cpu_ns() -> Option<u64> {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    let (mut start, mut end, mut kernel, mut user) = Default::default();
    // SAFETY: the current-process pseudo handle is valid, outputs are distinct.
    unsafe {
        if GetProcessTimes(
            GetCurrentProcess(),
            &mut start,
            &mut end,
            &mut kernel,
            &mut user,
        ) == 0
        {
            return None;
        }
    }
    Some((ticks(kernel) + ticks(user)) * 100)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn process_cpu_ns() -> Option<u64> {
    None
}

fn ns(start: Instant) -> u64 {
    start.elapsed().as_nanos() as u64
}

impl Engine {
    /// Enable commit profiling for this world. Disabling drops the snapshot.
    /// Change the setting between transactions so input timing covers the batch.
    pub fn set_profiling(&mut self, enabled: bool) -> Result<()> {
        if self.in_transaction() {
            return Err("change profiling between transactions".into());
        }
        self.profiling = enabled;
        if !enabled {
            self.reset_profile();
        }
        Ok(())
    }

    pub fn profiling(&self) -> bool {
        self.profiling
    }

    /// Snapshot of the last successful commit, independent of subsequent commits.
    pub fn last_profile(&self) -> Option<Value> {
        self.profile.clone()
    }

    /// Forget the snapshot without changing the profiling setting.
    pub fn reset_profile(&mut self) {
        self.profile = None;
    }

    pub(crate) fn commit(&mut self, batch: Batch) -> Value {
        if !self.profiling {
            return self.live.commit(batch, &self.settings, &mut ());
        }
        let mut stats = Stats::default();
        let cpu = process_cpu_ns();
        let start = Instant::now();
        let delta = self.live.commit(batch, &self.settings, &mut stats);
        let elapsed = ns(start);
        let cpu = cpu.and_then(|before| process_cpu_ns()?.checked_sub(before));
        self.profile = Some(stats.report(&self.live, elapsed, cpu));
        delta
    }
}

#[derive(Default)]
struct Counts {
    evaluations: u64,
    candidates: u64,
    derivations: u64,
}

impl Counts {
    fn merge(&mut self, other: Self) {
        self.evaluations += other.evaluations;
        self.candidates += other.candidates;
        self.derivations += other.derivations;
    }
}

#[derive(Default)]
pub(super) struct Stats {
    pub staging_ns: u64,
    pub input_ns: u64,
    pub index_ns: u64,
    pub rederive_ns: u64,
    pub output_ns: u64,
    pub facts: usize,
    pub rules: usize,
    pub added: usize,
    pub removed: usize,
    pub restored: usize,
    inserted: usize,
    deleted: usize,
    duplicates: usize,
    candidates: u64,
    derivations: u64,
    // Plan addresses are only used within this commit. Pin retired plans
    // until reporting, so new rules can't reuse their addresses.
    retired: Vec<(Rule, Arc<Plan>)>,
    plans: HashMap<usize, Counts>,
    broad_probes: Map<(String, Vec<usize>), u64>,
}

impl Stats {
    fn report(mut self, store: &Store, elapsed: u64, cpu: Option<u64>) -> Value {
        let mut rules = Map::new();
        let mut evaluations = 0;
        for ((head, body), plan) in store
            .rules
            .iter()
            .chain(self.retired.iter().map(|(r, p)| (r, p)))
        {
            if let Some(counts) = self.plans.remove(&(Arc::as_ptr(plan) as usize)) {
                evaluations += counts.evaluations;
                let name = format!(
                    "{} :- {}",
                    head.render(),
                    body.iter().map(Atom::render).collect::<Vec<_>>().join(", ")
                );
                rules.insert(
                    name,
                    json!({
                        "evaluations":counts.evaluations, "candidate_rows":counts.candidates,
                        "derivations":counts.derivations
                    }),
                );
            }
        }
        let suggestions: Vec<_> = self
            .broad_probes
            .into_iter()
            .filter(|(_, probes)| *probes >= 8)
            .map(|((table, columns), probes)| {
                json!({
                    "table":table, "columns":columns, "broad_probes":probes
                })
            })
            .collect();
        json!({
            "commit_ns": elapsed, "process_cpu_ns":cpu, "staging_ns": self.staging_ns,
            "input_ns":self.input_ns, "index_ns":self.index_ns, "rederive_ns":self.rederive_ns,
            "output_ns":self.output_ns,
            "propagation_ns": elapsed.saturating_sub(self.input_ns + self.index_ns + self.rederive_ns + self.output_ns),
            "staged_facts":self.facts, "staged_rules":self.rules,
            "rows_inserted":self.inserted, "rows_deleted":self.deleted,
            "duplicate_derivations":self.duplicates, "restored_rows":self.restored,
            "added":self.added, "removed":self.removed,
            "rule_evaluations":evaluations,"candidate_rows":self.candidates,
            "derivations":self.derivations, "rules":rules,"index_suggestions":suggestions
        })
    }
}

pub(super) trait Observer: Default + Send {
    fn stats(&mut self) -> Option<&mut Stats>;
    fn merge_worker(&mut self, worker: Self);

    fn start(&mut self) -> Option<Instant> {
        self.stats().map(|_| Instant::now())
    }

    fn finish(&mut self, start: Option<Instant>, field: impl FnOnce(&mut Stats) -> &mut u64) {
        if let Some(t) = start {
            *field(self.stats().unwrap()) += ns(t);
        }
    }

    fn retire(&mut self, rule: &Rule, plan: &Arc<Plan>) {
        if let Some(s) = self.stats() {
            s.retired.push((rule.clone(), plan.clone()));
        }
    }

    fn rule<T>(&mut self, plan: &Arc<Plan>, run: impl FnOnce(&mut Self) -> T) -> T {
        let Some(s) = self.stats() else {
            return run(self);
        };
        let (before, emitted) = (s.candidates, s.derivations);
        let result = run(self);
        let s = self.stats().unwrap();
        let counts = s.plans.entry(Arc::as_ptr(plan) as usize).or_default();
        counts.evaluations += 1;
        counts.candidates += s.candidates - before;
        counts.derivations += s.derivations - emitted;
        result
    }

    fn candidates(&mut self, n: usize) {
        if let Some(s) = self.stats() {
            s.candidates += n as u64;
        }
    }

    fn derived(&mut self) {
        if let Some(s) = self.stats() {
            s.derivations += 1;
        }
    }

    // Only suggest an index if bound-column mismatches actually waste work.
    // Sample a bounded prefix, never a second scan of the entire bucket.
    fn probe(
        &mut self,
        pattern: &Pattern,
        table: &Table,
        rows: &Bucket,
        bound: impl Fn(usize) -> Option<Id>,
    ) {
        let Some(s) = self.stats() else { return };
        if rows.len() < 8 {
            return;
        }
        let columns: Vec<_> = (0..pattern.1.len())
            .filter(|&c| bound(c).is_some())
            .collect();
        if columns.len() < 2 || table.composites.contains_key(&columns) {
            return;
        }
        let wasted = rows
            .iter()
            .take(8)
            .filter(|r| columns.iter().any(|&c| Some(r[c]) != bound(c)))
            .count();
        if wasted >= 4 {
            *s.broad_probes
                .entry((pattern.0.clone(), columns))
                .or_default() += 1;
        }
    }

    fn gain(&mut self, table: &mut Table, row: &Row, n: usize) -> bool {
        let start = self.start();
        let inserted = table.gain(row, n);
        self.finish(start, |s| &mut s.index_ns);
        if let Some(s) = self.stats() {
            s.inserted += usize::from(inserted);
            s.duplicates += n - usize::from(inserted);
        }
        inserted
    }

    fn lose(&mut self, table: &mut Table, row: &Row, n: usize) -> bool {
        let start = self.start();
        let lost = table.lose(row, n);
        self.finish(start, |s| &mut s.index_ns);
        lost
    }

    fn remove(&mut self, table: &mut Table, row: &Row) {
        let start = self.start();
        table.remove(row);
        self.finish(start, |s| &mut s.index_ns);
        if let Some(s) = self.stats() {
            s.deleted += 1;
        }
    }
}

impl Observer for () {
    fn stats(&mut self) -> Option<&mut Stats> {
        None
    }
    fn merge_worker(&mut self, _: Self) {}
}

impl Observer for Stats {
    fn stats(&mut self) -> Option<&mut Stats> {
        Some(self)
    }

    // Workers only run rule bodies. All mutation and phase clocks stay
    // on the committing thread, including while a parallel wave is in flight.
    fn merge_worker(&mut self, worker: Self) {
        self.candidates += worker.candidates;
        self.derivations += worker.derivations;
        for (key, counts) in worker.plans {
            self.plans.entry(key).or_default().merge(counts);
        }
        for (key, n) in worker.broad_probes {
            *self.broad_probes.entry(key).or_default() += n;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Scalar::Int;

    fn facts(table: &str) -> Vec<Fact> {
        (0..256).map(|x| Fact(table.into(), vec![Int(x)])).collect()
    }

    #[test]
    fn serial_and_parallel_count_actual_work_before_subscriptions() {
        for threads in [1, 3] {
            let mut e = Engine::with_threads(threads).unwrap();
            e.subscribe(vec!["Out".into()]).unwrap();
            e.execute("Out(x) :- Source(x), Pair(x, _)").unwrap();
            let pairs = (0..256)
                .flat_map(|i| (0..2).map(move |j| Fact("Pair".into(), vec![Int(i), Int(j)])))
                .collect();
            e.apply_facts(pairs, vec![]).unwrap();
            assert!(e.last_profile().is_none());
            e.set_profiling(true).unwrap();
            e.apply_facts(facts("Source"), vec![]).unwrap();
            let p = e.last_profile().unwrap();
            assert_eq!(p["staged_facts"], 256);
            assert_eq!(p["rule_evaluations"], 256);
            assert_eq!(p["candidate_rows"], 512);
            assert_eq!(p["derivations"], 512);
            assert_eq!(
                p["rules"]["Out(x) :- Source(x), Pair(x, _)"],
                json!({
                    "evaluations":256,"candidate_rows":512,"derivations":512
                })
            );
            assert_eq!(p["duplicate_derivations"], 256);
            assert_eq!(p["rows_inserted"], 512);
            assert_eq!(p["added"], 256);
            assert_eq!(p["removed"], 0);
            let total: u64 = [
                "input_ns",
                "propagation_ns",
                "index_ns",
                "rederive_ns",
                "output_ns",
            ]
            .iter()
            .map(|&k| p[k].as_u64().unwrap())
            .sum();
            assert_eq!(p["commit_ns"], total);
            e.apply_facts(vec![], facts("Source")).unwrap();
            let p = e.last_profile().unwrap();
            assert_eq!(p["candidate_rows"], 512);
            assert_eq!(p["rows_deleted"], 512);
            assert_eq!(p["removed"], 256);
            assert_eq!(p["duplicate_derivations"], 0);
        }
    }

    #[test]
    fn overdeleted_rows_restored_without_visible_churn() {
        for threads in [1, 3] {
            let mut e = Engine::with_threads(threads).unwrap();
            for rule in ["R(x) :- A(x)", "R(x) :- B(x)", "R(x) :- R(x)"] {
                e.execute(rule).unwrap();
            }
            e.subscribe(vec!["R".into()]).unwrap();
            e.apply_facts(facts("A"), vec![]).unwrap();
            e.apply_facts(facts("B"), vec![]).unwrap();
            e.set_profiling(true).unwrap();
            let delta = e.apply_facts(vec![], facts("A")).unwrap();
            assert_eq!(delta, json!({"added":[],"removed":[]}));
            let p = e.last_profile().unwrap();
            assert_eq!(p["restored_rows"], 256);
            assert_eq!(p["rows_deleted"], 512);
            assert_eq!(p["rows_inserted"], 256);
            assert_eq!(p["rules"]["R(x) :- B(x)"]["candidate_rows"], 256);
        }
    }

    #[test]
    fn profile_includes_both_removed_and_installed_rules() {
        let mut e = Engine::default();
        e.execute("A(1)").unwrap();
        e.execute("X(x) :- A(x)").unwrap();
        e.set_profiling(true).unwrap();
        for cmd in ["begin", "-X(x) :- A(x)", "Y(x) :- A(x)", "commit"] {
            e.execute(cmd).unwrap();
        }
        let p = e.last_profile().unwrap();
        assert_eq!(p["staged_rules"], 2);
        assert_eq!(p["rule_evaluations"], 2);
        for name in ["X(x) :- A(x)", "Y(x) :- A(x)"] {
            assert_eq!(p["rules"][name]["candidate_rows"], 1);
            assert_eq!(p["rules"][name]["derivations"], 1);
        }
    }
}
