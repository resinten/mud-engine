//! Real engine index workloads. Run once per process for independent RSS.
//! See BENCHMARK.md for the four build variants and comparison procedure.
use mud::{Engine, Fact, Scalar::Int, ScalarRef};
use std::time::Instant;

const BATCH: usize = 2048;

fn timed<T>(run: impl FnOnce() -> T) -> (u128, T) {
    let start = Instant::now();
    let value = run();
    (start.elapsed().as_nanos(), value)
}

fn main() {
    let skew = std::env::args().any(|a| a == "--skew");
    let tenants = if skew { 128 } else { 256 };
    let copies = |t| if skew && t == 0 { 129 } else { 1 };
    // Adjacent even/odd entity IDs are both known, but only one belongs
    // to a given tenant. Misses must reach the composite index.
    let entity = |t, i| 2 * i + t % 2;
    let watch = |t, x, tag| Fact("Watch".into(), vec![Int(t), Int(x), Int(tag)]);
    let mut e = Engine::default();
    e.subscribe(vec![]).unwrap();
    e.execute("Out(t,x,k) :- Request(t,x), Watch(t,x,k)")
        .unwrap();
    let mut initial = Vec::new();
    for t in 0..tenants {
        for i in 0..256 {
            for k in 0..copies(t) {
                initial.push(watch(t, entity(t, i), k));
            }
        }
    }
    assert_eq!(initial.len(), 65536);
    e.apply_facts(initial, vec![]).unwrap();
    e.create_index("Watch", vec![1, 0]).unwrap();

    let keys: Vec<_> = (0..BATCH as i64)
        .map(|i| {
            let t = i % tenants;
            (t, entity(t, (i / tenants * 29 + t * 13) % 256))
        })
        .collect();
    let patterns = |offset| {
        keys.iter()
            .map(|&(t, x)| {
                vec![
                    Some(ScalarRef::Int(t)),
                    Some(ScalarRef::Int(x ^ offset)),
                    None,
                ]
            })
            .collect::<Vec<_>>()
    };
    let hits = patterns(0);
    let misses = patterns(1);
    let full: Vec<_> = keys
        .iter()
        .flat_map(|&(t, x)| {
            [x, x ^ 1]
                .map(|value| vec![ScalarRef::Int(t), ScalarRef::Int(value), ScalarRef::Int(0)])
        })
        .collect();
    let requests = || {
        keys.iter()
            .map(|&(t, x)| Fact("Request".into(), vec![Int(t), Int(x)]))
            .collect()
    };
    let changes = |k| keys.iter().map(|&(t, x)| watch(t, x, k)).collect();
    let expected: i64 = keys.iter().map(|&(t, _)| copies(t)).sum();
    let mut samples = Vec::new();
    for round in 0..8 {
        let (membership, found) = timed(|| e.contains_many("Watch", &full).unwrap());
        assert!(found.iter().enumerate().all(|(i, &b)| b == (i % 2 == 0)));
        let (hit, groups) = timed(|| e.query_many("Watch", &hits).unwrap());
        for (&(t, _), group) in keys.iter().zip(&groups) {
            assert_eq!(group.len(), copies(t) as usize);
            assert_eq!(group[0][0], &Int(0));
        }
        let (miss, empty) = timed(|| e.query_many("Watch", &misses).unwrap());
        assert!(empty.iter().all(Vec::is_empty));

        let add = requests();
        let (join, _) = timed(|| e.apply_facts(add, vec![]).unwrap());
        assert_eq!(
            e.execute("tables Out").unwrap()["tables"][0]["count"],
            expected
        );
        e.apply_facts(vec![], requests()).unwrap();
        assert!(!e.exists("Out(_,_,_)").unwrap());

        let (add, remove) = (changes(-1), changes(0));
        let (update, _) = timed(|| e.apply_facts(add, remove).unwrap());
        assert!(e.contains_many("Watch", &full).unwrap().iter().all(|b| !b));
        e.apply_facts(changes(0), changes(-1)).unwrap();
        if round > 0 {
            samples.push([membership / 2, hit, miss, join, update]);
        }
    }
    print!("skew={skew}");
    for (col, label) in ["member", "hit", "miss", "join", "update"]
        .iter()
        .enumerate()
    {
        samples.sort_unstable_by_key(|s| s[col]);
        print!(
            " {label}={}",
            samples[samples.len() / 2][col] / BATCH as u128
        );
    }
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        if let Some(peak) = status.lines().find_map(|l| l.strip_prefix("VmHWM:")) {
            print!(" peak_kib={}", peak.split_whitespace().next().unwrap());
        }
    }
    println!();
}
