//! Rule installation and repeated delta joins. Run counts separately from timing.
mod common;
use common::measure;
use mud::{Engine, Fact, Scalar::Int};

const N: i64 = 1024;
const ROUNDS: usize = 12;

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mode = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .map_or("chain", String::as_str);
    let count = args.iter().any(|s| s == "--count");
    let (body, copies) = match mode {
        "unary" => ("Trigger(t,x)", 1),
        "pair" => ("Trigger(t,x), Watch(t,x,k)", 1),
        "chain" => (
            "Trigger(t,x), Watch(t,x,k), Policy(t,k,v), Enabled(t,v), Owner(t,x,v)",
            1,
        ),
        "fanout" => (
            "Trigger(t,x), Watch(t,x,k), Policy(t,k,v), Enabled(t,v), Owner(t,x,v)",
            16,
        ),
        _ => panic!("expected unary, pair, chain or fanout"),
    };
    print!("mode={mode}");
    let rules: Vec<_> = (0..1024)
        .map(|i| format!("View{i}(t,x) :- {body}"))
        .collect();
    let mut catalog = Engine::default();
    catalog.execute("begin").unwrap();
    for rule in &rules {
        catalog.execute(rule).unwrap();
    }
    measure("install", rules.len(), count, || {
        catalog.execute("commit").unwrap();
    });
    drop(catalog);
    let mut e = Engine::default();
    e.subscribe(vec![]).unwrap();
    for table in ["Watch", "Policy", "Owner", "Enabled"] {
        e.create_index(table, vec![0, 1]).unwrap();
    }
    let mut data = Vec::new();
    for i in 0..N {
        let (t, x) = (i % 16, i / 16);
        data.push(Fact("Owner".into(), vec![Int(t), Int(x), Int(x)]));
        data.push(Fact("Enabled".into(), vec![Int(t), Int(x)]));
        for j in 0..copies {
            let k = x * copies + j;
            data.push(Fact("Watch".into(), vec![Int(t), Int(x), Int(k)]));
            data.push(Fact("Policy".into(), vec![Int(t), Int(k), Int(x)]));
        }
    }
    e.apply_facts(data, vec![]).unwrap();
    e.execute(&rules[0]).unwrap();
    let batch = || {
        (0..N)
            .map(|i| Fact("Trigger".into(), vec![Int(i % 16), Int(i / 16)]))
            .collect::<Vec<_>>()
    };
    e.apply_facts(batch(), vec![]).unwrap();
    assert_eq!(e.execute("tables View0").unwrap()["tables"][0]["count"], N);
    e.apply_facts(vec![], batch()).unwrap();
    assert!(!e.exists("View0(_,_)").unwrap());
    let rounds: Vec<_> = (0..ROUNDS).map(|_| (batch(), batch())).collect();
    measure("delta", ROUNDS * 2 * N as usize, count, || {
        for (add, remove) in rounds {
            e.apply_facts(add, vec![]).unwrap();
            e.apply_facts(vec![], remove).unwrap();
        }
    });
    assert!(!e.exists("View0(_,_)").unwrap());
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        if let Some(peak) = status.lines().find_map(|l| l.strip_prefix("VmHWM:")) {
            print!(" peak_kib={}", peak.trim());
        }
    }
    println!();
}
