use mud::{CheckpointFormat, Engine};
use serde_json::json;
use std::fs;
use tempfile::tempdir;

#[test]
fn restore_preserves_schema_recursion_and_assertion_ownership() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("room 雪.bin");
    let mut w = Engine::default();
    for cmd in [
        r#"Player("猫, \"Tom\"")"#,
        "Flag()",
        "-Empty(0,1)",
        "Edge(-1,2)",
        "Edge(2,-1)",
        "Path(a,b) :- Edge(a,b)",
        "Path(a,c) :- Path(a,b), Edge(b,c)",
        "Path(-1,2)",
    ] {
        w.execute(cmd).unwrap();
    }
    w.save_as(&path, CheckpointFormat::BinaryV1).unwrap();
    let mut other = Engine::default();
    other.execute("Old(1)").unwrap();
    other.load(&path).unwrap();
    for query in [
        "tables",
        "rules",
        "?Path(a,b)",
        "?Player(name)",
        "?Flag()",
        "?Old(x)",
    ] {
        assert_eq!(w.execute(query).unwrap(), other.execute(query).unwrap());
    }
    assert!(other.execute("Empty(1)").is_err());
    for op in [
        "-Edge(-1,2)",
        "-Path(-1,2)",
        "Edge(4,2)",
        "-Path(a,b) :- Edge(a,b)",
        "?Path(a,b)",
    ] {
        assert_eq!(w.execute(op).unwrap(), other.execute(op).unwrap());
    }
    assert_eq!(other.execute("?Path(a,b)").unwrap(), json!({"rows":[]}));
}

#[test]
fn rotate_and_verify_without_changing_live_state() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("test world.mud");
    let file = json!(path);
    let mut w = Engine::default();
    w.execute("A(1)").unwrap();
    let saved = w.execute(&format!("save {file}")).unwrap();
    assert_eq!(saved["ok"], true);
    w.execute("A(2)").unwrap();
    w.execute(&format!("verify {file}")).unwrap();
    assert_eq!(w.execute("?A(2)").unwrap()["rows"], json!([{}]));
    w.execute(&format!("save {file}")).unwrap();
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    w.execute("-A(2)").unwrap();
    w.execute(&format!("load {file}")).unwrap();
    assert_eq!(
        w.execute("?A(x)").unwrap()["rows"],
        json!([{"x":1},{"x":2}])
    );
}

#[test]
fn bad_files_leave_world_and_unrelated_files_alone() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("test");
    let mut w = Engine::default();
    w.save(&path).unwrap();
    let valid = fs::read(&path).unwrap();
    w.execute("Keep(1)").unwrap();
    for mut bytes in [
        vec![],
        valid[..12].to_vec(),
        valid.clone(),
        valid[..valid.len() - 1].to_vec(),
    ] {
        if bytes == valid {
            bytes[10] ^= 1;
        }
        fs::write(&path, bytes).unwrap();
        assert!(Engine::verify(&path).is_err());
        assert!(w.load(&path).is_err());
        assert_eq!(w.execute("?Keep(1)").unwrap()["rows"], json!([{}]));
    }
    for i in [8, 9] {
        let mut bytes = valid.clone();
        bytes[i] = 99;
        let end = bytes.len() - 4;
        let sum = crc32fast::hash(&bytes[..end]);
        bytes[end..].copy_from_slice(&sum.to_le_bytes());
        fs::write(&path, bytes).unwrap();
        assert!(w.load(&path).is_err());
        assert_eq!(w.execute("?Keep(1)").unwrap()["rows"], json!([{}]));
    }
    fs::write(&path, "unrelated").unwrap();
    assert!(w.save(&path).is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "unrelated");
}

#[test]
fn pending_writes_cannot_leak() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("checkpoint");
    let mut w = Engine::default();
    w.save(&path).unwrap();
    let bytes = fs::read(&path).unwrap();
    w.execute("begin").unwrap();
    w.execute("Staged(1)").unwrap();
    assert!(w.load(&path).is_err());
    assert!(w.save(&path).is_err());
    assert!(w.in_transaction());
    assert!(w.execute(&format!("save {}", json!(path))).is_err());
    assert!(!w.in_transaction());
    assert_eq!(fs::read(path).unwrap(), bytes);
}
