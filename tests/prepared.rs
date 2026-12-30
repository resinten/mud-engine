use mud::{
    Engine, Fact, Scalar,
    ScalarRef::{Int, Text},
};

#[test]
fn typed_join_plans_see_commits_and_index_backfill() {
    let mut e = Engine::default();
    let q = e
        .prepare(
            "?Watch(t,x,tag,_), Allowed(t,tag), Owner(t,x,actor).",
            &["x", "t"],
        )
        .unwrap();
    assert_eq!(q.parameters(), &["x", "t"]);
    assert_eq!(q.columns(), &["actor", "tag"]);
    let batch = vec![
        vec![Int(1), Text("a")],
        vec![Int(2), Text("a")],
        vec![Int(1), Text("a")],
    ];
    assert!(q.query_many(&e, &batch).unwrap().iter().all(Vec::is_empty));
    assert_eq!(
        e.execute("tables").unwrap()["tables"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    for line in [
        "begin",
        r#"Watch("a",1,2,9)"#,
        r#"Watch("a",1,2,8)"#,
        r#"Watch("a",1,10,9)"#,
        r#"Allowed("a",tag) :- Permit(tag)"#,
        "Permit(10)",
        "Permit(2)",
        r#"Owner("a",1,"tom")"#,
    ] {
        e.execute(line).unwrap();
    }
    assert!(q.query(&e, &batch[0]).unwrap().is_empty());
    e.execute("commit").unwrap();
    let actor = Scalar::Text("tom".into());
    let expected = vec![
        vec![&actor, &Scalar::Int(10)],
        vec![&actor, &Scalar::Int(2)],
    ];
    assert_eq!(q.query(&e, &batch[0]).unwrap(), expected);
    e.create_index("Watch", vec![1, 0]).unwrap();
    assert_eq!(
        q.query_many(&e, &batch).unwrap(),
        vec![expected.clone(), vec![], expected]
    );
    e.execute("-Permit(2)").unwrap();
    assert_eq!(
        q.query(&e, &batch[0]).unwrap(),
        vec![vec![&actor, &Scalar::Int(10)]]
    );
    assert!(q.query(&e, &[Text("1"), Text("a")]).unwrap().is_empty());
    assert!(q.query_many(&e, &[]).unwrap().is_empty());
}

#[test]
fn rebind_literals_across_worlds_and_reject_incompatible_schema() {
    let mut e = Engine::default();
    let q = e.prepare(r#"A(x,"literal",y)"#, &["x"]).unwrap();
    e.execute(r#"A(7,"other",30)"#).unwrap();
    assert!(q.query(&e, &[Int(7)]).unwrap().is_empty());
    e.execute(r#"A(7,"literal",1)"#).unwrap();
    assert_eq!(q.query(&e, &[Int(7)]).unwrap(), vec![vec![&Scalar::Int(1)]]);
    let mut other = Engine::default();
    other.execute(r#"B("literal",99)"#).unwrap();
    other.execute(r#"A(7,"literal",42)"#).unwrap();
    assert_eq!(
        q.query(&other, &[Int(7)]).unwrap(),
        vec![vec![&Scalar::Int(42)]]
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("world.mud");
    other.save(&path).unwrap();
    e.load(&path).unwrap();
    assert_eq!(
        q.query(&e, &[Int(7)]).unwrap(),
        vec![vec![&Scalar::Int(42)]]
    );
    let mut wrong = Engine::default();
    wrong.execute("A(7)").unwrap();
    wrong.save(&path).unwrap();
    e.load(&path).unwrap();
    assert!(q.query(&e, &[Int(7)]).is_err());
    assert!(q.query_many(&e, &[]).is_err());
}

#[test]
fn validate_parameters_before_any_matches_and_support_boolean_queries() {
    let mut e = Engine::default();
    for params in [&["x", "x"][..], &["_"], &["missing"]] {
        assert!(e.prepare("Data(x,_)", params).is_err());
    }
    assert!(e.prepare("A(x), A(x,y)", &[]).is_err());
    let q = e.prepare("Data(x,_), Flag()", &["x"]).unwrap();
    assert!(q.query_many(&e, &[vec![Int(1)], vec![]]).is_err());
    let text = "x\"), Injected(0)\n雪";
    e.apply_facts(
        vec![Fact(
            "Data".into(),
            vec![Scalar::Text(text.into()), Scalar::Int(1)],
        )],
        vec![],
    )
    .unwrap();
    e.execute("Flag()").unwrap();
    assert!(q.columns().is_empty());
    assert_eq!(
        q.query(&e, &[Text(text)]).unwrap(),
        vec![Vec::<&Scalar>::new()]
    );
    assert!(!e.exists("Injected(0)").unwrap());
    let flag = e.prepare("Flag()", &[]).unwrap();
    assert_eq!(flag.query_many(&e, &[vec![], vec![]]).unwrap().len(), 2);
}
