"""Exercise actual concurrent TCP clients and stock mud against a disposable service."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time

from debug_smoke import pretty, request, terminal
from examples.service import connect, service, DEFAULT


def check_login():
    env = os.environ.copy()
    for name in ("MUD_CLUSTER_TOKEN", "MUD_CLUSTER_READ_TOKEN"):
        env.pop(name, None)
    for tokens in [{}, {"MUD_CLUSTER_TOKEN": "short"},
                   {"MUD_CLUSTER_TOKEN": "c" * 32, "MUD_CLUSTER_READ_TOKEN": "c" * 32}]:
        proc = subprocess.run([DEFAULT, "--serve", "127.0.0.1:0"], env={**env, **tokens},
                              capture_output=True, text=True, timeout=10)
        assert proc.returncode and "listening" not in proc.stderr and "c" * 32 not in proc.stderr


def run():
    check_login()
    with tempfile.TemporaryDirectory() as state:
        options = ("--state", state, "--partitions", "4", "--durability", "checkpoint",
                   "--checkpoint-interval", "0")
        with service(DEFAULT, *options) as (port, write, read, proc):
            # One incomplete login cannot block existing connections.
            with socket.create_connection(("127.0.0.1", port), timeout=5) as slow, \
                    socket.create_connection(("127.0.0.1", port), timeout=5) as bad:
                slow.sendall(b"x")
                bad.sendall(b"x" * 32 + b"\n")
                assert bad.recv(1) == b""
                with connect(port, read) as reader:
                    assert reader("status")["epoch"] == 0
                    for cmd in ("shutdown", "halt", "begin", "checkpoint", '["A(0)"]', "subscribe []"):
                        assert "read-only" in reader(cmd)["error"]
            with connect(port, write) as a, connect(port, write) as b, connect(port, read) as reader:
                assert a("Visible(t,n) :- Player(t,n)")["epoch"] == 1
                assert a('subscribe ["Visible"]')["ok"]
                assert b("subscribe []")["ok"]
                assert a("begin")["ok"] and b("begin")["ok"]
                assert a('Player(1,"bluebird")')["ok"]
                assert b('Player(2,"fox")')["ok"]
                assert reader("?Visible(t,n)")["rows"] == []
                assert b("commit") == {"epoch": 2, "added": [], "removed": []}
                assert a("?Visible(t,n)")["rows"] == [{"t": 2, "n": "fox"}]
                assert a("commit")["added"] == [{"table": "Visible", "row": [1, "bluebird"]}]
                assert not b("status")["in_transaction"]
                with terminal(dict(port=port, token=read)) as stock:
                    assert request(stock, "?Visible(1,n)")["rows"] == [{"n": "bluebird"}]
                    assert "error" in request(stock, "Player(3,4)")
                if sys.platform == "linux":
                    pretty(dict(port=port, token=read))
                assert b("begin")["ok"]
                assert b("Player(3,3)")["ok"]
                assert a("halt")["halted"]
                assert a("checkpoint")["checkpoint"] == 3
                assert not a("resume")["halted"]
                assert "invalidated" in b("commit")["error"]
                assert reader("?Player(3,n)")["rows"] == []
                assert a("begin")["ok"]
                assert a("Player(4,4)")["ok"]
                assert b("begin")["ok"]
                assert b("Player(5,5)")["ok"]
                assert b("rollback")["ok"]
                # Disconnect A without committing.
            with socket.create_connection(("127.0.0.1", port), timeout=5) as partial:
                partial.sendall((write + "\n").encode())
                assert json.loads(partial.makefile("rb").readline())["connected"]
                partial.sendall(b"Player(6,6)")
                partial.shutdown(socket.SHUT_WR)
                assert partial.recv(1) == b""
            with connect(port, write) as c:
                assert c("begin")["ok"]
                assert c("Player(3,4)")["ok"]
                assert "error" in c("shutdown")
                assert not c("status")["in_transaction"]
                assert c("tables Player")["tables"][0]["count"] == 2
                assert len(c("Player(7,7)")["added"]) == 2
                assert "error" in c('["Player(9,9)","Player(1,2,3)"]')
                assert c("?Player(9,9)")["rows"] == []
            assert proc.poll() is None

            def writer(i):
                with connect(port, write) as call:
                    assert call('subscribe ["Visible"]' if i % 2 else "subscribe []")["ok"]
                    epochs = []
                    for n in range(12):
                        reply = call(json.dumps([f"Player({10+i},{n})"]))
                        expected = [{"table": "Visible", "row": [10+i, n]}] if i % 2 else []
                        assert reply["added"] == expected
                        epochs.append(reply["epoch"])
                    return epochs

            with ThreadPoolExecutor(max_workers=8) as pool:
                epochs = [e for group in pool.map(writer, range(8)) for e in group]
            assert sorted(epochs) == list(range(5, 101))
            with connect(port, write) as c:
                assert c("tables Visible")["tables"][0]["count"] == 99
                batch = '{"epoch":101,"changes":["Player(8,8)"]}'
                result = c(batch)
                assert result["epoch"] == 101
                assert c("checkpoint")["checkpoint"] == 101
        with service(DEFAULT, *options) as (port, write, read, _):
            with connect(port, write) as c:
                assert c(batch) == result
                assert c("tables Visible")["tables"][0]["count"] == 100
        print("Verified authentication, pretty console, isolated transactions, 8 writers, retries and recovery")

    with tempfile.TemporaryDirectory() as state:
        with service(DEFAULT, "--state", state, "--durability", "checkpoint",
                     "--checkpoint-interval", "1") as (port, write, read, _):
            with connect(port, write) as c:
                assert c("A(0)")["epoch"] == 1
            deadline = time.monotonic() + 10
            while not Path(state, "snapshot-1-0.mud").exists() and time.monotonic() < deadline:
                time.sleep(.05)
            with connect(port, read) as c:
                assert c("status")["checkpoint_epoch"] == 1
        print("Verified timer checkpoint while no clients were connected")


if __name__ == "__main__":
    run()
