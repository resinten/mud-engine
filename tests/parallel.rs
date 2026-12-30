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

#[test]
fn mixed_commit_joins_two_derived_inputs_across_wave_boundaries() {
    let mut e = Engine::with_threads(3).unwrap();
    e.subscribe(vec!["Out".into()]).unwrap();
    for rule in [
        "L(x) :- Left(x)",
        "R(x) :- Right(x)",
        "Out(x) :- L(x), R(x)",
        "Out(x) :- Backup(x)",
    ] {
        e.execute(rule).unwrap();
    }
    let side = |name: &str| {
        (0..4200)
            .map(|x| Fact(name.into(), vec![Int(x)]))
            .collect::<Vec<_>>()
    };
    let backup = || side("Backup");
    let both = || side("Left").into_iter().chain(side("Right")).collect();
    let first = e.apply_facts(backup(), vec![]).unwrap();
    let empty = json!({"added": [], "removed": []});
    // 8,400 distinct derived inputs span the 8,192-row wave and a tail.
    assert_eq!(e.apply_facts(both(), backup()).unwrap(), empty);
    assert_eq!(e.apply_facts(backup(), both()).unwrap(), empty);
    assert_eq!(e.apply_facts(both(), backup()).unwrap(), empty);
    // Removing just one partner must consume exactly one proof per key.
    let lost = e.apply_facts(side("Unrelated"), side("Left")).unwrap();
    assert_eq!(lost["removed"], first["added"]);
    assert!(!e.exists("Out(_)").unwrap());
}

#[test]
fn changing_join_order_preserves_witnesses_across_anchors_and_loads() {
    let mut e = Engine::with_threads(2).unwrap();
    e.subscribe(vec!["Out".into()]).unwrap();
    // Keep the delta anchor between two possible probe targets. Only the
    // original rule positions can determine who owns a multi-change witness.
    let body = "L(t,x,v,_), Request(t), Key(t,x), R(t,x,v)";
    let rule = format!("Out(t,x,v) :- {body}");
    let query = e.prepare(body, &["t"]).unwrap();
    e.execute(&rule).unwrap();
    let mut data = Vec::new();
    let keys = || {
        (0..128)
            .map(|x| Fact("Key".into(), vec![Int(0), Int(x)]))
            .collect::<Vec<_>>()
    };
    let request = || Fact("Request".into(), vec![Int(0)]);
    let left = |x, v, id| Fact("L".into(), vec![Int(0), Int(x), Int(v), Int(id)]);
    let right = |x, v| Fact("R".into(), vec![Int(0), Int(x), Int(v)]);
    for x in 0..128 {
        // Two supports projecting to one result. Extra rows never match.
        data.extend([left(x, 0, 0), left(x, 0, 1), right(x, 0)]);
        for i in 1..=16 {
            data.push(if x % 2 == 0 {
                left(x, i, 0)
            } else {
                right(x, -i)
            });
        }
    }
    data.extend(keys());
    e.apply_facts(data, vec![]).unwrap();
    for name in ["L", "R"] {
        e.create_index(name, vec![0, 1]).unwrap();
        e.create_index(name, vec![0, 1, 2]).unwrap();
    }
    e.set_profiling(true).unwrap();
    let delta = e.apply_facts(vec![request()], vec![]).unwrap();
    // Each key visits its Key row. Even keys probe one R then two L rows.
    // Odd keys probe two L rows, each of which probes the same single R.
    assert_eq!(e.last_profile().unwrap()["candidate_rows"], 64 * (4 + 5));
    e.set_profiling(false).unwrap();
    assert_eq!(delta["added"].as_array().unwrap().len(), 128);
    let check = |e: &mut Engine| {
        let expected = e.execute("?Key(t,x)").unwrap();
        let rows = e.execute(&format!("?{body}")).unwrap();
        assert_eq!(rows, e.execute("?Out(t,x,v)").unwrap());
        assert_eq!(rows["rows"].as_array().unwrap().len(), 128);
        let prepared = query.query(e, &[mud::ScalarRef::Int(0)]).unwrap();
        assert_eq!(prepared.len(), 128);
        for (i, row) in prepared.iter().enumerate() {
            assert_eq!(*row[0], Int(0));
            assert_eq!(*row[1], Int(expected["rows"][i]["x"].as_i64().unwrap()));
        }
    };
    check(&mut e);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skew.mud");
    e.save(&path).unwrap();
    e.load(&path).unwrap();
    check(&mut e);
    let remove = |id| (0..128).map(|x| left(x, 0, id)).collect();
    let first = e.apply_facts(vec![], remove(0)).unwrap();
    assert_eq!(first, json!({"added":[],"removed":[]}));
    check(&mut e);
    // Remove both remaining partners and the request together, then add
    // them in a single parallel wave. One later removal must clear Out.
    let changes = || {
        let mut batch: Vec<_> = remove(1);
        batch.push(request());
        batch.extend((0..128).map(|x| right(x, 0)));
        batch
    };
    assert_eq!(
        e.apply_facts(vec![], changes()).unwrap()["removed"],
        delta["added"]
    );
    assert_eq!(e.apply_facts(changes(), vec![]).unwrap(), delta);
    check(&mut e);
    assert_eq!(
        e.apply_facts(vec![], keys()).unwrap()["removed"],
        delta["added"]
    );
    assert!(!e.exists("Out(_,_,_)").unwrap());
}
