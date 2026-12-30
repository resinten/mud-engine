//! Run one width per process to isolate peak RSS. See BENCHMARK.md.
use mud::{Engine, Fact, Scalar};
mod common;
use common::measure;

fn main() {
    let mut args = std::env::args().skip(1).filter(|a| a != "--bench");
    let width: usize = args.next().map_or(4, |v| v.parse().unwrap());
    let n: usize = args
        .next()
        .map_or(if width == 0 { 1 } else { 50_000 }, |v| v.parse().unwrap());
    let count = args.any(|a| a == "--count");
    assert!(n > 0 && (width > 0 || n == 1), "use one row at width zero");

    let cols = (0..width)
        .map(|i| format!("c{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let mut e = Engine::default();
    e.subscribe(vec![]).unwrap();
    e.execute(&format!("Mirror({cols}) :- Source({cols})"))
        .unwrap();
    let fields = |i: usize| {
        (0..width)
            .map(|c| Scalar::Int(if c == 0 { i } else { (i + c) % 64 } as i64))
            .collect::<Vec<_>>()
    };
    let facts = || (0..n).map(|i| Fact("Source".into(), fields(i))).collect();
    print!("width={width} n={n}");
    let source = facts();
    measure("add", n, count, || {
        e.apply_facts(source, vec![]).unwrap();
    });
    let probes: Vec<_> = (0..n).map(fields).collect();
    measure("read", n, count, || {
        for row in &probes {
            assert!(e.contains("Mirror", row).unwrap());
        }
    });
    drop(probes);
    let source = facts();
    measure("remove", n, count, || {
        e.apply_facts(vec![], source).unwrap();
    });
    assert!(!e.exists(&format!("Mirror({cols})")).unwrap());
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        if let Some(peak) = status.lines().find_map(|l| l.strip_prefix("VmHWM:")) {
            print!(" peak_kib={}", peak.split_whitespace().next().unwrap());
        }
    }
    println!();
}
