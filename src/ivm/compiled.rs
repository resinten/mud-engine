//! Bounded joins for installed rules. Each worker has its own slots.
//! Single inputs and larger rules keep the general iterative walker.
use super::*;

const INPUTS: usize = 8;
const SLOTS: usize = 16;
type Slots = [Id; SLOTS];

// One entry per body occurrence, including distinct occurrences of a self-join.
// After binding this occurrence, probes[j] marks the columns of occurrence j
// available to its single and composite indexes. No table pointers or index
// choices survive a commit.
#[derive(Default)]
pub(super) struct Anchor {
    probes: [u8; INPUTS],
    writes: u8,
    literals: u8,
}

impl Anchor {
    pub(super) fn compile(body: &[Pattern], slots: usize) -> Box<[Self]> {
        // A single input has no join to plan.
        if !(2..=INPUTS).contains(&body.len())
            || slots > SLOTS
            || body.iter().any(|p| p.1.len() > u8::BITS as usize)
        {
            return Box::default();
        }
        body.iter()
            .map(|source| {
                let mut anchor = Self::default();
                let mut vars = 0u16;
                for (c, term) in source.1.iter().enumerate() {
                    if matches!(term, Term::Literal(_)) {
                        anchor.literals |= 1 << c;
                    }
                    if let Term::Var(slot) = term {
                        // A repeated variable tests equality with the first copy.
                        if vars & (1 << slot) == 0 {
                            anchor.writes |= 1 << c;
                            vars |= 1 << slot;
                        }
                    }
                }
                for (mask, target) in anchor.probes.iter_mut().zip(body) {
                    for (c, term) in target.1.iter().enumerate() {
                        let bound = match term {
                            Term::Literal(_) => true,
                            Term::Var(slot) => vars & (1 << slot) != 0,
                            Term::Any => false,
                        };
                        if bound {
                            *mask |= 1 << c;
                        }
                    }
                }
                anchor
            })
            .collect()
    }
}

// Unbound first occurrences overwrite their slots on every attempt. Even a
// failed bind cannot clobber a parent slot or expose a sibling's stale value.
fn bind(pattern: &Pattern, writes: u8, row: &Row, slots: &mut Slots) -> bool {
    for (c, (term, &value)) in pattern.1.iter().zip(row).enumerate() {
        match term {
            Term::Any => (),
            Term::Var(i) if writes & (1 << c) != 0 => slots[*i] = value,
            Term::Var(i) if slots[*i] != value => return false,
            Term::Literal(id) if *id != value => return false,
            _ => (),
        }
    }
    true
}

fn read(term: &Term, slots: &Slots) -> Id {
    match term {
        Term::Var(i) => slots[*i],
        Term::Literal(id) => *id,
        Term::Any => unreachable!("wildcards are never bound"),
    }
}

struct Step<'a> {
    position: usize,
    pattern: &'a Pattern,
    table: &'a Table,
    known: u8,
    planned: bool,
}

impl<'a> Step<'a> {
    fn probe(&self, slots: &Slots) -> Option<&'a Bucket> {
        if self.known == 0 {
            return Some(&self.table.rows);
        }
        self.table
            .bucket(|c| (self.known & (1 << c) != 0).then(|| read(&self.pattern.1[c], slots)))
    }
}

// Preserve the interpreter's first-binding order for each delta. Resolve
// the cheapest available index against the current data, even after backfill.
fn select<'a>(steps: &mut [Step<'a>], anchors: &[Anchor], slots: &Slots) -> Option<&'a Bucket> {
    let mut rows = steps[0].probe(slots);
    if !steps[0].planned {
        let mut best = 0;
        let mut cost = rows.map_or(0, Bucket::len);
        for (i, step) in steps.iter().enumerate().skip(1) {
            if cost == 0 {
                break;
            }
            let other = step.probe(slots);
            let size = other.map_or(0, Bucket::len);
            if size < cost {
                best = i;
                rows = other;
                cost = size;
            }
        }
        steps.swap(0, best);
        steps[0].planned = true;
        let added = &anchors[steps[0].position].probes;
        for step in &mut steps[1..] {
            step.known |= added[step.position];
        }
    }
    rows
}

