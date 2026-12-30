use super::*;

// Model the two competing buckets after Request and Key have been bound.
// Totals for both columns are deliberately identical across tables. Only
// the composite distributions reveal which side is selective.
fn relation(name: &str, flip: bool) -> (Pattern, Table) {
    let pattern = Pattern(name.into(), (0..3).map(Term::Var).collect());
    let mut table = Table::new(3);
    for t in 0..2 {
        for x in 0..32 {
            let narrow = ((t + x) % 2 == 0) ^ flip;
            for v in 0..if narrow { 1 } else { 64 } {
                table.restore_row(Row::from_slice(&[t, x, v]), false);
            }
        }
    }
    table.create_index(&[0, 1]);
    (pattern, table)
}

fn candidate_count(mut inputs: [JoinInput<'_>; 2], keys: &[Binding], adaptive: bool) -> usize {
    let mut total = 0;
    for (i, b) in keys.iter().enumerate() {
        if adaptive {
            let (best, rows) = choose_join(&inputs, b, i == 0);
            inputs.swap(0, best);
            total += rows.unwrap().len();
        } else {
            // Original first-binding heuristic, including the chosen probe.
            if i == 0 {
                let best = (0..2)
                    .min_by_key(|&j| {
                        let (p, t, _) = inputs[j];
                        t.candidates(&p.1, b).unwrap().len()
                    })
                    .unwrap();
                inputs.swap(0, best);
            }
            let (p, t, _) = inputs[0];
            total += t.candidates(&p.1, b).unwrap().len();
        }
    }
    total
}

#[test]
fn skewed_composite_probes_change_order_across_bindings() {
    let (l, left) = relation("L", false);
    let (r, right) = relation("R", true);
    let inputs = [(&l, &left, 1), (&r, &right, 2)];
    let keys: Vec<_> = (0..32).map(|x| vec![Some(0), Some(x), None]).collect();
    assert_eq!(candidate_count(inputs, &keys, false), 16 * 65);
    assert_eq!(candidate_count(inputs, &keys, true), 32);
    assert_eq!(choose_join(&inputs, &keys[1], false).0, 1);
    let empty = Table::new(3);
    let missing = [inputs[0], (&r, &empty, 2)];
    let (best, rows) = choose_join(&missing, &keys[1], false);
    assert_eq!(best, 1);
    assert!(rows.is_none());
}

#[test]
#[ignore = "isolated join selection microbenchmark, run in release mode"]
fn measure_join_selection() {
    use std::{hint::black_box, time::Instant};
    let (l, left) = relation("L", false);
    let (r, right) = relation("R", true);
    let inputs = [(&l, &left, 1), (&r, &right, 2)];
    for skew in [false, true] {
        let keys: Vec<_> = (0..32)
            .map(|x| vec![Some(if skew { 0 } else { x % 2 }), Some(x), None])
            .collect();
        let mut samples = [Vec::new(), Vec::new()];
        for i in 0..11 {
            for j in [i % 2, 1 - i % 2] {
                let start = Instant::now();
                for _ in 0..4096 {
                    black_box(candidate_count(black_box(inputs), black_box(&keys), j == 1));
                }
                samples[j].push(start.elapsed().as_nanos());
            }
        }
        for (j, mut times) in samples.into_iter().enumerate() {
            times.sort_unstable();
            println!(
                "skew={skew} adaptive={} candidates={} ns/key={:.1}",
                j == 1,
                candidate_count(inputs, &keys, j == 1),
                times[5] as f64 / (4096 * 32) as f64
            );
        }
    }
}
