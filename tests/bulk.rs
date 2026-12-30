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
