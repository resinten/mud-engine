use mud::Engine;
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mud-cluster"))
}

struct Client {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Client {
    fn start(state: Option<&Path>, shards: usize) -> Self {
        let mut cmd = binary();
        if let Some(path) = state {
            cmd.arg("--state").arg(path);
        }
        if shards > 0 {
            cmd.arg("--workers").arg(shards.to_string());
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self { child, output }
    }

    fn write(&mut self, line: &str) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{line}").unwrap();
    }

    fn call(&mut self, line: &str) -> Value {
        self.write(line);
        let mut reply = String::new();
        self.output.read_line(&mut reply).unwrap();
        serde_json::from_str(&reply).unwrap()
    }

    fn stop(mut self) {
        self.child.stdin.take();
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.child.stdin.take();
        let _ = self.child.wait();
    }
}

fn rejects_start(path: &Path, count: usize) {
    let output = binary()
        .arg("--state")
        .arg(path)
        .arg("--workers")
        .arg(count.to_string())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn default_is_ephemeral_and_checks_placement_and_arity() {
    let mut c = Client::start(None, 0);
    assert_eq!(c.call("Player(\"tom\")")["epoch"], 1);
    assert_eq!(c.call("?Player(name)"), json!({"rows":[{"name":"tom"}]}));
    for invalid in [
        "Flag()",
        "Can(x) :- Player(t), Has(t,x)",
        "?A(t), B(u)",
        "?A(_), B(_)",
        "Player(1,2)",
        "save anywhere",
        "checkpoint",
    ] {
        assert!(c.call(invalid)["error"].is_string(), "{invalid}");
    }
    assert_eq!(c.call("status")["epoch"], 1);
    assert_eq!(c.call("status")["shards"].as_array().unwrap().len(), 2);
    assert_eq!(c.call("begin")["ok"], true);
    c.call("Player(3)");
    assert_eq!(c.call("?Player(3)")["rows"], json!([]));
    assert_eq!(c.call("rollback")["ok"], true);
    assert_eq!(c.call("?Player(3)")["rows"], json!([]));
    c.stop();
    let mut fresh = Client::start(None, 0);
    assert_eq!(fresh.call("tables")["tables"], json!([]));
}

#[test]
fn stage_failure_rolls_back_all_workers_and_keeps_the_session_usable() {
    let mut c = Client::start(None, 2);
    c.call("begin");
    c.call("Good(0, 1)");
    // Non-key variables pass placement checks, but fail on one worker.
    c.call("Bad(1, unbound)");
    assert!(c.call("commit")["error"].is_string());
    assert_eq!(c.call("tables")["tables"], json!([]));
    assert_eq!(c.call("Good(0)")["epoch"], 1);
    assert!(c.call("Good(1,2)")["error"].is_string());
    assert!(c.call("?Good(1,2)")["error"].is_string());
    assert_eq!(c.call("Good(1)")["epoch"], 2);
    assert_eq!(c.call("?Good(_)")["rows"], json!([{}]));
    assert_eq!(c.call("tables Go")["tables"][0]["count"], 2);
    assert_eq!(
        c.call("status")["shards"],
        json!([{"shard":0,"rows":1},{"shard":1,"rows":1}])
    );
}

#[test]
fn parity_with_one_engine_including_recursive_deletes_and_mixed_batches() {
    let mut c = Client::start(None, 4);
    let mut reference = Engine::default();
    let rules = [
        "Reach(t,x,y) :- Edge(t,x,y)",
        "Reach(t,x,z) :- Reach(t,x,y), Edge(t,y,z)",
        "Visible(t,x) :- Reach(t,x,_)",
    ];
    let mut random = 23u32;
    for n in 0..40 {
        let mut commands = Vec::new();
        if n == 0 {
            commands.extend(rules.map(String::from));
        }
        for _ in 0..32 {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            let sign = if random & 512 == 0 { "-" } else { "+" };
            commands.push(format!(
                "{sign}Edge({},{},{})",
                random % 8,
                (random >> 10) % 5,
                (random >> 17) % 5
            ));
        }
        if n == 20 {
            commands.push(format!("-{}", rules[1]));
        }
        if n == 25 {
            commands.push(rules[1].to_string());
        }
        let mut expected = reference.apply(&commands).unwrap();
        expected["epoch"] = json!(n + 1);
        let request = json!({"epoch":n+1,"changes":commands}).to_string();
        assert_eq!(c.call(&request), expected);
        for query in [
            "?Reach(t,x,y)",
            "?Visible(2,x)",
            "?Edge(t,x,y), Visible(t,y)",
            "?Reach(_,x,_)",
            "tables",
            "rules Re",
        ] {
            assert_eq!(c.call(query), reference.execute(query).unwrap(), "{query}");
        }
    }
}

#[test]
fn canonical_typed_keys_and_subscriptions() {
    let mut c = Client::start(None, 3);
    c.call(r#"subscribe ["Can"]"#);
    c.call("Can(t,x) :- Seen(t,x)");
    assert_eq!(
        c.call(r#"Seen("a\u0000猫,(x)", "a:-b")"#)["added"],
        json!([{"table":"Can","row":["a\0猫,(x)","a:-b"]}])
    );
    assert_eq!(
        c.call(r#"?Can("a\u0000\u732b,(x)",x)"#)["rows"],
        json!([{"x":"a:-b"}])
    );
    c.call("Seen(-0,1)");
    c.call(r#"Seen("0",2)"#);
    assert_eq!(c.call("?Can(0,x)")["rows"], json!([{"x":1}]));
    assert_eq!(c.call(r#"?Can("0",x)"#)["rows"], json!([{"x":2}]));
    c.call("subscribe []");
    assert_eq!(c.call("Seen(2,10)")["added"], json!([]));
    assert_eq!(c.call("?Can(2,10)")["rows"], json!([{}]));
    c.call("subscribe *");
    assert_eq!(
        c.call("-Seen(2,10)")["removed"].as_array().unwrap().len(),
        2
    );
}

#[test]
fn restart_from_log_then_snapshot_and_tail_with_retry_and_fencing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let start = || Client::start(Some(path), 2);
    let mut c = start();
    let first = r#"{"epoch":1,"changes":["A(0)","A(1)","B(t) :- A(t)"]}"#;
    let result = c.call(first);
    assert_eq!(result["epoch"], 1);
    rejects_start(path, 2); // second live writer
    c.stop();
    let mut c = start();
    assert_eq!(c.call(first), result);
    assert_eq!(c.call("checkpoint")["checkpoint"], 1);
    let next = r#"{"epoch":2,"changes":["-A(1)","A(2)"]}"#;
    let second = c.call(next);
    assert_eq!(second["epoch"], 2);
    c.stop();
    // Neither a stray journal entry nor an unreferenced shard file is visible.
    fs::write(path.join("batch-3"), b"orphan").unwrap();
    fs::write(path.join("snapshot-2-1.mud"), b"unfinished").unwrap();
    let mut c = start();
    assert_eq!(c.call(next), second);
    for bad in [
        first,
        r#"{"epoch":2,"changes":[]}"#,
        r#"{"epoch":4,"changes":[]}"#,
    ] {
        assert!(c.call(bad)["error"].is_string());
    }
    assert_eq!(c.call("?B(t)")["rows"], json!([{"t":0},{"t":2}]));
    assert_eq!(c.call("checkpoint")["checkpoint"], 2);
    assert!(!path.join("batch-1").exists());
    c.stop();
    rejects_start(path, 3);
    let mut c = start();
    assert_eq!(c.call(next), second);
    assert_eq!(c.call("tables A")["tables"][0]["count"], 2);
    assert!(c.call("A(9,10)")["error"].is_string());
    c.stop();
    fs::write(path.join("snapshot-2-0.mud"), b"broken").unwrap();
    rejects_start(path, 2);
}

#[test]
fn failed_publication_cannot_leak_a_partial_commit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let mut c = Client::start(Some(path), 2);
    assert_eq!(c.call("A(1)")["epoch"], 1);
    fs::create_dir(path.join("batch-2")).unwrap();
    c.write(r#"{"epoch":2,"changes":["A(0)","-A(1)"]}"#);
    assert!(!c.child.wait().unwrap().success());
    assert_eq!(c.output.read_line(&mut String::new()).unwrap(), 0);
    let mut c = Client::start(Some(path), 2);
    assert_eq!(c.call("?A(t)")["rows"], json!([{"t":1}]));
    c.stop();
    fs::write(path.join("batch-1"), b"damaged").unwrap();
    rejects_start(path, 2);
}

#[test]
fn second_shard_checkpoint_failure_preserves_last_generation_and_journal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let mut c = Client::start(Some(path), 2);
    assert_eq!(
        c.call(r#"{"epoch":1,"changes":["A(0)","A(1)"]}"#)["epoch"],
        1
    );
    assert_eq!(c.call("checkpoint")["checkpoint"], 1);
    let update = r#"{"epoch":2,"changes":["-A(0)","A(3)"]}"#;
    let delta = c.call(update);
    let head = fs::read(path.join("CURRENT")).unwrap();
    // Let shard zero install its snapshot, then force the next rename to fail.
    fs::create_dir(path.join("snapshot-2-1.mud")).unwrap();
    c.write("checkpoint");
    assert!(!c.child.wait().unwrap().success());
    assert!(path.join("snapshot-2-0.mud").is_file());
    assert_eq!(fs::read(path.join("CURRENT")).unwrap(), head);

    let mut restored = Client::start(Some(path), 2);
    assert_eq!(restored.call("status")["checkpoint_epoch"], 1);
    assert_eq!(restored.call(update), delta);
    assert_eq!(restored.call("?A(x)")["rows"], json!([{"x":1},{"x":3}]));
}

#[cfg(not(feature = "debug-server"))]
#[test]
fn standard_build_rejects_both_console_modes() {
    for flag in ["--debug", "--debug-write"] {
        let output = binary().arg(flag).output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("token"));
    }
}

#[test]
fn invalid_adapter_settings_do_not_create_local_state() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        vec!["--state-adapter", "missing"],
        vec!["--state", "missing://bucket/world"],
        vec!["--state", "s3:/wrong"],
        vec![
            "--state",
            "world",
            "--state-adapter",
            "no-such-mud-state-adapter",
        ],
    ] {
        let output = binary()
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
