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
