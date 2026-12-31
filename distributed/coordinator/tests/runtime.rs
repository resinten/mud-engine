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
        Self::with_options(state, shards, &[])
    }

    fn with_options(state: Option<&Path>, shards: usize, args: &[&str]) -> Self {
        let mut cmd = binary();
        cmd.args(args);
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

#[test]
fn schedules_count_only_committed_batches_and_retry_after_restore() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::with_options(
        Some(dir.path()),
        2,
        &["--durability", "checkpoint", "--checkpoint-every", "2"],
    );
    let first = r#"{"epoch":1,"changes":["A(0)","A(1)"]}"#;
    let one = c.call(first);
    assert_eq!(c.call(first), one);
    assert!(c.call("A(0,1)")["error"].is_string());
    c.call("begin");
    c.call("A(2)");
    c.call("rollback");
    assert_eq!(c.call("status")["durable_epoch"], 0);
    assert!(!dir.path().join("CURRENT").exists());
    let second = r#"{"epoch":2,"changes":["B(t) :- A(t)"]}"#;
    let two = c.call(second);
    assert_eq!(c.call("status")["checkpoint_epoch"], 2);
    assert!(!dir.path().join("batch-1").exists());
    assert_eq!(c.call("-A(0)")["epoch"], 3);
    assert_eq!(c.call("status")["durable_epoch"], 2);
    c.stop();
    let mut c = Client::start(Some(dir.path()), 2);
    assert_eq!(c.call(second), two);
    assert_eq!(c.call("?B(t)")["rows"], json!([{"t":0},{"t":1}]));
    assert_eq!(c.call("status")["durability"], "checkpoint");
    assert_eq!(c.call("status")["checkpoint_interval"], 300);
}

#[test]
fn halt_and_restore_rewinds_journal_schema_rules_and_subscriptions() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::start(Some(dir.path()), 2);
    assert_eq!(c.call("halt")["halted"], true);
    assert!(c.call("restore")["error"].is_string());
    assert_eq!(c.call("resume")["halted"], false);
    c.call("subscribe [\"B\"]");
    let batch = r#"{"epoch":1,"changes":["A(0)","A(1)","B(t) :- A(t)"]}"#;
    let original = c.call(batch);
    assert_eq!(c.call("checkpoint")["checkpoint"], 1);
    c.call("-A(0)");
    c.call("Extra(1)");
    c.call("-B(t) :- A(t)");
    assert!(c.call("restore")["error"].is_string());
    assert_eq!(c.call("halt")["epoch"], 4);
    for cmd in ["begin", "A(4)", "-A(1)", "subscribe *", batch, "restore 3"] {
        assert!(c.call(cmd)["error"].is_string(), "{cmd}");
    }
    assert_eq!(c.call("?A(0)")["rows"], json!([]));
    assert_eq!(c.call("restore 1")["restored"], 1);
    assert_eq!(c.call("status")["halted"], true);
    assert_eq!(c.call("?B(t)")["rows"], json!([{"t":0},{"t":1}]));
    assert_eq!(c.call("tables Extra")["tables"], json!([]));
    assert_eq!(c.call("resume")["halted"], false);
    assert_eq!(c.call(batch), original);
    assert_eq!(c.call("-A(1)")["removed"], json!([{"table":"B","row":[1]}]));
    assert_eq!(c.call("Extra(0,2)")["epoch"], 3);
    c.stop();
    let mut c = Client::start(Some(dir.path()), 2);
    assert_eq!(c.call("?B(t)")["rows"], json!([{"t":0}]));
    assert_eq!(c.call("halt")["epoch"], 3);
    assert_eq!(c.call("restore")["restored"], 1);
    c.stop();
    let mut c = Client::start(Some(dir.path()), 2);
    assert_eq!(c.call("status")["epoch"], 1);
    assert_eq!(c.call("?B(1)")["rows"], json!([{}]));
}