impl Plan {
    // Installation and rule removal enumerate every proof. For a fact
    // change, one body occurrence is already bound to the incoming row.
    pub(super) fn run<'d>(
        &self,
        store: &Store,
        delta: Option<(usize, &Row, &'d Changes<'d>)>,
        obs: &mut impl Observer,
        emit: &mut impl FnMut(Tuple),
    ) {
        let mut slots = [0; SLOTS];
        if let Some((i, row, _)) = delta {
            if !bind(&self.body[i], self.anchors[i].writes, row, &mut slots) {
                return;
            }
        }
        let mut steps = smallvec::SmallVec::<[Step<'_>; INPUTS]>::new();
        for (position, pattern) in self.body.iter().enumerate() {
            let known = match delta {
                Some((i, _, _)) if i == position => continue,
                Some((i, _, _)) => self.anchors[i].probes[position],
                None => self.anchors[position].literals,
            };
            let table = &store.tables[&pattern.0];
            if table.rows.is_empty() {
                return;
            }
            steps.push(Step {
                position,
                pattern,
                table,
                known,
                planned: false,
            });
        }
        self.join_steps(
            &mut steps,
            &mut slots,
            delta.map(|(i, _, changes)| (i, changes)),
            obs,
            emit,
        );
    }

    fn join_steps(
        &self,
        steps: &mut [Step<'_>],
        slots: &mut Slots,
        delta: Option<(usize, &Changes<'_>)>,
        obs: &mut impl Observer,
        emit: &mut impl FnMut(Tuple),
    ) {
        if steps.is_empty() {
            let row = self.head.1.iter().map(|term| read(term, slots)).collect();
            obs.derived();
            emit(Tuple(self.head.0.clone(), row));
            return;
        }
        let Some(rows) = select(steps, &self.anchors, slots) else {
            return;
        };
        let (step, rest) = steps.split_first_mut().unwrap();
        obs.candidates(rows.len());
        obs.probe(step.pattern, step.table, rows, |c| {
            (step.known & (1 << c) != 0).then(|| read(&step.pattern.1[c], slots))
        });
        let writes = self.anchors[step.position].writes & !step.known;
        for row in rows {
            // Original body order assigns each changed witness exactly once.
            if delta.is_some_and(|(anchor, changes)| {
                step.position < anchor && changes.contains(&step.pattern.0, row)
            }) {
                continue;
            }
            if bind(step.pattern, writes, row, slots) {
                self.join_steps(rest, slots, delta, obs, emit);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compare multisets before consolidation. A missing or duplicate witness
    // could be invisible in the current view but break a later retraction.
    fn check_anchors(store: &Store) {
        for plan in store.rules.values() {
            assert_eq!(plan.anchors.len(), plan.body.len());
            let mut proofs = Vec::new();
            let mut compiled = Vec::new();
            store.derive(plan, Walk::Proofs, plan.empty(), &mut (), &mut |item| {
                proofs.push(item.1)
            });
            plan.run(store, None, &mut (), &mut |item| compiled.push(item.1));
            proofs.sort_unstable();
            compiled.sort_unstable();
            assert_eq!(compiled, proofs);
            let wave: Vec<_> = plan
                .body
                .iter()
                .flat_map(|p| {
                    store.tables[&p.0]
                        .rows
                        .iter()
                        .map(|r| Tuple(p.0.clone(), r.as_ref().clone()))
                })
                .collect();
            for (i, pattern) in plan.body.iter().enumerate() {
                let mut hits = 0;
                for delta in wave.iter().filter(|d| d.0 == pattern.0) {
                    let cases = [
                        Changes::One(delta),
                        Changes::Wave(&wave, Default::default()),
                    ];
                    for changes in &cases {
                        let mut expected = Vec::new();
                        if let Some(seed) = pattern.bind(plan.empty(), &delta.1) {
                            store.derive(
                                plan,
                                Walk::Delta(i, changes),
                                seed,
                                &mut (),
                                &mut |item| expected.push(item.1),
                            );
                        }
                        let mut actual = Vec::new();
                        plan.run(store, Some((i, &delta.1, changes)), &mut (), &mut |item| {
                            actual.push(item.1)
                        });
                        expected.sort_unstable();
                        actual.sort_unstable();
                        assert_eq!(actual, expected, "{} at position {i}", pattern.0);
                        hits += actual.len();
                    }
                }
                assert!(hits > 0, "untested anchor {i} of {}", plan.head.0);
            }
        }
    }

    #[test]
    fn compiled_and_general_walkers_agree_on_each_anchor_and_proof() {
        let mut e = Engine::default();
        let rule = "Out(t,x,y,7) :- Edge(t,x,y,_), Edge(t,y,z,_), Gate(t,z,z), Tag(t,x,4)";
        for cmd in [
            rule,
            "Flag() :- Ready(), Public()",
            "Public()",
            "Ready()",
            "Edge(0,1,2,7)",
            "Edge(0,1,2,8)",
            "Edge(0,2,3,7)",
            "Edge(0,2,4,8)",
            "Edge(1,2,3,8)",
            "Edge(0,3,4,6)",
            "Gate(0,3,3)",
            "Gate(0,4,3)",
            "Gate(0,4,4)",
            "Gate(1,4,4)",
            "Tag(0,1,4)",
            "Tag(0,2,4)",
            "Tag(1,2,5)",
        ] {
            e.execute(cmd).unwrap();
        }
        check_anchors(&e.live);
        for (name, cols) in [
            ("Edge", vec![0, 1]),
            ("Gate", vec![0, 1, 2]),
            ("Tag", vec![0, 1, 2]),
        ] {
            e.create_index(name, cols).unwrap();
        }
        check_anchors(&e.live);
        e.execute(&format!("-{rule}")).unwrap();
        assert!(!e.exists("Out(_,_,_,_)").unwrap());
        e.execute("-Edge(0,1,2,7)").unwrap();
        e.execute(rule).unwrap();
        check_anchors(&e.live);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("compiled.mud");
        e.save(&path).unwrap();
        e.load(&path).unwrap();
        check_anchors(&e.live);
        e.execute("-Edge(0,1,2,8)").unwrap();
        assert!(!e.exists("Out(0,1,2,7)").unwrap());
        assert!(e.exists("Out(0,2,3,7)").unwrap());
    }

    #[test]
    fn bounded_layout_and_general_fallback_preserve_results() {
        let mut e = Engine::default();
        for cmd in [
            "Full(p) :- A(a,b,c,d,e,f,g,h), B(i,j,k,l,m,n,o,p), C(), D(), E(), F(), G(), H()",
            "Long(p) :- A(a,b,c,d,e,f,g,h), B(i,j,k,l,m,n,o,p), C(), D(), E(), F(), G(), H(), I()",
            "Wide(x) :- W(_,_,_,_,_,_,_,_,x), C()",
            "Copy(q) :- J(q)",
            "Many(q) :- A(a,b,c,d,e,f,g,h), B(i,j,k,l,m,n,o,p), J(q)",
            "C()",
            "D()",
            "E()",
            "F()",
            "G()",
            "H()",
            "I()",
            "J(16)",
            "A(1,2,3,4,5,6,7,8)",
            "B(9,10,11,12,13,14,15,16)",
            "W(1,2,3,4,5,6,7,8,16)",
        ] {
            e.execute(cmd).unwrap();
        }
        for plan in e.live.rules.values() {
            assert_eq!(!plan.anchors.is_empty(), plan.head.0 == "Full");
            assert!(e.contains(&plan.head.0, &[Scalar::Int(16)]).unwrap());
        }
        e.execute("-B(9,10,11,12,13,14,15,16)").unwrap();
        for name in ["Full", "Long", "Many"] {
            assert!(!e.contains(name, &[Scalar::Int(16)]).unwrap());
        }
    }
}
