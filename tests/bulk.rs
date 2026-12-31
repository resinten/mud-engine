use mud::{
    Engine, Scalar,
    ScalarRef::{Int, Text},
};

#[test]
fn typed_probes_are_ordered_and_see_only_committed_rows() {
    let mut e = Engine::default();
    e.create_index("R", vec![0, 2]).unwrap();
    e.execute(r#"R("x", "out", 1)"#).unwrap();
    e.execute(r#"R("x", 5, 1)"#).unwrap();
    e.execute("begin").unwrap();
    e.execute(r#"-R("x", "out", 1)"#).unwrap();
    let keys = [
        vec![Text("x"), Text("out"), Int(1)],
        vec![Text("x"), Text("out"), Text("1")],
    ];
    assert!(e.contains_ref("R", &keys[0]).unwrap());
    assert!(!e.contains_ref("R", &keys[1]).unwrap());
    assert!(!e.contains_ref("Absent", &keys[0]).unwrap());
    assert!(e.contains_ref("R", &[]).is_err());
    assert!(e.contains_ref("bad name", &keys[0]).is_err());
    assert_eq!(e.contains_many("R", &keys).unwrap(), [true, false]);
    let patterns = [
        vec![Some(Text("x")), None, Some(Int(1))],
        vec![None, Some(Int(1)), None],
        vec![None, Some(Int(5)), None],
    ];
    let x = Scalar::Text("x".into());
    let out = Scalar::Text("out".into());
    assert_eq!(
        e.query_many("R", &patterns).unwrap(),
        vec![
            vec![vec![&out], vec![&Scalar::Int(5)]],
            vec![],
            vec![vec![&x, &Scalar::Int(1)]],
        ]
    );
    assert!(e.query_many("R", &[vec![None]]).is_err());
    e.execute("commit").unwrap();
    assert!(!e.contains_ref("R", &keys[0]).unwrap());
    assert_eq!(e.contains_many("R", &keys).unwrap(), [false, false]);
}

#[test]
fn packed_lookups_match_single_column_indexes_on_skewed_mixed_keys() {
    use mud::{Fact, Scalar::Int as Number};

    let mut indexed = Engine::with_threads(2).unwrap();
    let mut reference = Engine::default();
    // Register the pair before the table exists. Backfill a different
    // three-column index later and probe partial and overlapping keys.
    indexed.create_index("Watch", vec![2, 0]).unwrap();
    let facts = |tag: i64| {
        (0..512)
            .map(|x| {
                Fact(
                    "Watch".into(),
                    vec![Number(x % 2), Number(x), Number(x % 3), Number(tag)],
                )
            })
            .collect()
    };
    for e in [&mut indexed, &mut reference] {
        e.execute("Out(x,k) :- Request(t,id), Watch(t,x,id,k)")
            .unwrap();
        e.apply_facts(facts(0), vec![]).unwrap();
        e.execute(r#"Watch("1",7,0,0)"#).unwrap();
        e.execute("Watch(3,9,5,0)").unwrap();
    }
    indexed.create_index("Watch", vec![0, 2]).unwrap();
    indexed.create_index("Watch", vec![3, 2, 0]).unwrap();
    let patterns = [
        vec![Some(Int(1)), None, Some(Int(0)), None],
        vec![Some(Text("1")), None, Some(Int(0)), None],
        vec![Some(Int(0)), None, Some(Int(5)), None],
        vec![None, None, Some(Int(0)), Some(Int(0))],
        vec![Some(Int(0)), None, Some(Int(2)), Some(Int(1))],
    ];
    for cmd in ["Request(1,0)", "Request(0,2)", "-Request(1,0)"] {
        assert_eq!(
            indexed.execute(cmd).unwrap(),
            reference.execute(cmd).unwrap()
        );
        assert_eq!(
            indexed.query_many("Watch", &patterns).unwrap(),
            reference.query_many("Watch", &patterns).unwrap()
        );
    }
    assert_eq!(
        indexed.apply_facts(facts(1), facts(0)).unwrap(),
        reference.apply_facts(facts(1), facts(0)).unwrap()
    );
    assert_eq!(
        indexed.query_many("Watch", &patterns).unwrap(),
        reference.query_many("Watch", &patterns).unwrap()
    );
    assert_eq!(
        indexed.execute("?Out(x,k)").unwrap(),
        reference.execute("?Out(x,k)").unwrap()
    );
}