#[test]
fn idle_timer_checkpoints_only_committed_data_and_pauses_during_halt() {
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::with_options(
        Some(dir.path()),
        2,
        &[
            "--durability",
            "checkpoint",
            "--checkpoint-interval",
            "1",
            "--checkpoint-every",
            "100",
        ],
    );
    assert_eq!(c.call("A(0)")["epoch"], 1);
    c.call("begin");
    c.call("A(1)");
    let deadline = Instant::now() + Duration::from_secs(8);
    // No stdin traffic while waiting. Observe a shard to prove timer wakeup.
    while !dir.path().join("snapshot-1-1.mud").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(c.call("status")["checkpoint_epoch"], 1);
    assert_eq!(c.call("commit")["epoch"], 2);
    c.call("halt");
    std::thread::sleep(Duration::from_millis(1150));
    assert_eq!(c.call("status")["checkpoint_epoch"], 1);
    assert_eq!(c.call("restore")["restored"], 1);
    assert_eq!(c.call("?A(1)")["rows"], json!([]));
}

#[test]
fn invalid_checkpoint_arguments_are_rejected() {
    for args in [
        vec!["--checkpoint-every", "1"],
        vec!["--durability", "checkpoint"],
        vec!["--state", "unused", "--checkpoint-interval", "-1"],
        vec!["--state", "unused", "--durability", "typo"],
    ] {
        assert!(!binary().args(args).output().unwrap().status.success());
    }
}

#[test]
fn failed_live_restore_never_serves_partial_state_or_truncates_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let mut c = Client::start(Some(path), 2);
    c.call(r#"{"epoch":1,"changes":["A(0)","A(1)"]}"#);
    c.call("checkpoint");
    c.call("-A(0)");
    let current = fs::read(path.join("CURRENT")).unwrap();
    let shard = path.join("snapshot-1-1.mud");
    let data = fs::read(&shard).unwrap();
    fs::write(&shard, b"damaged").unwrap();
    c.call("halt");
    c.write("restore 1");
    assert!(!c.child.wait().unwrap().success());
    assert_eq!(c.output.read_line(&mut String::new()).unwrap(), 0);
    assert_eq!(fs::read(path.join("CURRENT")).unwrap(), current);
    fs::write(shard, data).unwrap();
    let mut c = Client::start(Some(path), 2);
    assert_eq!(c.call("?A(t)")["rows"], json!([{"t":1}]));
    assert_eq!(c.call("status")["durable_epoch"], 2);
}

