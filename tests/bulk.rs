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

#[test]
fn column_batches_match_tuples_and_preserve_group_boundaries() {
    use mud::Fact;
    let mut e = Engine::default();
    let mut reference = Engine::default();
    for db in [&mut e, &mut reference] {
        db.create_index("Watch", vec![0, 1]).unwrap();
        db.execute("Out(t,v) :- Watch(t,k,v)").unwrap();
        db.subscribe(vec!["Out".to_string()]).unwrap();
    }
    let columns = [
        vec![Text("a"); 3],
        vec![Int(5); 3],
        vec![Int(9), Text("b"), Int(9)],
    ];
    let facts = || {
        [Scalar::Int(9), Scalar::Text("b".into()), Scalar::Int(9)]
            .into_iter()
            .map(|v| {
                Fact(
                    "Watch".into(),
                    vec![Scalar::Text("a".into()), Scalar::Int(5), v],
                )
            })
            .collect()
    };
    for remove in [false, true] {
        assert_eq!(
            e.apply_columns(
                "Watch",
                Some(&columns),
                remove.then_some(columns.as_slice())
            )
            .unwrap(),
            reference
                .apply_facts(facts(), if remove { facts() } else { vec![] })
                .unwrap()
        );
    }
    let (offsets, values) = e
        .query_columns(
            "Watch",
            &[
                Some(vec![Text("a"), Text("z"), Text("a")]),
                Some(vec![Int(5); 3]),
                None,
            ],
        )
        .unwrap();
    let expected = reference
        .query_many("Watch", &[vec![Some(Text("a")), Some(Int(5)), None]])
        .unwrap();
    assert_eq!(offsets, [0, 2, 2, 4]);
    assert_eq!(
        values[0],
        expected[0]
            .iter()
            .flatten()
            .copied()
            .cycle()
            .take(4)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        e.apply_columns("Watch", None, Some(&columns)).unwrap(),
        reference.apply_facts(vec![], facts()).unwrap()
    );
}

#[test]
fn column_validation_is_atomic_even_for_empty_batches() {
    let mut e = Engine::default();
    let cols = [vec![Int(1)], vec![Int(2)]];
    e.apply_columns("R", Some(&cols), None).unwrap();
    assert!(e
        .apply_columns("R", Some(&[vec![], vec![Int(3)]]), Some(&cols))
        .is_err());
    assert!(e.apply_columns("R", Some(&[vec![]]), None).is_err());
    assert!(e.apply_columns("S", Some(&[vec![]]), Some(&cols)).is_err());
    assert!(e
        .query_columns("R", &[Some(vec![]), Some(vec![Int(1)])])
        .is_err());
    e.execute("begin").unwrap();
    assert!(e.apply_columns("R", None, Some(&cols)).is_err());
    assert_eq!(e.query_columns("R", &[None, None]).unwrap().0, [0, 1]);
}
