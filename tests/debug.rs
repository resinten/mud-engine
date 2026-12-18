#![cfg(feature = "debug-server")]
use mud::Engine;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

fn socket(info: &Value) -> TcpStream {
    let s = TcpStream::connect(("127.0.0.1", info["port"].as_u64().unwrap() as u16)).unwrap();
    s.set_nodelay(true).unwrap();
    s.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
    s
}
fn exchange(e: &mut Engine, s: &mut TcpStream, cmd: &str) -> Value {
    s.write_all(format!("{cmd}\n").as_bytes()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut buf = vec![];
    let mut delta = None;
    while !buf.ends_with(b"\n") {
        assert!(Instant::now() < deadline);
        if let Some(d) = e.poll_debug() {
            assert!(delta.replace(d).is_none())
        }
        let mut chunk = [0; 256];
        match s.read(&mut chunk) {
            Ok(0) => panic!("session closed"),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) => {}
            Err(err) => panic!("{err}"),
        }
    }
    let v: Value = serde_json::from_slice(&buf).unwrap();
    assert_eq!(delta.as_ref(), v.get("added").map(|_| &v));
    v
}
fn connect(e: &mut Engine, info: &Value) -> TcpStream {
    let mut s = socket(info);
    assert_eq!(
        exchange(e, &mut s, info["token"].as_str().unwrap()),
        json!({"connected":true})
    );
    s
}

#[test]
fn host_and_console_have_separate_transactions() {
    let mut e = Engine::default();
    let info = e.start_debug().unwrap();
    let mut s = connect(&mut e, &info);
    exchange(&mut e, &mut s, "begin");
    exchange(&mut e, &mut s, "Player(1)");
    assert_eq!(e.respond("?Player(p)"), r#"{"rows":[]}"#);
    e.execute("Player(2)").unwrap();
    assert_eq!(
        exchange(&mut e, &mut s, "commit")["added"],
        json!([{"table":"Player","row":[1]}])
    );
    e.execute("begin").unwrap();
    e.execute("Player(3)").unwrap();
    assert!(exchange(&mut e, &mut s, "rollback").get("error").is_some());
    assert!(e.in_transaction());
    e.execute("commit").unwrap();
    assert_eq!(exchange(&mut e, &mut s, "?Player(3)"), json!({"rows":[{}]}));
    exchange(&mut e, &mut s, "begin");
    exchange(&mut e, &mut s, "Item(1)");
    e.execute("Item(2,3)").unwrap();
    assert!(exchange(&mut e, &mut s, "commit").get("error").is_some());
    for op in ["save", "verify", "load"] {
        assert!(exchange(&mut e, &mut s, &format!("  {op}\tfile"))["error"]
            .as_str()
            .unwrap()
            .contains("disabled"));
    }
}

#[test]
fn rejected_and_disconnected_sessions_leave_no_edits() {
    let mut e = Engine::default();
    let info = e.start_debug().unwrap();
    assert!(e.start_debug().is_err());
    let mut bad = socket(&info);
    bad.write_all(b"wrong\nBad()\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        assert!(Instant::now() < deadline);
        e.poll_debug();
        match bad.read(&mut [0u8; 8]) {
            Ok(0) => break,
            Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(_) => continue,
            Ok(_) => panic!("invalid token accepted"),
        }
    }
    let mut s = connect(&mut e, &info);
    exchange(&mut e, &mut s, "begin");
    exchange(&mut e, &mut s, "Bad()");
    drop(s);
    for _ in 0..25 {
        e.poll_debug();
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut s = connect(&mut e, &info);
    assert!(exchange(&mut e, &mut s, "commit").get("error").is_some());
    assert_eq!(e.respond("?Bad()"), r#"{"rows":[]}"#);
    e.stop_debug();
    assert!(e.poll_debug().is_none());
    let new_info = e.start_debug().unwrap();
    assert_ne!(new_info["token"], info["token"]);
}