#[test]
fn expand_and_move_partitions_with_a_journal_tail_and_recursive_supports() {
    let dir = tempfile::tempdir().unwrap();
    let state = Some(dir.path());
    let mut c = Client::start(state, 2);
    let seed = json!({"epoch":1,"changes":[
        "Reach(t,x,y) :- Edge(t,x,y)",
        "Reach(t,x,z) :- Reach(t,x,y), Edge(t,y,z)",
        "Edge(0,1,2)", "Edge(0,2,3)", "Reach(0,1,3)",
        r#"Edge("0",1,2)"#, r#"Edge("猫",3,4)"#, "Edge(-42,5,6)"
    ]})
    .to_string();
    let first = c.call(&seed);
    assert_eq!(first["epoch"], 1);
    let snapshot = c.call("?Reach(t,x,y)");
    assert_eq!(c.call("checkpoint")["checkpoint"], 1);
    let suffix = r#"{"epoch":2,"changes":["-Reach(0,1,3)","Edge(1,9,8)"]}"#;
    let delta = c.call(suffix);
    let latest = c.call("?Reach(t,x,y)");
    c.stop();
    let mut c = Client::with_options(state, 3, &["--partitions", "8"]);
    assert_eq!(c.call(suffix), delta);
    assert_eq!(c.call("?Reach(t,x,y)"), latest);
    assert_eq!(c.call("?Reach(0,1,3)")["rows"], json!([{}]));
    assert!(c.call("rebalance")["error"].is_string());
    c.call(r#"subscribe ["Reach"]"#);
    c.call("halt");
    assert!(c.call("rebalance")["error"].is_string());
    assert_eq!(c.call("restore 1")["restored"], 1);
    assert_eq!(c.call("?Reach(t,x,y)"), snapshot);
    for bad in [
        "rebalance [0]",
        "rebalance [1,1,1,1,2,2,2,3]",
        "rebalance nope",
    ] {
        assert!(c.call(bad)["error"].is_string());
    }
    let moved = c.call("rebalance [0,0,0,0,0,0,0,0]");
    assert_eq!(moved["moved"], json!([1, 2, 4, 5, 7]));
    assert_eq!(c.call("status")["worker_rows"], json!([11, 0, 0]));
    assert_eq!(c.call("?Reach(t,x,y)"), snapshot);
    assert_eq!(c.call("rebalance")["halted"], true);
    assert_eq!(c.call("rebalance")["moved"], json!([]));
    assert_eq!(c.call("?Reach(t,x,y)"), snapshot);
    assert!(c.call("Edge(5,6,7)")["error"].is_string());
    c.call("resume");
    assert_eq!(c.call(&seed), first);
    assert_eq!(c.call("-Reach(0,1,3)")["removed"], json!([]));
    assert_eq!(
        c.call("-Edge(0,2,3)")["removed"],
        json!([
            {"table":"Reach","row":[0,1,3]}, {"table":"Reach","row":[0,2,3]}
        ])
    );
    assert_eq!(c.call("checkpoint")["checkpoint"], 3);
    let expected = c.call("?Reach(t,x,y)");
    c.stop();
    rejects_start(dir.path(), 2);
    let mut c = Client::with_options(state, 1, &["--partitions", "8"]);
    assert_eq!(c.call("?Reach(t,x,y)"), expected);
    assert_eq!(c.call(r#"?Reach("0",1,2)"#)["rows"], json!([{}]));
    assert_eq!(c.call("?Reach(-42,5,6)")["rows"], json!([{}]));
    assert_eq!(c.call(r#"?Reach("\u732b",3,4)"#)["rows"], json!([{}]));
    assert_eq!(c.call("status")["worker_rows"], json!([8]));
    c.stop();
}

#[test]
fn multiple_partitions_per_pipe_abort_all_stages_and_move_only_requested_ids() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::with_options(
        Some(dir.path()),
        2,
        &["--partitions", "4", "--placement", "[0,0,0,0]"],
    );
    let failed = c.call(r#"{"epoch":1,"changes":["A(1)","A(2)","Bad(3,x)","A(4)"]}"#);
    assert!(failed["error"].is_string());
    assert_eq!(c.call("tables")["tables"], json!([]));
    let change = r#"{"epoch":1,"changes":["A(1)","A(2)","A(3)","A(4)"]}"#;
    let delta = c.call(change);
    assert_eq!(delta["epoch"], 1);
    c.call("checkpoint");
    c.call("halt");
    let head = fs::read(dir.path().join("CURRENT")).unwrap();
    assert_eq!(c.call("rebalance [0,0,1,1]")["moved"], json!([2, 3]));
    assert_eq!(c.call("status")["worker_rows"], json!([2, 2]));
    assert_eq!(c.call("rebalance [1,1,0,0]")["moved"], json!([0, 1, 2, 3]));
    assert_eq!(fs::read(dir.path().join("CURRENT")).unwrap(), head);
    c.call("resume");
    assert_eq!(c.call(change), delta);
    for key in 1..=4 {
        assert_eq!(c.call(&format!("?A({key})"))["rows"], json!([{}]));
    }
    assert_eq!(c.call("A(1)")["added"], json!([]));
}

#[test]
fn invalid_layout_or_failed_move_cannot_publish_partial_state() {
    let dir = tempfile::tempdir().unwrap();
    let state = Some(dir.path());
    let mut c = Client::start(state, 2);
    c.call("A(1)");
    c.call("checkpoint");
    c.call("halt");
    let path = dir.path().join("snapshot-1-1.mud");
    let original = fs::read(&path).unwrap();
    // Simulate a backend returning another perfectly valid partition file.
    fs::copy(dir.path().join("snapshot-1-0.mud"), &path).unwrap();
    c.write("rebalance [1,0]");
    assert!(!c.child.wait().unwrap().success());
    assert_eq!(c.output.read_line(&mut String::new()).unwrap(), 0);
    fs::write(path, original).unwrap();
    for args in [
        vec!["--partitions", "3"],
        vec!["--partitions", "1"],
        vec!["--partitions", "257"],
        vec!["--placement", "[1,2]"],
        vec!["--placement", "[1]"],
    ] {
        let result = binary()
            .arg("--state")
            .arg(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(!result.status.success());
    }
    let mut c = Client::with_options(state, 2, &["--placement", "[1,0]"]);
    assert_eq!(c.call("?A(1)")["rows"], json!([{}]));
}

#[test]
fn dedicated_keys_preserve_hash_placement_and_have_distinct_typed_ids() {
    let mut c = Client::with_options(
        None,
        3,
        &[
            "--partitions",
            "1",
            "--dedicate",
            r#"[1,"1","猫"]"#,
            "--placement",
            "[0,1,2,2]",
        ],
    );
    let batch = json!({"epoch":1,"changes":[
        "B(t,x) :- A(t,x)", "A(1,0)", r#"A("1",1)"#, r#"A("\u732b",2)"#,
        "A(9,3)", "A(10,4)", "A(11,5)"
    ]})
    .to_string();
    assert_eq!(c.call(&batch)["added"].as_array().unwrap().len(), 12);
    let status = c.call("status");
    assert_eq!(status["worker_rows"], json!([6, 2, 4]));
    assert_eq!(status["dedicated_keys"], json!([1, "1", "猫"]));
    assert_eq!(status["shared_partitions"], 1);
    assert_eq!(c.call("?B(1,x)")["rows"], json!([{"x":0}]));
    assert_eq!(c.call(r#"?B("1",x)"#)["rows"], json!([{"x":1}]));
    assert_eq!(c.call(r#"?B("猫",x)"#)["rows"], json!([{"x":2}]));
    assert_eq!(c.call("-A(1,0)")["removed"].as_array().unwrap().len(), 2);
    assert_eq!(c.call("?B(t,x)")["rows"].as_array().unwrap().len(), 5);
    assert!(c.call("promote [5]")["error"].is_string());
    for invalid in [
        "{}",
        "[1.5]",
        "[null]",
        "[true]",
        "[1,1]",
        "[9223372036854775808]",
    ] {
        assert!(!binary()
            .args(["--dedicate", invalid])
            .output()
            .unwrap()
            .status
            .success());
    }
}

#[test]
fn live_promotion_splits_one_parent_preserves_retry_and_reopens_without_flags() {
    let dir = tempfile::tempdir().unwrap();
    let state = Some(dir.path());
    let mut c = Client::with_options(state, 1, &["--durability", "checkpoint"]);
    let batch = json!({"epoch":1,"changes":[
        "B(t,x) :- A(t,x)", "A(1,0)", "A(1,1)", "A(2,0)", "A(3,1)", "B(1,0)"
    ]})
    .to_string();
    let delta = c.call(&batch);
    let rows = c.call("?B(t,x)");
    assert!(c.call("promote [1]")["error"].is_string());
    c.call(r#"subscribe ["B"]"#);
    c.call("halt");
    assert!(c.call("promote [1]")["error"].is_string());
    c.call("checkpoint");
    let old = fs::read(dir.path().join("CURRENT")).unwrap();
    for bad in ["promote [1,true]", "promote []", "promote [1,1]"] {
        assert!(c.call(bad)["error"].is_string());
    }
    assert_eq!(c.call("promote [1]")["affected"], json!([0, 1]));
    assert_eq!(c.call("promote [1]")["affected"], json!([]));
    assert_eq!(c.call("promote [2]")["affected"], json!([0, 2]));
    assert_eq!(c.call("?B(t,x)"), rows);
    let status = c.call("status");
    assert_eq!(
        status["shards"],
        json!([{"shard":0,"rows":2},{"shard":1,"rows":4},{"shard":2,"rows":2}])
    );
    assert_eq!(status["dedication_pending"], true);
    assert_eq!(fs::read(dir.path().join("CURRENT")).unwrap(), old);
    assert_eq!(c.call("checkpoint")["checkpoint"], 1);
    assert_eq!(c.call("status")["dedication_pending"], false);
    assert!(!dir.path().join("snapshot-1-1.mud").exists());
    c.call("resume");
    assert_eq!(c.call(&batch), delta);
    assert_eq!(c.call("-A(1,0)")["removed"], json!([]));
    assert_eq!(
        c.call("-A(2,0)")["removed"],
        json!([{"table":"B","row":[2,0]}])
    );
    c.stop();

    let mut c = Client::with_options(state, 2, &["--partitions", "1"]);
    assert_eq!(c.call("status")["dedicated_keys"], json!([1, 2]));
    assert_eq!(c.call("?B(t,x)"), rows);
    c.call("halt");
    assert_eq!(c.call("rebalance [0,1,1]")["moved"], json!([2]));
    assert_eq!(c.call("status")["worker_rows"], json!([2, 6]));
    assert_eq!(c.call("?B(t,x)"), rows);
    c.call("resume");
    c.call("A(2,42)");
    assert_eq!(c.call("checkpoint")["checkpoint"], 2);
    assert!(dir.path().join("snapshot-2-2.mud").exists());
    c.stop();

    // Previously dedicated partitions shift IDs on expansion. A third key is newly dedicated.
    let mut c = Client::with_options(
        state,
        3,
        &[
            "--partitions",
            "4",
            "--dedicate",
            "[2,3,1]",
            "--durability",
            "journal",
        ],
    );
    assert_eq!(c.call("status")["dedicated_keys"], json!([1, 2, 3]));
    assert_eq!(c.call("?B(2,42)")["rows"], json!([{}]));
    assert_eq!(c.call("?B(1,0)")["rows"], json!([{}]));
    assert_eq!(c.call("?B(3,1)")["rows"], json!([{}]));
    let tail = r#"{"epoch":3,"changes":["-A(3,1)","A(8,7)"]}"#;
    let delta = c.call(tail);
    assert_eq!(delta["removed"].as_array().unwrap().len(), 2);
    c.stop();
    let mut c = Client::with_options(state, 2, &["--partitions", "4"]);
    assert_eq!(c.call(tail), delta);
    assert_eq!(c.call("status")["dedicated_keys"], json!([1, 2, 3]));
    c.call("halt");
    assert_eq!(c.call("restore 2")["restored"], 2);
    assert_eq!(c.call("?B(3,1)")["rows"], json!([{}]));
    assert_eq!(c.call("?B(8,7)")["rows"], json!([]));
}

#[test]
fn skewed_tenants_are_independently_movable_without_changing_the_small_tenants() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::with_options(Some(dir.path()), 4, &["--partitions", "8"]);
    c.call("subscribe []");
    let mut changes = vec!["View(t,x) :- Source(t,x)".to_owned()];
    for t in 0..1200 {
        let size = if t < 19 { 73 } else { 1 };
        changes.extend((0..size).map(|x| format!("Source({t},{x})")));
    }
    let input = json!({"epoch":1,"changes":changes}).to_string();
    let delta = c.call(&input);
    assert_eq!(delta["epoch"], 1);
    c.call("halt");
    c.call("checkpoint");
    let keys: Vec<_> = (0..19).collect();
    c.call(&format!("promote {}", json!(keys)));
    let status = c.call("status");
    let shards = status["shards"].as_array().unwrap();
    assert_eq!(shards.len(), 27);
    assert!(shards[8..].iter().all(|s| s["rows"] == 146));
    assert_eq!(
        shards[..8]
            .iter()
            .map(|s| s["rows"].as_u64().unwrap())
            .sum::<u64>(),
        2362
    );
    assert_eq!(c.call("rebalance")["epoch"], 1);
    assert_eq!(c.call("tables View")["tables"][0]["count"], 2568);
    c.call("resume");
    assert_eq!(c.call(&input), delta);
    for t in 0..19 {
        assert_eq!(c.call(&format!("?View({t},72)"))["rows"], json!([{}]));
    }
}

#[test]
fn grouped_worker_replies_larger_than_a_pipe_and_rejected_stages_stay_aligned() {
    let mut c = Client::with_options(
        None,
        2,
        &["--partitions", "8", "--placement", "[1,0,1,0,0,1,0,1]"],
    );
    let mut changes: Vec<_> = (0..8)
        .map(|id| format!(r#"Item({id},"{}")"#, "a".repeat(100_000)))
        .collect();
    let request = |changes: &[String]| json!({"epoch":1, "changes":changes}).to_string();
    changes.push("Bad(2,unbound)".into());
    assert!(c.call(&request(&changes))["error"].is_string());
    assert_eq!(c.call("tables")["tables"], json!([]));
    changes.pop();
    let committed = c.call(&request(&changes));
    assert_eq!(committed["added"].as_array().unwrap().len(), 8);
    assert_eq!(c.call("?Item(k,v)")["rows"].as_array().unwrap().len(), 8);
    let status = c.call("status");
    assert_eq!(status["epoch"], 1);
    assert_eq!(status["worker_rows"], json!([4, 4]));
    assert_eq!(c.call(&request(&changes)), committed);
}
