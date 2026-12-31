use mud::Engine;
use serde_json::{json, Value};
fn run(e: &mut Engine, script: &str) -> Value {
    script
        .lines()
        .map(|s| e.execute(s).unwrap())
        .last()
        .unwrap()
}
#[test]
fn batch() {
    let mut e = Engine::default();
    assert_eq!(
        run(
            &mut e,
            r#"begin
CanMove(p,d) :- Player(p), At(p,r), Exit(r,d)
Player("tom")
Player("tom")
At("tom",1)
Exit(1,2)
?Player(name)"#
        ),
        json!({"rows":[]})
    );
    assert_eq!(run(&mut e, "commit")["added"].as_array().unwrap().len(), 4);
    assert_eq!(
        run(&mut e, "?CanMove(name,d)"),
        json!({"rows":[{"name":"tom","d":2}]})
    );
    assert_eq!(run(&mut e, "tables Can")["tables"][0]["count"], 1);
    assert_eq!(
        run(&mut e, "rules Can")["rules"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        run(&mut e, r#"Player("tom")"#),
        json!({"added":[],"removed":[]})
    );
    assert_eq!(
        run(&mut e, r#"-Player("tom")"#)["removed"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}
#[test]
fn atomic() {
    let mut e = Engine::default();
    run(&mut e, "begin\nA(1)");
    assert!(e.execute("A(2,3)").is_err());
    assert!(e.execute("commit").is_err());
    assert_eq!(run(&mut e, "tables"), json!({"tables":[]}));
    assert_eq!(
        run(&mut e, "begin\nA(1)\n-A(1)\ncommit"),
        json!({"added":[],"removed":[]})
    );
    assert_eq!(
        run(&mut e, "begin\nA(1)\nrollback\n?A(x)"),
        json!({"rows":[]})
    );
    assert!(e.execute("B(y) :- A(x)").is_err());
}
#[test]
fn recursive_deletion() {
    let mut e = Engine::default();
    run(
        &mut e,
        "Edge(1,2)\nEdge(2,1)\nPath(x,y) :- Edge(x,y)\nPath(x,z) :- Path(x,y), Edge(y,z)",
    );
    assert_eq!(run(&mut e, "?Path(x,x)"), json!({"rows":[{"x":1},{"x":2}]}));
    assert_eq!(
        run(&mut e, "-Edge(1,2)\n?Path(x,y)"),
        json!({"rows":[{"x":2,"y":1}]})
    );
}
#[test]
fn supports() {
    let mut e = Engine::default();
    run(&mut e, "A(1)\nB(1)\nC(x) :- A(x)\nC(x) :- B(x)");
    assert_eq!(run(&mut e, "-C(x) :- A(x)")["removed"], json!([]));
    assert_eq!(run(&mut e, "-B(1)\n?C(x)")["rows"], json!([]));
}
#[test]
fn literals() {
    let mut e = Engine::default();
    assert_eq!(
        run(
            &mut e,
            r#"A("a, \"b\"", -2)
B(-2)
?A(name,n),B(n)"#
        ),
        json!({"rows":[{"name":"a, \"b\"","n":-2}]})
    );
}

#[test]
fn change_rules_and_supports_in_one_batch() {
    let mut e = Engine::default();
    run(
        &mut e,
        "begin\nA(1,2)\nA(1,3)\nB(x) :- A(x,_)\nC(x) :- B(x)\nB(x) :- C(x)\ncommit",
    );
    let d = run(&mut e, "-A(1,2)");
    assert_eq!(d["removed"], json!([{"table":"A","row":[1,2]}]));
    let d = run(&mut e, "begin\n-B(x) :- A(x,_)\nB(x) :- A(x,3)\ncommit");
    assert_eq!(d, json!({"added":[],"removed":[]}));
    run(&mut e, "B(1)\n-A(1,3)");
    assert_eq!(run(&mut e, "?C(1)")["rows"], json!([{}]));
    assert_eq!(run(&mut e, "-B(1)")["removed"].as_array().unwrap().len(), 2);
}

#[test]
fn recursive_batches_match_independent_transitive_closure() {
    let mut e = Engine::default();
    run(
        &mut e,
        "Path(x,y) :- Edge(x,y)\nPath(x,z) :- Path(x,y), Path(y,z)",
    );
    let mut edges = [[false; 7]; 7];
    let mut old = edges;
    let mut seed = 83u32;
    for _ in 0..100 {
        run(&mut e, "begin");
        for _ in 0..4 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let (x, y) = ((seed % 7) as usize, ((seed / 7) % 7) as usize);
            edges[x][y] = !edges[x][y];
            let sign = if edges[x][y] { "" } else { "-" };
            run(&mut e, &format!("{sign}Edge({x},{y})"));
        }
        let d = run(&mut e, "commit");
        let mut path = edges;
        for k in 0..7 {
            for x in 0..7 {
                for y in 0..7 {
                    path[x][y] |= path[x][k] && path[k][y];
                }
            }
        }
        let mut expected = vec![];
        let mut added = vec![];
        let mut removed = vec![];
        for x in 0..7 {
            for y in 0..7 {
                if path[x][y] {
                    expected.push(json!({"x":x,"y":y}));
                }
                if path[x][y] != old[x][y] {
                    let list = if path[x][y] { &mut added } else { &mut removed };
                    list.push(json!([x, y]));
                }
            }
        }
        for (key, rows) in [("added", added), ("removed", removed)] {
            let actual: Vec<_> = d[key]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["table"] == "Path")
                .map(|r| r["row"].clone())
                .collect();
            assert_eq!(actual, rows);
        }
        assert_eq!(run(&mut e, "?Path(x,y)")["rows"], json!(expected));
        old = path;
    }
}

#[test]
fn indexed_join_handles_repeated_variables_constants_and_projection() {
    let mut e = Engine::default();
    run(&mut e,"begin\nPair(1,1)\nPair(1,2)\nPair(2,2)\nPair(2,3)\nTag(2,7)\nTag(2,8)\nPick(x) :- Tag(x,_), Pair(x,x), Pair(x,3)\ncommit");
    assert_eq!(run(&mut e, "?Pick(x)")["rows"], json!([{"x":2}]));
    assert_eq!(
        run(&mut e, "?Pair(x,x),Tag(x,_),Pair(_,x)")["rows"],
        json!([{"x":2}])
    );
    let delta = run(&mut e, "begin\n-Tag(2,7)\n-Tag(2,8)\nTag(2,9)\ncommit");
    assert_eq!(delta["removed"].as_array().unwrap().len(), 2);
    assert_eq!(run(&mut e, "-Pair(2,3)\n?Pick(x)")["rows"], json!([]));
}

#[test]
fn text_batches_are_atomic_and_respect_open_transactions() {
    let mut e = Engine::default();
    for invalid in [
        "commit", "rollback", "begin", "?A(x)", "save x", "bad", "A(1,2)",
    ] {
        assert!(e.apply(["A(1)", invalid]).is_err());
        assert!(!e.in_transaction());
        assert_eq!(e.execute("tables").unwrap(), json!({"tables":[]}));
    }
    let delta = e.apply(["A(1)", "-A(1)", "A(2)", "B(x) :- A(x)"]).unwrap();
    assert_eq!(delta["added"].as_array().unwrap().len(), 2);
    assert!(e.exists("B(2)").unwrap());
    e.execute("begin").unwrap();
    e.execute("-A(2)").unwrap();
    assert!(e.apply(["A(3)"]).is_err());
    assert!(e.in_transaction());
    e.execute("commit").unwrap();
    assert!(!e.exists("B(_)").unwrap());
}
