use mud::{Engine, Fact, Scalar::Int};
use serde_json::json;

#[test]
fn thread_budget_is_local_and_survives_load() {
    assert_eq!(Engine::default().threads(), 1);
    assert!(Engine::with_threads(0).is_err());
    assert!(Engine::with_threads(usize::MAX).is_err());
    let mut e = Engine::with_threads(2).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("world.mud");
    Engine::default().save(&path).unwrap();
    e.load(&path).unwrap();
    assert_eq!(e.threads(), 2);
}

#[test]
fn join_across_waves_and_partial_tail() {
    let mut e = Engine::with_threads(2).unwrap();
    e.subscribe(vec!["Out".into()]).unwrap();
    e.execute("Out(x) :- Left(x), Right(x)").unwrap();
    let rows = || {
        (0..8301)
            .flat_map(|i| ["Left", "Right"].map(|name| Fact(name.into(), vec![Int(i)])))
            .collect()
    };
    let added = e.apply_facts(rows(), vec![]).unwrap();
    assert_eq!(added["added"].as_array().unwrap().len(), 8301);
    assert_eq!(
        e.apply_facts(rows(), vec![]).unwrap(),
        json!({"added":[],"removed":[]})
    );
    let removed = e.apply_facts(vec![], rows()).unwrap();
    assert_eq!(removed["removed"], added["added"]);
    assert!(!e.exists("Out(_)").unwrap());
}

#[test]
fn parallel_and_serial_agree_on_cycles_alternative_proofs_and_rule_edits() {
    let mut serial = Engine::default();
    let mut parallel = Engine::with_threads(3).unwrap();
    for e in [&mut serial, &mut parallel] {
        e.create_index("Path", vec![0, 1]).unwrap();
        e.subscribe(vec!["Path".into(), "Loop".into()]).unwrap();
    }
    let mut compare = |cmd: &str| {
        let expected = serial.execute(cmd).unwrap();
        assert_eq!(parallel.execute(cmd).unwrap(), expected, "{cmd}");
    };
    for cmd in [
        "begin",
        "Path(t,x,y) :- Edge(t,x,y)",
        "Path(t,x,z) :- Path(t,x,y), Path(t,y,z)",
        "Path(t,x,y) :- Backup(t,x,y)",
        "Loop(t,x) :- Path(t,x,x)",
    ] {
        compare(cmd);
    }
    for t in 0..160 {
        for name in ["Edge", "Backup"] {
            compare(&format!("{name}({t},1,2)"));
        }
        compare(&format!("Edge({t},2,1)"));
    }
    compare("commit");
    compare("begin");
    for t in 0..160 {
        compare(&format!("-Edge({t},1,2)"));
    }
    compare("commit"); // all cycles still have support
    compare("-Path(t,x,y) :- Backup(t,x,y)");
    compare("Path(t,x,y) :- Backup(t,x,y)");
    let mut seed = 31u32;
    for _ in 0..8 {
        compare("begin");
        for t in 0..160 {
            for (name, x, y) in [
                ("Edge", 1, 2),
                ("Edge", 2, 3),
                ("Edge", 3, 1),
                ("Backup", 1, 2),
            ] {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let sign = if seed >> 31 == 0 { "-" } else { "+" };
                compare(&format!("{sign}{name}({t},{x},{y})"));
            }
        }
        for cmd in ["commit", "?Path(t,x,y)", "?Loop(t,x)", "tables"] {
            compare(cmd);
        }
    }
}
