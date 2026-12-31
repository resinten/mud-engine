"""Small synchronous client and disposable local coordinator for examples."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess

ROOT = Path(__file__).resolve().parents[1]
EXE = "mud-cluster.exe" if os.name == "nt" else "mud-cluster"
DEFAULT = ROOT / EXE if (ROOT / EXE).is_file() else ROOT / "target" / "release" / EXE


@contextmanager
def connect(port, token):
    with socket.create_connection(("127.0.0.1", port), timeout=120) as sock:
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        with sock.makefile("rb") as stream:
            def call(command):
                data = command if isinstance(command, bytes) else command.encode()
                sock.sendall(data + b"\n")
                line = stream.readline()
                if not line:
                    raise ConnectionError("coordinator closed the connection")
                return json.loads(line)

            if not call(token).get("connected"):
                raise ConnectionError("authentication failed")
            yield call


@contextmanager
def service(binary, *args):
    write, read = secrets.token_hex(16), secrets.token_hex(16)
    env = dict(os.environ, MUD_CLUSTER_TOKEN=write, MUD_CLUSTER_READ_TOKEN=read)
    with subprocess.Popen([binary, "--serve", "127.0.0.1:0", *args], env=env,
                          stdin=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True) as proc:
        try:
            ready = proc.stderr.readline()
            if not ready.startswith("{"):
                raise RuntimeError(ready or "coordinator exited during startup")
            assert write not in ready and read not in ready
            port = json.loads(ready)["port"]
            yield port, write, read, proc
            with connect(port, write) as control:
                response = control("shutdown")
                assert response.get("shutdown"), response
            if proc.wait(timeout=30):
                raise RuntimeError(proc.stderr.read())
        finally:
            if proc.poll() is None:
                proc.terminate()
