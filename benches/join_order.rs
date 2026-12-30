//! One process per distribution for independent peak memory measurements.
//! Run cargo bench --bench join_order -- skew (or uniform or wide).
use mud::{Engine, Fact, Scalar::Int};
use std::time::Instant;

const TENANTS: i64 = 32;
const KEYS: i64 = 32;

fn median(mut samples: Vec<u128>) -> u128 {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

fn main() {
    let mode = std::env::args()
        .skip(1)
        .find(|s| !s.starts_with('-'))
        .unwrap_or_else(|| "skew".into());
    let mut e = Engine::default();
    e.subscribe(vec![]).unwrap();
    for table in ["Left", "Right"] {
        e.create_index(table, vec![0, 1]).unwrap();
        e.create_index(table, vec![0, 1, 2]).unwrap();
    }
    e.execute("Out(t,x,v) :- Request(t), Key(t,x), Left(t,x,v), Right(t,x,v)")
        .unwrap();
    let requests = || {
        (0..TENANTS)
            .map(|t| Fact("Request".into(), vec![Int(t)]))
            .collect()
    };
    let pairs = || (0..TENANTS).flat_map(|t| (0..KEYS).map(move |x| (t, x)));
    let keys = || {
        pairs()
            .map(|(t, x)| Fact("Key".into(), vec![Int(t), Int(x)]))
            .collect()
    };
    let expected: Vec<_> = pairs().map(|(t, x)| vec![Int(t), Int(x), Int(0)]).collect();
    let mut data = Vec::new();
    for (t, x) in pairs() {
        // Exactly one match per key. Keep total input volume fixed.
        let left = match mode.as_str() {
            "uniform" => 1,
            "skew" => {
                if x % 2 == 0 {
                    1
                } else {
                    64
                }
            }
            "wide" => 32,
            _ => panic!("use skew, uniform or wide"),
        };
        for i in 0..left {
            data.push(Fact("Left".into(), vec![Int(t), Int(x), Int(i)]));
        }
        for i in 0..65 - left {
            data.push(Fact("Right".into(), vec![Int(t), Int(x), Int(-i)]));
        }
    }
    assert_eq!(data.len(), 66560);
    let start = Instant::now();
    e.apply_facts(data, vec![]).unwrap();
    let load = start.elapsed().as_micros();

    let mut request_times = Vec::new();
    let mut key_times = Vec::new();
    let mut update_times = Vec::new();
    e.apply_facts(keys(), vec![]).unwrap();
    for round in 0..10 {
        for (by_request, times) in [(true, &mut request_times), (false, &mut key_times)] {
            let add = if by_request { requests() } else { keys() };
            let start = Instant::now();
            e.apply_facts(add, vec![]).unwrap();
            let elapsed = start.elapsed().as_micros();
            assert_eq!(
                e.execute("tables Out").unwrap()["tables"][0]["count"],
                expected.len()
            );
            // Keep the validation portable to main, which predates bulk reads.
            assert!(expected.iter().all(|row| e.contains("Out", row).unwrap()));
            let remove = if by_request { keys() } else { requests() };
            e.apply_facts(vec![], remove).unwrap();
            assert!(!e.exists("Out(_,_,_)").unwrap());
            if round > 0 {
                times.push(elapsed);
            }
        }
        // Request is absent. Change indexed inputs without producing any results.
        let extra = || {
            pairs()
                .map(|(t, x)| Fact("Left".into(), vec![Int(t), Int(x), Int(100)]))
                .collect()
        };
        let (add, remove) = (extra(), extra());
        let start = Instant::now();
        e.apply_facts(add, vec![]).unwrap();
        e.apply_facts(vec![], remove).unwrap();
        if round > 0 {
            update_times.push(start.elapsed().as_micros());
        }
    }
    println!(
        "{mode} load_us={load} request_us={} key_us={} update_us={}",
        median(request_times),
        median(key_times),
        median(update_times)
    );
}
