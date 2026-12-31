"""Check the development cluster against the unmodified release mud client."""
from contextlib import contextmanager
import json
import os
import subprocess
import sys
import tempfile
import time

from smoke import CLUSTER, ROOT, EXT

MUD = ROOT / "target" / "release" / ("mud" + EXT)


def request(proc, line):
    proc.stdin.write(line + "\n")
    proc.stdin.flush()
    return json.loads(proc.stdout.readline())


@contextmanager
def start(*args):
    with subprocess.Popen([CLUSTER, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, text=True) as host:
        info = json.loads(host.stderr.readline())
        yield host, info
        host.stdin.close()
        assert host.wait(timeout=10) == 0, host.stderr.read()


def connect(info):
    return subprocess.Popen(
        [MUD, "--connect", str(info["port"]), "--json"],
        env=dict(os.environ, MUD_DEBUG_TOKEN=info["token"]),
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        text=True,
    )


@contextmanager
def terminal(info):
    # The server may still be handling EOF on the previous socket.
    for _ in range(30):
        with connect(info) as client:
            try:
                status = request(client, "status")
            except (json.JSONDecodeError, BrokenPipeError):
                time.sleep(0.05)
                continue
            assert status["rows"][0]["epoch"] == status["epoch"]
            yield client
            client.stdin.close()
            assert client.wait(timeout=10) == 0, client.stderr.read()
            return
    raise RuntimeError("debug handshake failed")


def pretty(info):
    import pty
    import select
    import termios

    master, slave = pty.openpty()
    try:
        termios.tcsetwinsize(slave, (32, 160))
        with subprocess.Popen(
            [MUD, "--connect", str(info["port"]), "--pretty"],
            env=dict(os.environ, TERM="xterm-256color", MUD_DEBUG_TOKEN=info["token"]),
            stdin=slave, stdout=slave, stderr=slave,
        ) as proc:
            def expect(needle):
                data = b""
                deadline = time.monotonic() + 5
                while time.monotonic() < deadline and proc.poll() is None:
                    if select.select([master], [], [], 0.1)[0]:
                        data += os.read(master, 8192)
                        if needle in data:
                            return
                raise RuntimeError(f"terminal did not render {needle!r}")

            try:
                expect(b"Attached")
                os.write(master, b"?Visible(t,name)\r")
                expect(b"bluebird")
                os.write(master, b"status\r")
                expect(b"checkpoint_epoch")
                os.write(master, b":quit\r")
                assert proc.wait(timeout=5) == 0
            finally:
                if proc.poll() is None:
                    proc.kill()
    finally:
        os.close(master)
        os.close(slave)


def run():
    with start("--debug") as (host, info):
        assert not info["writable"]
        batch = '{"epoch":1,"changes":["A(0)","A(1)"]}'
        delta = request(host, batch)
        with connect(dict(info, token="0" * 32)) as bad:
            assert bad.wait(timeout=5) != 0
        with terminal(info) as client:
            assert request(client, "?A(t)")["rows"] == [{"t": 0}, {"t": 1}]
            for cmd in ["-A(0)", "begin", "checkpoint", "halt", "restore", "rebalance", "promote [1]", "resume", "subscribe []", batch]:
                assert "read-only" in request(client, cmd)["error"]
            with connect(info) as extra:
                assert extra.wait(timeout=5) != 0
            assert request(host, batch) == delta
    print("Authenticated read-only console preserved the producer's retry")

    with tempfile.TemporaryDirectory() as state:
        with start("--debug-write", "--state", state) as (host, info):
            assert info["writable"]
            assert request(host, "Player(0,1)")["epoch"] == 1
            with terminal(info) as client:
                assert request(host, "begin")["ok"]
                assert request(host, 'Player(1,"bluebird")')["ok"]
                assert request(client, "?Player(1,x)")["rows"] == []
                assert "error" in request(client, "commit")
                assert request(host, "commit")["epoch"] == 2
                for cmd in ["subscribe []", "save bad", "load bad", "verify bad", batch]:
                    assert "error" in request(client, cmd)
                assert request(client, "begin")["ok"]
                assert request(client, "Visible(t,n) :- Player(t,n)")["ok"]
                assert request(host, "Player(1,2)")["epoch"] == 3
                assert request(host, "?Visible(t,n)")["rows"] == []
                assert len(request(client, "commit")["added"]) == 3
                assert request(client, "checkpoint")["checkpoint"] == 4
                assert request(host, "status")["checkpoint_epoch"] == 4
                assert request(client, "begin")["ok"]
                assert request(client, "Player(0,3)")["ok"]
            with terminal(info) as fresh:
                assert "error" in request(fresh, "commit")
                assert request(fresh, "?Visible(0,3)")["rows"] == []
                assert request(fresh, "begin")["ok"]
                assert request(fresh, "Player(0,4)")["ok"]
                assert request(host, "halt")["halted"]
                assert request(host, "rebalance [1,0]")["moved"] == [0, 1]
                assert not request(host, "resume")["halted"]
                assert "invalidated" in request(fresh, "commit")["error"]
                assert request(host, "-Player(0,1)")["epoch"] == 5
                assert request(fresh, "halt")["halted"]
                assert "error" in request(host, "Player(1,5)")
                assert request(fresh, "restore 4")["restored"] == 4
                assert request(fresh, "promote [1]")["dedicated_keys"] == [1]
                assert request(host, "status")["dedication_pending"]
                assert request(fresh, "checkpoint")["checkpoint"] == 4
                assert request(host, "?Visible(0,1)")["rows"] == [{}]
                assert not request(fresh, "resume")["halted"]
            assert request(host, "-Player(0,1)")["epoch"] == 5
        with start("--debug", "--state", state) as (host, info):
            if sys.platform == "linux":
                pretty(info)
                print("Ratatui displayed live distributed query results and status")
            assert request(host, "?Visible(0,1)")["rows"] == []
            assert request(host, "status")["epoch"] == 5
            assert request(host, "status")["dedicated_keys"] == [1]
    print("Verified isolated transactions, disconnect, console checkpoint and restart")


if __name__ == "__main__":
    run()
