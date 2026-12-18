//! Run with cargo bench --bench scale. See BENCHMARK.md for workload details.
use mud::Engine;
use serde_json::{json, Value};
use std::time::Instant;

fn command(world: &mut Engine, line: &str) -> Value {
    world
        .execute(line)
        .unwrap_or_else(|err| panic!("{line}: {err}"))
}

fn timed<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = f();
    println!(
        "{label:32} {:10.3} ms",
        start.elapsed().as_secs_f64() * 1000.
    );
    result
}

fn count(v: &Value) -> usize {
    v.as_array().unwrap().len()
}

fn world_test(n: usize) {
    println!("\n{n} players");
    let mut w = Engine::default();
    timed("stage facts", || {
        command(&mut w, "begin");
        for p in 0..n {
            command(&mut w, &format!("At({p},{})", p % 10));
        }
        for r in 0..10 {
            for fact in [
                format!("Exit({r},{})", r + 10),
                format!("Zone({},{r})", r + 10),
                format!("Requires({r},{r})"),
            ] {
                command(&mut w, &fact);
            }
            if r % 2 == 0 {
                command(&mut w, &format!("Enabled({r})"));
            }
        }
    });
    let delta = timed("commit facts", || command(&mut w, "commit"));
    assert_eq!(count(&delta["added"]), n + 35);
    drop(delta);

    let body = "At(p,r), Exit(r,d), Zone(d,z), Requires(z,k), Enabled(k)";
    command(&mut w, "begin");
    command(&mut w, &format!("CanGo(p,d) :- {body}"));
    command(&mut w, "CanEnter(p,z) :- CanGo(p,d), Zone(d,z)");
    let delta = timed("commit two rules", || command(&mut w, "commit"));
    assert_eq!(count(&delta["added"]), n);
    drop(delta);

    let point = timed("one player from view", || command(&mut w, "?CanGo(0,d)"));
    assert_eq!(point, json!({"rows":[{"d":10}]}));
    let view = timed("full view", || command(&mut w, "?CanGo(p,d)"));
    assert_eq!(count(&view["rows"]), n / 2);
    drop(view);
    let query = format!("?{body}");
    let result = timed("ad hoc five-table query", || command(&mut w, &query));
    assert_eq!(count(&result["rows"]), n / 2);
    drop(result);

    let change = timed("move one player (transaction)", || {
        command(&mut w, "begin");
        command(&mut w, "-At(0,0)");
        command(&mut w, "At(0,1)");
        command(&mut w, "commit")
    });
    assert_eq!(
        change,
        json!({"added":[{"table":"At","row":[0,1]}],"removed":[
        {"table":"At","row":[0,0]},{"table":"CanEnter","row":[0,0]},{"table":"CanGo","row":[0,10]}]})
    );

    // Exercise different keys, crossing the permission boundary each time.
    let mut samples = Vec::new();
    for i in 1..=1000 {
        let player = (i * 3571) % n;
        let room = player % 10;
        let start = Instant::now();
        command(&mut w, "begin");
        command(&mut w, &format!("-At({player},{room})"));
        command(&mut w, &format!("At({player},{})", room ^ 1));
        let delta = command(&mut w, "commit");
        samples.push(start.elapsed().as_secs_f64() * 1e6);
        let expected = if room % 2 == 0 { 1 } else { 3 };
        assert_eq!(count(&delta["added"]), expected);
        assert_eq!(count(&delta["removed"]), 4 - expected);
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "1,000 moves: p50 {:.2} µs, p95 {:.2} µs",
        samples[499], samples[949]
    );
}

fn equal_join(n: usize) {
    let mut w = Engine::default();
    command(&mut w, "begin");
    for p in 0..n {
        command(&mut w, &format!("Player({p})"));
        command(&mut w, &format!("At({p},{})", p % 10));
    }
    command(&mut w, "commit");
    let rows = timed(&format!("Player x At ({n} rows each)"), || {
        command(&mut w, "?Player(p), At(p,r)")
    });
    assert_eq!(count(&rows["rows"]), n);
}

fn main() {
    for n in [1000, 2000, 4000, 10_000] {
        equal_join(n);
    }
    for n in [5_000, 10_000, 100_000] {
        world_test(n);
    }
}
