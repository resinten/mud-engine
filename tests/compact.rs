use mud::{Engine, Fact, Scalar, ScalarRef};
use serde_json::json;

#[test]
fn compact_is_explicit_and_skips_clean_worlds() {
    let mut e = Engine::default();
    assert_eq!(
        e.execute("compact").unwrap(),
        json!({"symbols_before":0,"symbols_after":0,"reclaimed":0})
    );
    e.execute("begin").unwrap();
    e.execute("A(1)").unwrap();
    assert!(e.compact().is_err());
    assert!(e.in_transaction());
    e.execute("commit").unwrap();
    e.execute(r#"A("1")"#).unwrap();
    e.execute("Flag()").unwrap();
    e.execute("A(2)").unwrap();
    e.execute("-A(2)").unwrap();
    assert_eq!(
        e.execute("compact").unwrap(),
        json!({"symbols_before":3,"symbols_after":2,"reclaimed":1})
    );
    assert_eq!(e.compact().unwrap().reclaimed(), 0);
    e.execute("-A(1)").unwrap();
    e.execute(r#"-A("1")"#).unwrap();
    assert_eq!(e.compact().unwrap().symbols_after, 0);
    assert!(e.exists("Flag()").unwrap());
    assert!(e.execute("A(1,2)").is_err());
    e.execute("begin").unwrap();
    e.execute("A(3)").unwrap();
    assert!(e.execute("compact").is_err());
    assert!(!e.in_transaction());
    assert!(!e.exists("A(3)").unwrap());
}

#[test]
fn compact_preserves_rule_only_literals_and_discards_deleted_rules() {
    let mut e = Engine::default();
    let live = r#"Action(x,"雪") :- Tag(x,"allowed"), Access(x,7)"#;
    let dead = r#"Old("gone") :- Gone("obsolete")"#;
    e.execute(dead).unwrap();
    e.execute(live).unwrap();
    e.execute(&format!("-{dead}")).unwrap();
    assert_eq!(
        e.execute("compact").unwrap(),
        json!({"symbols_before":5,"symbols_after":3,"reclaimed":2})
    );
    e.execute(r#"Tag(1,"allowed")"#).unwrap();
    e.execute("Access(1,7)").unwrap();
    assert!(e.exists(r#"Action(1,"雪")"#).unwrap());
    e.execute(&format!("-{live}")).unwrap();
    assert!(!e.exists("Action(_,_)").unwrap());
    assert_eq!(e.compact().unwrap().reclaimed(), 1);
}

#[test]
fn remapped_indexes_supports_and_recursion_match_uncompacted_replay() {
    let mut e = Engine::with_threads(2).unwrap();
    let mut reference = Engine::default();
    let setup = |engine: &mut Engine| {
        engine.create_index("Watch", vec![0, 1]).unwrap();
        engine.create_index("Watch", vec![0, 1, 2]).unwrap();
        engine.create_index("Out", vec![0, 1]).unwrap();
        engine.subscribe(vec!["Out".into(), "Path".into()]).unwrap();
    };
    let body = r#"Out(t,x,k) :- Watch(t,x,k,_,_), Enabled(t,"yes")"#;
    for world in [&mut e, &mut reference] {
        setup(world);
        for command in [
            "Unused(-1)",
            "-Unused(-1)",
            body,
            r#"Watch("t",1,3,0,"a")"#,
            r#"Watch("t",1,3,0,"b")"#,
            r#"Enabled("t","yes")"#,
            r#"Out("t",1,3)"#,
            "Path(a,b) :- Edge(a,b)",
            "Path(a,c) :- Path(a,b), Edge(b,c)",
            "Edge(1,2)",
            "Edge(2,3)",
            "Edge(3,1)",
            "Path(1,2)",
        ] {
            world.execute(command).unwrap();
        }
    }
    let plan = e
        .prepare(r#"Out(t,x,k), Enabled(t,"yes")"#, &["t", "x"])
        .unwrap();
    assert_eq!(e.compact().unwrap().reclaimed(), 1);
    assert_eq!(e.threads(), 2);
    assert_eq!(
        plan.query(&e, &[ScalarRef::Text("t"), ScalarRef::Int(1)])
            .unwrap(),
        vec![vec![&Scalar::Int(3)]]
    );
    let key = vec![
        Some(ScalarRef::Text("t")),
        Some(ScalarRef::Int(1)),
        Some(ScalarRef::Int(3)),
        None,
        None,
    ];
    assert_eq!(e.query_many("Watch", &[key]).unwrap()[0].len(), 2);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("world.mud");
    e.save(&path).unwrap();
    Engine::verify(&path).unwrap();
    let mut loaded = Engine::default();
    setup(&mut loaded);
    loaded.load(&path).unwrap();
    for cmd in [
        "tables",
        "rules",
        "?Path(a,b)",
        "?Watch(t,x,k,v,w)",
        r#"-Out("t",1,3)"#,
        r#"-Watch("t",1,3,0,"a")"#,
        r#"-Watch("t",1,3,0,"b")"#,
        "begin",
        "-Edge(1,2)",
        "-Path(1,2)",
        "Edge(3,4)",
        "commit",
        "?Path(a,b)",
        r#"Watch("t",1,3,0,"c")"#,
        r#"-Enabled("t","yes")"#,
        "?Out(t,x,k)",
        "-Path(a,c) :- Path(a,b), Edge(b,c)",
        "tables",
    ] {
        let expected = reference.execute(cmd).unwrap();
        assert_eq!(e.execute(cmd).unwrap(), expected, "{cmd}");
        assert_eq!(loaded.execute(cmd).unwrap(), expected, "after load: {cmd}");
    }
}

#[test]
fn sparse_survivors_across_bitmap_boundaries_and_parallel_commits() {
    let mut e = Engine::with_threads(3).unwrap();
    e.execute("Mirror(x) :- A(x)").unwrap();
    let facts = |n: i64| {
        (0..1025)
            .map(|i| Fact("A".into(), vec![Scalar::Int(i + n)]))
            .collect::<Vec<_>>()
    };
    for round in 0..4 {
        let start = round * 1025;
        e.apply_facts(facts(start), vec![]).unwrap();
        let keep = |i: i64| matches!(i % 64, 0 | 1 | 63);
        let deleted = facts(start)
            .into_iter()
            .enumerate()
            .filter_map(|(i, f)| (!keep(i as i64)).then_some(f))
            .collect();
        e.apply_facts(vec![], deleted).unwrap();
        let expected: Vec<_> = (0..1025).map(keep).collect();
        let n = expected.iter().filter(|&&b| b).count();
        let stats = e.compact().unwrap();
        assert_eq!(stats.symbols_after, n);
        assert_eq!(stats.symbols_before, 1025);
        let keys: Vec<_> = (0..1025).map(|i| vec![ScalarRef::Int(i + start)]).collect();
        for table in ["A", "Mirror"] {
            assert_eq!(e.contains_many(table, &keys).unwrap(), expected);
        }
        e.apply_facts(vec![], facts(start)).unwrap();
        assert_eq!(e.compact().unwrap().symbols_after, 0);
    }
}
